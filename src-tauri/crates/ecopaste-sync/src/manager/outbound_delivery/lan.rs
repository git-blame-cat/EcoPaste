use ecopaste_sync_protocol::{LanContentLevel, LanItemAck, MAX_ITEMS_PER_BATCH};

use super::super::*;

impl SyncManager {
    /// Piggybacks small local encrypted image payloads onto LAN `SyncItems` writes within a strict
    /// per-frame byte budget so screenshots land in 1 RTT without blocking large transfers.
    async fn attach_lan_inline_image_blobs(
        &self,
        pool: &SqlitePool,
        group: &GroupSecrets,
        writes: &mut [ecopaste_sync_protocol::SyncItemWrite],
    ) {
        let candidate_keys = writes
            .iter()
            .filter(|write| {
                !write.deleted
                    && write.blob_ids.len() == 1
                    && write.ciphertext.len() + ecopaste_sync_protocol::LAN_INLINE_BLOB_MAX_BYTES
                        <= ecopaste_sync_protocol::MAX_FRAME_BYTES / 2
            })
            .map(|write| write.item_key.clone())
            .collect::<Vec<_>>();
        if candidate_keys.is_empty() {
            return;
        }
        let Ok(candidates) = repository::load_inline_image_candidates(
            pool,
            &candidate_keys,
            ecopaste_sync_protocol::LAN_INLINE_BLOB_MAX_BYTES,
        )
        .await
        else {
            return;
        };
        if candidates.is_empty() {
            return;
        }

        let mut remaining_budget = ecopaste_sync_protocol::LAN_INLINE_BLOBS_BATCH_BUDGET_BYTES;
        for write in writes.iter_mut() {
            if remaining_budget == 0 || write.deleted || write.blob_ids.len() != 1 {
                continue;
            }
            let Some(candidate) = candidates.get(&write.item_key) else {
                continue;
            };
            if candidate.blob_id != write.blob_ids[0] {
                continue;
            }
            let Ok(size) = usize::try_from(candidate.size) else {
                continue;
            };
            if size == 0
                || size > ecopaste_sync_protocol::LAN_INLINE_BLOB_MAX_BYTES
                || size > remaining_budget
            {
                continue;
            }
            let Ok((staged, _lease)) = self.lease_outgoing_staging(group, candidate).await else {
                continue;
            };
            let Ok(ciphertext) = tokio::fs::read(&staged.encrypted_path).await else {
                continue;
            };
            if ciphertext.len() != size || ciphertext.len() > remaining_budget {
                continue;
            }
            remaining_budget = remaining_budget.saturating_sub(ciphertext.len());
            write
                .inline_blobs
                .push(ecopaste_sync_protocol::InlineBlobPayload {
                    blob_id: candidate.blob_id.clone(),
                    ciphertext,
                });
        }
    }

