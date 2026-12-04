use ecopaste_sync_protocol::{CloudBlobCheck, MAX_ITEMS_PER_BATCH};

use super::super::*;
use super::*;

impl SyncManager {
    /// Runs the Cloud Hub control-plane sync loop (`CloudSyncItems`) over the dedicated control
    /// connection, never blocking on attachment bytes.
    pub(in crate::manager) async fn sync_cloud_control(
        self: &Arc<Self>,
        connection: &Connection,
        cycle: &SyncCycleContext,
    ) -> Result<SyncConnectionOutcome> {
        let _sync_activity = SyncActivityGuard::acquire();
        let pool = cycle.pool.clone();
        let group = &cycle.group;
        let language = self.host.current_language();
        let prep_target = PreparationTarget {
            route: crate::progress::TransferRoute::Cloud,
        };

        let mut local_has_more = self
            .prepare_realtime_outbound_lanes(&prep_target, cycle)
            .await?;
        let observed = self
            .runtime_state
            .cloud_observed_latest_seq
            .load(Ordering::Acquire);
        let mut remote_latest_hint: Option<u64> = (observed > 0).then_some(observed);
        let mut has_more = false;
        let mut active_connection = connection.clone();
        let exchange_lock = self
            .runtime_state
            .exchange_locks
            .lock()
            .await
            .entry(CLOUD_TARGET.to_owned())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone();

        for batch_index in 0..MAX_SYNC_BATCHES_PER_CONNECTION {
            if active_connection.close_reason().is_some() {
                if let Some(replacement) = self
                    .cached_cloud_connection()
                    .filter(|candidate| self.cloud_group_is_ready(candidate, &group.group_id))
                {
                    active_connection = replacement;
                } else if is_locally_closed_cloud_connection(&active_connection) {
                    return Err(CloudConnectionSuperseded.into());
                }
            }
            if batch_index > 0
                && db::sync_items::has_pending_realtime_outbox(&pool, cycle.settings.sync_sensitive)
                    .await?
            {
                local_has_more |= self
                    .prepare_realtime_outbound_lanes(&prep_target, cycle)
                    .await?;
            }
            let observed = self
                .runtime_state
                .cloud_observed_latest_seq
                .load(Ordering::Acquire);
            if observed > 0 {
                remote_latest_hint =
                    Some(remote_latest_hint.map_or(observed, |prev| prev.max(observed)));
            }

            let exchange_guard = exchange_lock.lock().await;
            let mut window = repository::cloud_window_cursor(&pool).await?;
            let (after_seq, before_seq) = window.next_pull_params(remote_latest_hint);
            let outbound_batch =
                repository::pending_outbound_writes(&pool, CLOUD_TARGET, MAX_ITEMS_PER_BATCH)
                    .await?;
            let writes = outbound_batch.writes;
            let has_more_writes = outbound_batch.has_more;
            let available_write_count = writes.len();
            let remote_ahead = remote_latest_hint.is_some_and(|latest| latest > window.synced_seq);
            if batch_index > 0
                && writes.is_empty()
                && !window.has_catchup_pending()
                && !remote_ahead
                && !local_has_more
            {
                has_more = false;
                break;
            }

            let removed_devices = if batch_index == 0 {
                repository::removed_devices(&pool).await?
            } else {
                Vec::new()
            };
            let first_item = writes.first().map(|w| {
                (
                    w.item_key.clone(),
                    i64::try_from(w.local_seq).unwrap_or(i64::MAX),
                )
            });
            let mut request = Request::CloudSyncItems {
                group_id: group.group_id.clone(),
                access_token: group.access_token_bytes()?,
                device: self.cloud_device_announcement_for(&cycle.device),
                after_seq,
                before_seq,
                items: writes,
                removed_devices,
                limit: MAX_ITEMS_PER_BATCH,
            };
            let submitted_count = match limit_sync_request(&mut request) {
                Ok(count) => count,
                Err(error) => {
                    drop(exchange_guard);
                    if let Some((item_key, local_seq)) = first_item {
                        self.fail_oversized_item_key(
                            &pool,
                            &item_key,
                            local_seq,
                            &error.to_string(),
                        )
                        .await?;
                        continue;
                    }
                    return Err(error.into());
                }
            };
            let outgoing_truncated = submitted_count < available_write_count;
            let pushed_local_seqs: HashMap<String, u64> = match &request {
                Request::CloudSyncItems { items, .. } => items
                    .iter()
                    .map(|item| (item.item_key.clone(), item.local_seq))
                    .collect(),
                _ => HashMap::new(),
            };
            let submitted_keys = pushed_local_seqs.keys().cloned().collect::<Vec<_>>();

            let started_at = Instant::now();
            let response = match call_cloud(&active_connection, request, language).await {
                Ok(response) => response,
                Err(error) => {
                    drop(exchange_guard);
                    if is_locally_closed_cloud_connection(&active_connection) {
                        return Err(CloudConnectionSuperseded.into());
                    }
                    let _ = self
                        .mark_delivery_error_by_item_keys(
                            &pool,
                            CLOUD_TARGET,
                            &submitted_keys,
                            &error.to_string(),
                        )
                        .await;
                    if should_invalidate_cloud_connection(&active_connection, &error) {
                        self.invalidate_cloud_connection(active_connection.stable_id());
                        self.runtime_state.watch_wake.notify_one();
                    }
                    return Err(error);
                }
            };

            let Response::CloudSynced {
                accepted,
                conflicts,
                items,
                peers,
                removed_devices,
                latest_seq,
                pruned_through_seq,
                next_before_seq,
            } = response
            else {
                drop(exchange_guard);
                if let Response::Error { code, message } = response {
                    let err = RemoteSyncError { code, message };
                    let _ = self
                        .mark_delivery_error_by_item_keys(
                            &pool,
                            CLOUD_TARGET,
                            &submitted_keys,
                            &err.to_string(),
                        )
                        .await;
                    return Err(err.into());
                }
                bail!("云端返回了无效的同步响应");
            };

            repository::record_cloud_accepted(&pool, &accepted, &pushed_local_seqs).await?;
            if !accepted.is_empty() {
                self.notify_local_outbox_backfill();
            }
            if !removed_devices.is_empty() {
                self.apply_removed_devices(
                    &pool,
                    removed_devices,
                    &cycle.device_id,
                    &cycle.device.endpoint_id,
                )
                .await?;
            }
            for peer in peers {
                if peer.device_id != cycle.device_id {
                    repository::upsert_peer_identity(&pool, &peer).await?;
                }
            }

            let conflict_summary = self
                .ingest_remote_records(&pool, group, CLOUD_TARGET, &conflicts, true)
                .await?;
            let pull_summary = self
                .ingest_remote_records(&pool, group, CLOUD_TARGET, &items, true)
                .await?;
            window.apply_response(
                after_seq,
                before_seq,
                latest_seq,
                pruned_through_seq,
                next_before_seq,
            );
            let pull_more = window.has_catchup_pending() || latest_seq > window.synced_seq;
            repository::update_cloud_window_cursor(&pool, window).await?;
            remote_latest_hint = Some(latest_seq);
            drop(exchange_guard);

            let needs_repush = conflict_summary.needs_repush || pull_summary.needs_repush;
            self.finish_cloud_inbound_batch(
                &pool,
                group,
                &cycle.settings,
                CloudInboundFinish {
                    needs_blob_pull: conflict_summary.needs_blob_pull
                        || pull_summary.needs_blob_pull,
                    needs_repush,
                    check_pending_uploads: true,
                    wake_cloud_on_repush: false,
                    emit_sync_updated: !submitted_keys.is_empty()
                        || !items.is_empty()
                        || !conflicts.is_empty(),
                },
            )
            .await?;

            log::info!(
                "cloud sync batch completed: sent={} accepted={} conflicts={} received={} latestSeq={latest_seq} pullMore={pull_more} elapsedMs={}",
                submitted_count,
                accepted.len(),
                conflicts.len(),
                items.len(),
                started_at.elapsed().as_millis(),
            );

            has_more = outgoing_truncated
                || has_more_writes
                || pull_more
                || needs_repush
                || local_has_more;
            local_has_more = false;
            if !has_more {
                break;
            }
        }

        if !has_more {
            match self
                .verify_existing_cloud_blobs(
                    &active_connection,
                    &pool,
                    group,
                    &cycle.settings,
                    language,
                )
                .await
            {
                Ok(needs_control_push) => {
                    has_more = needs_control_push;
                }
                Err(error) => {
                    if is_locally_closed_cloud_connection(&active_connection) {
                        return Err(CloudConnectionSuperseded.into());
                    }
                    if should_invalidate_cloud_connection(&active_connection, &error) {
                        self.invalidate_cloud_connection(active_connection.stable_id());
                        self.runtime_state.watch_wake.notify_one();
                    }
                    return Err(error);
                }
            }
        }

        self.runtime_state.source_asset_wake.notify_one();
        Ok(SyncConnectionOutcome { has_more })
    }

