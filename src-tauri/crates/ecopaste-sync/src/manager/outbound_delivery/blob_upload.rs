use super::super::*;

impl SyncManager {
    /// Uploads the single highest-priority pending local attachment item to Cloud Hub.
    /// Returns `Ok(true)` when an item was processed so the worker re-queries fresh priority
    /// order, or `Ok(false)` when no eligible unclaimed item remains so the worker sleeps cleanly
    /// without opening an idle secondary QUIC connection.
    pub(in crate::manager) async fn upload_one_cloud_blob_item(
        self: &Arc<Self>,
        settings: &SyncSettings,
        pool: &SqlitePool,
        group: &GroupSecrets,
        realtime_only: bool,
    ) -> Result<bool> {
        let prep_target = PreparationTarget {
            route: crate::progress::TransferRoute::Cloud,
        };
        let mut uploads = repository::pending_cloud_blob_uploads(pool, realtime_only, 4).await?;
        if uploads.is_empty() {
            let sync_sensitive = self.host.sync_settings().sync_sensitive;
            let scope = if realtime_only {
                Some(db::sync_items::OutboxContentScope::RealtimeOnly)
            } else if !db::sync_items::has_pending_realtime_outbox(pool, sync_sensitive).await? {
                Some(db::sync_items::OutboxContentScope::BackfillOnly)
            } else {
                None
            };
            if let Some(scope) = scope {
                let image_run = self
                    .materialize_content_lane(
                        db::sync_items::OutboxContentLane::Image,
                        scope,
                        2,
                        Some(&prep_target),
                        None,
                    )
                    .await?;
                let prepared_any = image_run.processed > 0;
                image_run.staging.retain_for_delivery();
                if prepared_any {
                    self.runtime_state.cloud_transfer_wake.notify_one();
                    uploads =
                        repository::pending_cloud_blob_uploads(pool, realtime_only, 4).await?;
                }
            }
        }
        if uploads.is_empty() {
            return Ok(false);
        }

        let Some((upload, _claim)) = uploads.into_iter().find_map(|candidate| {
            self.delivery
                .claim_upload(CLOUD_TARGET, &candidate.sync_key)
                .map(|claim| (candidate, claim))
        }) else {
            return Ok(false);
        };

        let language = self.host.current_language();
        let is_files = upload.kind == "files";
        let is_realtime = !upload.history_backfill || upload.manual_share;
        let track_transfer = tracks_individual_transfer(
            &upload.kind,
            is_realtime,
            upload.manual_share,
            upload.payload_updated_at_ms,
            Utc::now().timestamp_millis(),
        );
        let operation_total_bytes = upload
            .blobs
            .iter()
            .fold(0_u64, |total, blob| total.saturating_add(blob.size));
        let stream_priority = if is_realtime {
            BLOB_PRIORITY_REALTIME
        } else {
            BLOB_PRIORITY_BACKFILL
        };

        let (mut active_connection, mut _cloud_data_activity) =
            self.ensure_active_cloud_data_connection(settings).await?;
        let mut item_failed = false;
        let mut needs_control_push = false;
        for blob_row in &upload.blobs {
            let stored_blob = blob_row.to_stored_blob();
            let transfer = if track_transfer {
                match self
                    .delivery
                    .start_upload(
                        pool,
                        crate::delivery::UploadStartRequest {
                            target: CLOUD_TARGET,
                            route: crate::progress::TransferRoute::Cloud,
                            sync_key: &upload.sync_key,
                            item_id: upload.item_id.as_deref(),
                            operation_total_bytes,
                            blob: &stored_blob,
                        },
                    )
                    .await?
                {
                    UploadTransferStart::Ready(transfer) => transfer,
                    UploadTransferStart::Canceled => {
                        self.delivery
                            .cancel_upload_operation(&upload.sync_key, CLOUD_TARGET);
                        item_failed = true;
                        break;
                    }
                }
            } else {
                if repository::is_delivery_canceled(pool, CLOUD_TARGET, &upload.sync_key).await? {
                    self.delivery
                        .cancel_upload_operation(&upload.sync_key, CLOUD_TARGET);
                    item_failed = true;
                    break;
                }
                None
            };
            let options = BlobUploadOptions {
                kind: BlobUploadKind::Content,
                file_content: is_files,
                is_cloud: true,
                language,
                stream_priority,
                started: None,
                transfer: transfer.clone(),
            };
            let mut upload_started = false;
            let mut unhealthy_connection = false;
            let result = async {
                let (staged, _lease) =
                    match stored_blob.outgoing_source().ok_or(RemoteBlobUnavailable)? {
                        OutgoingBlobSource::DirectStream { .. } => (stored_blob.clone(), None),
                        OutgoingBlobSource::StagedLease => {
                            let (staged, lease) =
                                self.lease_outgoing_staging(group, &stored_blob).await?;
                            (staged, Some(lease))
                        }
                    };
                upload_started = true;
                let (first_result, first_unhealthy) = upload_blob_attempt(
                    &self.host,
                    &active_connection,
                    group,
                    &staged,
                    options.clone(),
                    false,
                )
                .await;
                let Err(first_error) = first_result else {
                    unhealthy_connection = first_unhealthy;
                    return Ok(());
                };
                let canceled = transfer
                    .as_ref()
                    .is_some_and(crate::progress::TransferHandle::canceled);
                let connection_failure = first_unhealthy
                    || should_invalidate_cloud_connection(&active_connection, &first_error);
                if !canceled
                    && connection_failure
                    && first_error
                        .downcast_ref::<RemoteBlobUnavailable>()
                        .is_none()
                {
                    self.invalidate_cloud_data_connection(active_connection.stable_id());
                    let current_settings = self.host.sync_settings();
                    if let Ok((fresh_connection, fresh_guard)) = self
                        .ensure_active_cloud_data_connection(&current_settings)
                        .await
                    {
                        if let Some(handle) = &transfer {
                            handle.reset_attempt();
                        }
                        active_connection = fresh_connection;
                        _cloud_data_activity = fresh_guard;
                        let (retry_result, retry_unhealthy) = upload_blob_attempt(
                            &self.host,
                            &active_connection,
                            group,
                            &staged,
                            options,
                            true,
                        )
                        .await;
                        unhealthy_connection = retry_unhealthy;
                        return retry_result;
                    }
                }
                if !canceled {
                    if let Some(handle) = &transfer {
                        handle.failed(handle.reported_bytes(), first_error.to_string());
                    }
                }
                unhealthy_connection = first_unhealthy;
                Err(first_error)
            }
            .await;

            match result {
                Ok(()) => {
                    let outcome = repository::mark_blob_cloud_available(
                        pool,
                        &upload.sync_key,
                        &blob_row.blob_id,
                    )
                    .await?;
                    needs_control_push |= outcome.needs_control_push;
                    if !blob_row.encrypted_path.is_empty()
                        && blob_row.source_path.is_some()
                        && blob_row.stream_nonce.is_some()
                    {
                        self.delivery.request_staging_release(
                            &blob_row.blob_id,
                            PathBuf::from(&blob_row.encrypted_path),
                        );
                    }
                    if outcome.completed {
                        self.emit_updated();
                    }
                }
                Err(error) => {
                    if !upload_started {
                        if let Some(handle) = &transfer {
                            if handle.canceled() {
                                handle.mark_canceled(0);
                            } else {
                                handle.failed(0, error.to_string());
                            }
                        }
                    }
                    if error.downcast_ref::<RemoteBlobUnavailable>().is_some() {
                        let _ = repository::mark_blob_local_unavailable(
                            pool,
                            &upload.sync_key,
                            &blob_row.blob_id,
                        )
                        .await;
                        self.delivery
                            .blocked(pool, CLOUD_TARGET, &upload.sync_key, &error.to_string())
                            .await?;
                    } else {
                        self.delivery
                            .failed(
                                pool,
                                CLOUD_TARGET,
                                std::slice::from_ref(&upload.sync_key),
                                &error.to_string(),
                            )
                            .await?;
                        self.emit_updated();
                        if unhealthy_connection
                            || should_invalidate_cloud_connection(&active_connection, &error)
                        {
                            self.invalidate_cloud_data_connection(active_connection.stable_id());
                        }
                        return Err(error);
                    }
                    self.emit_updated();
                    item_failed = true;
                    break;
                }
            }
        }

        if !item_failed {
            if needs_control_push {
                self.runtime_state.cloud_transfer_wake.notify_one();
            }
            if upload.history_backfill {
                self.notify_local_outbox_backfill();
            }
        }

        Ok(true)
    }
}