    /// Runs the LAN peer control-plane sync loop (`SyncItems`) over a peer connection.
    pub(in crate::manager) async fn sync_lan_control(
        self: &Arc<Self>,
        connection: &Connection,
        target: &SyncConnectionTarget,
        cycle: &SyncCycleContext,
    ) -> Result<SyncConnectionOutcome> {
        let _sync_activity = SyncActivityGuard::acquire();
        let pool = cycle.pool.clone();
        let group = &cycle.group;
        let peer_device_id = target
            .peer_device_id()
            .context("missing LAN peer device identity")?;
        let target_id = target.delivery_target();

        let connection_id = connection.stable_id();
        let current_removed_epoch = self
            .runtime_state
            .removed_devices_epoch
            .load(Ordering::Acquire);
        let synced_removed_epoch = self
            .runtime_state
            .lan_handshaked_connections
            .read()
            .expect("LAN handshake state poisoned")
            .get(peer_device_id)
            .copied()
            .filter(|(cached_id, _)| *cached_id == connection_id)
            .map(|(_, epoch)| epoch);

        if synced_removed_epoch.is_none() {
            match call_lan(connection, Request::Health).await? {
                Response::Health {
                    protocol_version, ..
                } if protocol_version == PROTOCOL_VERSION => {}
                Response::Health {
                    protocol_version, ..
                } => bail!(
                    "局域网同步协议版本不一致：本机 {PROTOCOL_VERSION}，对端 {protocol_version}，请同时升级两台设备"
                ),
                Response::Error { code, message } => {
                    return Err(RemoteSyncError { code, message }.into());
                }
                _ => bail!("局域网设备返回了无效的协议版本响应"),
            }
        }

        if synced_removed_epoch != Some(current_removed_epoch) {
            self.sync_lan_removed_devices(
                connection,
                &pool,
                group,
                &cycle.device_id,
                &cycle.device.endpoint_id,
            )
            .await?;
            self.runtime_state
                .lan_handshaked_connections
                .write()
                .expect("LAN handshake state poisoned")
                .insert(
                    peer_device_id.to_owned(),
                    (connection_id, current_removed_epoch),
                );
        }

        let prep_target = PreparationTarget {
            route: crate::progress::TransferRoute::Lan,
        };
        let mut local_has_more = self
            .prepare_realtime_outbound_lanes(&prep_target, cycle)
            .await?;
        let mut remote_latest_hint: Option<u64> = None;
        let mut has_more = false;
        let exchange_lock = self
            .runtime_state
            .exchange_locks
            .lock()
            .await
            .entry(target_id.to_owned())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone();

        for batch_index in 0..MAX_SYNC_BATCHES_PER_CONNECTION {
            if batch_index > 0
                && db::sync_items::has_pending_realtime_outbox(&pool, cycle.settings.sync_sensitive)
                    .await?
            {
                local_has_more |= self
                    .prepare_realtime_outbound_lanes(&prep_target, cycle)
                    .await?;
            }

            let exchange_guard = exchange_lock.lock().await;
            let mut window = repository::peer_window_cursor(&pool, peer_device_id).await?;
            let (after_seq, before_seq) = window.next_pull_params(remote_latest_hint);
            let outbound_batch =
                repository::pending_outbound_writes(&pool, target_id, MAX_ITEMS_PER_BATCH).await?;
            let mut writes = outbound_batch.writes;
            let has_more_writes = outbound_batch.has_more;
            self.attach_lan_inline_image_blobs(&pool, group, &mut writes)
                .await;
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

            let first_item = writes.first().map(|w| {
                (
                    w.item_key.clone(),
                    i64::try_from(w.local_seq).unwrap_or(i64::MAX),
                )
            });
            let mut request = Request::SyncItems {
                group_id: group.group_id.clone(),
                access_token: group.access_token_bytes()?,
                device: cycle.device.clone(),
                after_seq,
                before_seq,
                items: writes,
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
            let submitted_keys = match &request {
                Request::SyncItems { items, .. } => {
                    items.iter().map(|w| w.item_key.clone()).collect::<Vec<_>>()
                }
                _ => Vec::new(),
            };

            let response = match call_lan(connection, request).await {
                Ok(response) => response,
                Err(error) => {
                    drop(exchange_guard);
                    let _ = self
                        .mark_delivery_error_by_item_keys(
                            &pool,
                            target_id,
                            &submitted_keys,
                            &error.to_string(),
                        )
                        .await;
                    return Err(error);
                }
            };

            let Response::LanSynced {
                acks,
                items,
                latest_seq,
                next_before_seq,
            } = response
            else {
                drop(exchange_guard);
                if let Response::Error { code, message } = response {
                    let err = RemoteSyncError { code, message };
                    let _ = self
                        .mark_delivery_error_by_item_keys(
                            &pool,
                            target_id,
                            &submitted_keys,
                            &err.to_string(),
                        )
                        .await;
                    return Err(err.into());
                }
                bail!("局域网设备返回了无效的同步响应");
            };

            repository::record_lan_acks(&pool, target_id, &acks).await?;
            if !acks.is_empty() {
                self.notify_local_outbox_backfill();
            }
            let pull_summary = self
                .ingest_remote_records(&pool, group, target_id, &items, false)
                .await?;
            window.apply_response(after_seq, before_seq, latest_seq, 0, next_before_seq);
            let pull_more = window.has_catchup_pending() || latest_seq > window.synced_seq;
            repository::update_peer_window_cursor(&pool, peer_device_id, window).await?;
            remote_latest_hint = Some(latest_seq);
            drop(exchange_guard);

            let pending_inbound_blobs = self
                .apply_pending_inline_items(&pool, group, &cycle.settings)
                .await?;
            // Acknowledge pulled items immediately over the open control link so the peer's WiFi
            // status converges even when it didn't initiate a reciprocal push.
            if !items.is_empty() {
                self.poke_cloud_watch_path();
                let mut pulled_acks = Vec::with_capacity(items.len());
                for record in &items {
                    let level = if record.deleted || record.blob_ids.is_empty() {
                        LanContentLevel::Complete
                    } else {
                        let meta =
                            repository::load_sync_item_meta_by_item_key(&pool, &record.item_key)
                                .await?;
                        if meta.as_ref().is_some_and(|row| {
                            matches!(row.local_state.as_str(), "managed" | "external")
                                && row.item_id.is_some()
                        }) {
                            LanContentLevel::Complete
                        } else {
                            LanContentLevel::Metadata
                        }
                    };
                    pulled_acks.push(LanItemAck {
                        item_key: record.item_key.clone(),
                        local_seq: record.seq,
                        level,
                    });
                }
                if let Err(error) = self.send_lan_acks(connection, group, pulled_acks).await {
                    log::debug!("send LAN pull acks to {peer_device_id} failed: {error:#}");
                }
            }
            if pending_inbound_blobs || pull_summary.needs_blob_pull {
                self.wake_attachments();
            }
            if !submitted_keys.is_empty() || !items.is_empty() || !acks.is_empty() {
                self.emit_updated();
            }

            has_more = outgoing_truncated
                || has_more_writes
                || pull_more
                || pull_summary.needs_repush
                || local_has_more;
            local_has_more = false;
            if !has_more {
                break;
            }
        }

        self.runtime_state.source_asset_wake.notify_one();
        Ok(SyncConnectionOutcome { has_more })
    }
}
