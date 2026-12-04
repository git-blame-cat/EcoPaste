use super::super::*;
use super::*;

impl SyncManager {
    /// Pulls and materializes the single highest-priority remote attachment item available on
    /// `source` over `data_connection`.
    ///
    /// Returns `Ok(true)` when an item was processed/transitioned so the worker re-queries fresh
    /// priority order, `Ok(false)` when no eligible unclaimed item exists so the worker sleeps
    /// cleanly, and `Err` on retryable transport failure so the worker applies backoff.
    pub(in crate::manager) async fn pull_one_remote_blob_item(
        self: &Arc<Self>,
        preset_connection: Option<&Connection>,
        pool: &SqlitePool,
        group: &GroupSecrets,
        sync_settings: &SyncSettings,
        source: &SyncConnectionTarget,
        realtime_only: bool,
    ) -> Result<bool> {
        let target_id = source.delivery_target();
        let min_updated_at_ms = realtime_only.then(|| {
            Utc::now()
                .timestamp_millis()
                .saturating_sub(REALTIME_TRANSFER_RECENCY_MS)
        });
        let candidates =
            repository::list_blob_pull_items_for_source(pool, target_id, min_updated_at_ms, 4)
                .await?;
        if candidates.is_empty() {
            return Ok(false);
        }

        let Some((meta, download_claim)) = candidates.into_iter().find_map(|candidate| {
            let claim_id = candidate.item_id.as_deref().unwrap_or(&candidate.sync_key);
            self.delivery
                .claim_remote_download(claim_id)
                .map(|claim| (candidate, claim))
        }) else {
            return Ok(false);
        };

        let key = group.content_key_bytes()?;
        let history = self.host.settings_snapshot().clipboard.history;
        let history_target_bytes = history_target_bytes(&history);
        let mut quota =
            AttachmentQuotaInspector::for_history(self.host.clone(), pool, &history).await?;
        let clipboard_generation = self.host.clipboard_fingerprint_generation();
        let route = if source.is_cloud() {
            crate::progress::TransferRoute::Cloud
        } else {
            crate::progress::TransferRoute::Lan
        };

        let (Some(item_key), Some(nonce), Some(ciphertext)) = (
            meta.item_key.as_deref(),
            meta.nonce.as_deref(),
            meta.ciphertext.as_deref(),
        ) else {
            repository::clear_item_needs_apply(pool, &meta.sync_key).await?;
            self.emit_updated();
            return Ok(true);
        };
        let Ok(snapshot) = decrypt_stored_snapshot(
            &key,
            item_key,
            meta.deleted,
            meta.protected,
            nonce,
            ciphertext,
        )
        .and_then(|s| {
            validate_snapshot(&s)?;
            Ok(s)
        }) else {
            repository::clear_item_needs_apply(pool, &meta.sync_key).await?;
            self.emit_updated();
            return Ok(true);
        };
        if !snapshot.is_present || snapshot.blobs.is_empty() {
            repository::clear_item_needs_apply(pool, &meta.sync_key).await?;
            self.emit_updated();
            return Ok(true);
        }
        let Some(synced_item) = snapshot.item.as_ref() else {
            repository::clear_item_needs_apply(pool, &meta.sync_key).await?;
            self.emit_updated();
            return Ok(true);
        };
        if synced_item.kind == "files"
            && should_defer_remote_file_download(
                &snapshot,
                sync_settings.auto_download_max_mb,
                history_target_bytes,
            )
        {
            repository::mark_item_applied(
                pool,
                &meta.sync_key,
                meta.item_id.as_deref(),
                "metadata",
                Some("available"),
            )
            .await?;
            self.emit_updated();
            return Ok(true);
        }

        let (_, updated_at) = synced_item_timestamps(synced_item, meta.payload_updated_at_ms);
        let total_original = snapshot
            .blobs
            .iter()
            .fold(0_u64, |acc, b| acc.saturating_add(b.original_size));
        let total_encrypted = snapshot
            .blobs
            .iter()
            .fold(0_u64, |acc, b| acc.saturating_add(b.encrypted_size));
        if !quota
            .admit_or_reject_historical(updated_at, total_original)
            .await
        {
            if synced_item.kind == "files" {
                repository::mark_item_applied(
                    pool,
                    &meta.sync_key,
                    meta.item_id.as_deref(),
                    "metadata",
                    Some("available"),
                )
                .await?;
            } else {
                repository::clear_item_needs_apply(pool, &meta.sync_key).await?;
            }
            self.emit_updated();
            return Ok(true);
        }

        let (owned_connection, _cloud_data_activity) = if let Some(connection) = preset_connection {
            (connection.clone(), None)
        } else {
            let (connection, guard) = self
                .ensure_active_cloud_data_connection(sync_settings)
                .await?;
            (connection, Some(guard))
        };
        let is_files = synced_item.kind == "files";
        let track_transfer = tracks_individual_transfer(
            &synced_item.kind,
            true,
            false,
            updated_at.timestamp_millis(),
            Utc::now().timestamp_millis(),
        );
        let transfer_handle = if track_transfer {
            if let Some(item_id) = meta.item_id.as_deref() {
                let task_key = format!("{}\0{target_id}\0download", meta.sync_key);
                let task_id = blake3::hash(task_key.as_bytes()).to_hex().to_string();
                repository::lock_transfer_item(pool, &task_id, item_id).await?;
                let handle = self.delivery.start(crate::progress::TransferTask {
                    id: task_id.clone(),
                    revision: 0,
                    started_at_ms: Utc::now().timestamp_millis(),
                    operation_id: meta.sync_key.clone(),
                    item_id: item_id.to_owned(),
                    direction: crate::progress::TransferDirection::Download,
                    route,
                    target: target_id.to_owned(),
                    file_name: (snapshot.blobs.len() == 1).then(|| snapshot.blobs[0].name.clone()),
                    phase: crate::progress::TransferPhase::Transferring,
                    transferred_bytes: 0,
                    total_bytes: total_encrypted,
                    speed_bytes_per_second: 0,
                    elapsed_ms: 0,
                    eta_seconds: None,
                    error: None,
                    cancellable: is_files,
                });
                Some((task_id, handle))
            } else {
                None
            }
        } else {
            None
        };

        let data_connection = &owned_connection;
        let transferred = AtomicU64::new(0);
        let mut completed_bytes = 0_u64;
        let mut staged_blobs = Vec::with_capacity(snapshot.blobs.len());
        let mut pull_error: Option<(String, anyhow::Error)> = None;

        for manifest in &snapshot.blobs {
            let progress = transfer_handle
                .as_ref()
                .map(|(_, handle)| BlobDownloadProgress {
                    handle,
                    transferred: &transferred,
                    completed_bytes,
                });
            match self
                .ensure_blob(
                    data_connection,
                    group,
                    manifest,
                    Some(&meta.sync_key),
                    progress,
                )
                .await
            {
                Ok(path) => {
                    completed_bytes = completed_bytes.saturating_add(manifest.encrypted_size);
                    staged_blobs.push(StoredBlob {
                        blob_id: manifest.blob_id.clone(),
                        encrypted_path: path.to_string_lossy().into_owned(),
                        size: manifest.encrypted_size,
                        source_path: None,
                        source_is_directory: manifest.is_directory_archive,
                        stream_nonce: None,
                    });
                }
                Err(error) => {
                    pull_error = Some((manifest.blob_id.clone(), error));
                    break;
                }
            }
        }

        if let Some((failed_blob_id, error)) = pull_error {
            let canceled = transfer_handle
                .as_ref()
                .is_some_and(|(_, handle)| handle.canceled());
            if !canceled && error.downcast_ref::<RemoteBlobUnavailable>().is_some() {
                log::warn!(
                    "remote blob unavailable on {target_id}; downgrading source availability: syncKey={} blobRef={}",
                    &meta.sync_key[..meta.sync_key.len().min(12)],
                    blob_log_ref(&failed_blob_id),
                );
                let exhausted = repository::downgrade_source_availability_on_missing_blob(
                    pool,
                    &meta.sync_key,
                    target_id,
                    &failed_blob_id,
                )
                .await?;
                if let Some((task_id, handle)) = &transfer_handle {
                    if exhausted {
                        let bytes = transferred.load(Ordering::Acquire);
                        handle.failed(bytes, error.to_string());
                    } else {
                        handle.abandon();
                    }
                    let _ = repository::unlock_transfer_item(pool, task_id).await;
                }
                drop(download_claim);
                for blob in staged_blobs {
                    let _ = tokio::fs::remove_file(&blob.encrypted_path).await;
                }
                self.emit_updated();
                return Ok(true);
            }
            if let Some((task_id, handle)) = &transfer_handle {
                let bytes = transferred.load(Ordering::Acquire);
                if canceled {
                    handle.mark_canceled(bytes);
                } else {
                    handle.failed(bytes, error.to_string());
                }
                let _ = repository::unlock_transfer_item(pool, task_id).await;
            }
            drop(download_claim);
            if canceled {
                repository::mark_item_applied(
                    pool,
                    &meta.sync_key,
                    meta.item_id.as_deref(),
                    "metadata",
                    Some("available"),
                )
                .await?;
                for blob in staged_blobs {
                    let _ = tokio::fs::remove_file(&blob.encrypted_path).await;
                }
                if let Some(item_id) = meta.item_id.as_deref() {
                    self.host.emit_clipboard_updated(serde_json::json!({
                        "id": item_id,
                        "deduplicated": true,
                        "reconciled": true,
                    }));
                }
                self.emit_updated();
                return Ok(true);
            }
            if source.is_cloud()
                && should_invalidate_cloud_data_connection(data_connection, &error).await
            {
                self.invalidate_cloud_data_connection(data_connection.stable_id());
            }
            return Err(error);
        }

        if let Some((_, handle)) = &transfer_handle {
            if !handle.begin_finalizing(completed_bytes) {
                for blob in staged_blobs {
                    let _ = tokio::fs::remove_file(&blob.encrypted_path).await;
                }
                handle.mark_canceled(completed_bytes);
                if let Some((task_id, _)) = &transfer_handle {
                    let _ = repository::unlock_transfer_item(pool, task_id).await;
                }
                drop(download_claim);
                repository::mark_item_applied(
                    pool,
                    &meta.sync_key,
                    meta.item_id.as_deref(),
                    "metadata",
                    Some("available"),
                )
                .await?;
                if let Some(item_id) = meta.item_id.as_deref() {
                    self.host.emit_clipboard_updated(serde_json::json!({
                        "id": item_id,
                        "deduplicated": true,
                        "reconciled": true,
                    }));
                }
                self.emit_updated();
                return Ok(true);
            }
        }

        let _key_lock = self.runtime_state.lock_sync_key(&meta.sync_key).await;
        let latest_meta = repository::load_sync_item_meta(pool, &meta.sync_key).await?;
        if latest_meta
            .as_ref()
            .is_none_or(|current| current.deleted || !current.is_present)
        {
            for blob in staged_blobs {
                let _ = tokio::fs::remove_file(&blob.encrypted_path).await;
            }
            if let Some((task_id, handle)) = &transfer_handle {
                handle.mark_canceled(completed_bytes);
                let _ = repository::unlock_transfer_item(pool, task_id).await;
            }
            drop(download_claim);
            self.emit_updated();
            return Ok(true);
        }

        let apply_res = self
            .apply_materialized_snapshot(pool, &snapshot, group, false, true)
            .await;
        match apply_res {
            Ok((item_id, item, file_entries, deduplicated)) => {
                if !item_id.is_empty() {
                    if let Ok(sources) = self
                        .materialized_blob_sources(&item, &snapshot.blobs, &staged_blobs)
                        .await
                    {
                        for source_blob in sources {
                            // Images and directory archives use ciphertext-hashed `blob_id`s
                            // (`stream_commitment = false`) and must stay on the staging-rebuild
                            // path (`encrypted_path != ""`) because `encrypt_upload_source`
                            // streams only stream-committed regular files/URIs.
                            let stored_encrypted_path = if source_blob.source_is_directory
                                || item.kind == ClipboardKind::Image
                            {
                                source_blob.encrypted_path.as_str()
                            } else {
                                ""
                            };
                            let _ = repository::update_blob_local_source(
                                pool,
                                &meta.sync_key,
                                &source_blob.blob_id,
                                stored_encrypted_path,
                                source_blob.source_path.as_deref(),
                                source_blob.source_is_directory,
                                source_blob.stream_nonce.as_deref(),
                            )
                            .await;
                        }
                    }
                }
                repository::mark_item_applied(
                    pool,
                    &meta.sync_key,
                    (!item_id.is_empty()).then_some(item_id.as_str()),
                    "managed",
                    None,
                )
                .await?;
                for blob in staged_blobs {
                    let _ = tokio::fs::remove_file(&blob.encrypted_path).await;
                }
                if let Some((task_id, handle)) = &transfer_handle {
                    handle.completed(total_encrypted);
                    let _ = repository::unlock_transfer_item(pool, task_id).await;
                }
                drop(download_claim);

                if !item_id.is_empty() {
                    self.emit_clipboard_item_updated(&item, deduplicated);
                    let can_write = sync_settings.auto_write_clipboard
                        && self.host.clipboard_fingerprint_generation() == clipboard_generation
                        && repository::is_latest_clipboard_item(pool, &item.id).await?;
                    self.write_latest_synced_item_to_clipboard(
                        &item,
                        file_entries.as_deref(),
                        can_write,
                    );
                }
                self.send_lan_acks_for_completed_item(pool, group, &meta.sync_key, item_key)
                    .await;
                #[cfg(target_os = "android")]
                self.host.notify_overlay_clipboard_changed();
                self.runtime_state
                    .inbound_attachment_completed
                    .fetch_add(1, Ordering::AcqRel);
                self.runtime_state.source_asset_wake.notify_one();
                self.emit_updated();
                Ok(true)
            }
            Err(error) => {
                if let Some((task_id, handle)) = &transfer_handle {
                    handle.failed(total_encrypted, error.to_string());
                    let _ = repository::unlock_transfer_item(pool, task_id).await;
                }
                drop(download_claim);
                Err(error)
            }
        }
    }
}