    /// Checks once per Cloud connection whether blobs belonging to deferred LAN-routed or
    /// metadata-only items already exist on the Cloud Hub, promoting matching items to green
    /// without re-uploading attachment bytes.
    async fn verify_existing_cloud_blobs(
        &self,
        connection: &Connection,
        pool: &SqlitePool,
        group: &GroupSecrets,
        settings: &SyncSettings,
        language: Language,
    ) -> Result<bool> {
        let candidates = repository::pending_cloud_blob_verifications(
            pool,
            settings.sync_sensitive,
            MAX_ITEMS_PER_BATCH.saturating_mul(2),
        )
        .await?;
        if candidates.is_empty() {
            return Ok(false);
        }

        let connection_id = connection.stable_id();
        let mut to_check = Vec::new();
        let mut queued_blob_ids = HashSet::new();
        {
            let checked = self
                .runtime_state
                .checked_cloud_blobs
                .read()
                .expect("checked cloud blobs poisoned");
            for entry in candidates {
                if checked.contains(&(connection_id, entry.blob_id.clone()))
                    || !queued_blob_ids.insert(entry.blob_id.clone())
                {
                    continue;
                }
                to_check.push(CloudBlobCheck {
                    blob_id: entry.blob_id,
                    size: entry.size,
                });
            }
        }
        if to_check.is_empty() {
            return Ok(false);
        }

        let checked_keys: Vec<(usize, String)> = to_check
            .iter()
            .map(|entry| (connection_id, entry.blob_id.clone()))
            .collect();
        let mut available_blob_ids = Vec::new();
        for chunk in to_check.chunks(usize::from(MAX_ITEMS_PER_BATCH)) {
            let response = call_cloud(
                connection,
                Request::CheckCloudBlobs {
                    group_id: group.group_id.clone(),
                    access_token: group.access_token_bytes()?,
                    blobs: chunk.to_vec(),
                },
                language,
            )
            .await?;
            let Response::CloudBlobsChecked {
                available_blob_ids: chunk_hits,
            } = response
            else {
                if let Response::Error { code, message } = response {
                    return Err(RemoteSyncError { code, message }.into());
                }
                bail!("云端返回了无效的附件校验响应");
            };
            available_blob_ids.extend(chunk_hits);
        }

        {
            let mut checked = self
                .runtime_state
                .checked_cloud_blobs
                .write()
                .expect("checked cloud blobs poisoned");
            checked.retain(|(id, _)| *id == connection_id);
            checked.extend(checked_keys);
        }

        let promotion =
            repository::promote_cloud_blobs_available(pool, &available_blob_ids).await?;
        if promotion.promoted_items > 0 {
            log::info!(
                "verified existing cloud blobs without re-upload: checked={} hits={} promotedItems={} needsControlPush={}",
                queued_blob_ids.len(),
                available_blob_ids.len(),
                promotion.promoted_items,
                promotion.needs_control_push,
            );
            self.emit_updated();
        }
        Ok(promotion.needs_control_push)
    }
}
