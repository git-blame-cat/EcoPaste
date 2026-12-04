use super::super::*;
use super::*;

impl SyncManager {
    /// Materializes dirty per-item metadata mutations and tombstones into encrypted snapshots.
    pub(in crate::manager) async fn materialize_dirty_states(
        &self,
        cycle: Option<&SyncCycleContext>,
    ) -> Result<usize> {
        let Some((settings, pool, device_id, group)) =
            self.resolve_materialization_scope(cycle).await
        else {
            return Ok(0);
        };
        let _enqueue_guard = self.delivery.lock_materialization(None, true).await;
        let max_operations = usize::from(ecopaste_sync_protocol::MAX_ITEMS_PER_BATCH)
            * MAX_SYNC_BATCHES_PER_CONNECTION;
        let mut processed = 0_usize;
        let key = group.content_key_bytes()?;

        let materialize_result: Result<()> = async {
            for _ in 0..max_operations {
                let Some(pending) =
                    db::sync_items::next_pending_state(&pool, settings.sync_sensitive).await?
                else {
                    break;
                };
                let _key_lock = self.runtime_state.lock_sync_key(&pending.sync_key).await;
                let Some(meta) = repository::load_sync_item_meta(&pool, &pending.sync_key).await?
                else {
                    continue;
                };
                let item_key = crypto::derive_item_key(&key, &meta.sync_key);
                let mut built_blobs: Option<Vec<repository::SyncItemBlobRow>> = None;
                let mut built_content_objects: Vec<StoredContentObject> = Vec::new();
                let mut cloud_blob_policy: Option<db::sync_items::CloudBlobPolicy> = None;
                let mut snapshot = if pending.deleted {
                    repository::snapshot_from_meta(&meta, &device_id)
                } else {
                    let decrypted = match (
                        meta.item_key.as_deref(),
                        meta.nonce.as_deref(),
                        meta.ciphertext.as_deref(),
                    ) {
                        (Some(existing_key), Some(nonce), Some(ciphertext)) => {
                            decrypt_stored_snapshot(
                                &key,
                                existing_key,
                                meta.deleted,
                                meta.protected,
                                nonce,
                                ciphertext,
                            )
                            .ok()
                            .filter(|existing| existing.item.is_some())
                        }
                        _ => None,
                    };
                    if let Some(mut existing) = decrypted {
                        overlay_meta_crdt_fields(&mut existing, &meta, &device_id);
                        existing
                    } else if let Some(item_id) = meta.item_id.as_deref() {
                        if let Some(item) = db::items::find_item_by_id(&pool, item_id).await? {
                            let (mut snap, blob_rows, content_objects, _, staging) = self
                                .build_snapshot(&pool, &item, &meta, &device_id, &group, None)
                                .await?;
                            staging.retain_for_delivery();
                            if snap.content_version.seq == 0 {
                                let base_seq = snap.max_lamport_seq().max(1);
                                snap.content_version = FieldVersion::new(base_seq, &device_id);
                                if snap.presence_version.seq == 0 {
                                    snap.presence_version = FieldVersion::new(base_seq, &device_id);
                                }
                            }
                            let total_size = snap
                                .blobs
                                .iter()
                                .fold(0_u64, |acc, b| acc.saturating_add(b.original_size));
                            let resolved = crate::delivery_plan::resolve_cloud_blob_policy(
                                item.kind == ClipboardKind::Files,
                                total_size,
                                settings.auto_upload_max_mb,
                                db::sync_items::CloudBlobPolicy::Auto,
                                false,
                            );
                            if resolved == db::sync_items::CloudBlobPolicy::Defer {
                                cloud_blob_policy = Some(resolved);
                            }
                            built_blobs = Some(blob_rows);
                            built_content_objects = content_objects;
                            snap
                        } else {
                            repository::snapshot_from_meta(&meta, &device_id)
                        }
                    } else {
                        repository::snapshot_from_meta(&meta, &device_id)
                    }
                };
                if snapshot.deleted() {
                    snapshot.item = None;
                    snapshot.blobs.clear();
                    snapshot.source_app = None;
                    snapshot.content_identity = None;
                }
                let deleted = snapshot.deleted();
                let protected = snapshot.protected();
                let (nonce, ciphertext) =
                    crypto::encrypt_item_snapshot(&key, &item_key, deleted, protected, &snapshot)?;
                let existing_blobs = if deleted {
                    Vec::new()
                } else if let Some(blobs) = built_blobs {
                    blobs
                } else {
                    repository::load_item_blobs(&pool, &meta.sync_key).await?
                };
                if let Err(error) =
                    ensure_snapshot_fits_frame(&nonce, &ciphertext, existing_blobs.len())
                {
                    repository::record_terminal_prep_error(
                        &pool,
                        &meta.sync_key,
                        Some(pending.local_seq),
                        &error,
                        false,
                    )
                    .await?;
                    processed += 1;
                    continue;
                }
                repository::commit_prepared_item(
                    &pool,
                    repository::PreparedItemCommit {
                        sync_key: &meta.sync_key,
                        item_key: &item_key,
                        item_id: meta.item_id.as_deref(),
                        expected_local_seq: pending.local_seq,
                        updated_by_device_id: &device_id,
                        content_identity: snapshot.content_identity.as_deref(),
                        group_id: &group.group_id,
                        snapshot: &snapshot,
                        nonce: &nonce,
                        ciphertext: &ciphertext,
                        blobs: &existing_blobs,
                        content_objects: &built_content_objects,
                        cloud_blob_policy,
                    },
                )
                .await?;
                processed += 1;
            }
            Ok(())
        }
        .await;

        if processed > 0 {
            self.wake_transfer();
            self.emit_updated();
        }
        materialize_result?;
        Ok(processed)
    }

    /// Materializes durable content outbox operations for a single payload lane and priority scope.
    pub(in crate::manager) async fn materialize_content_lane(
        &self,
        lane: db::sync_items::OutboxContentLane,
        scope: db::sync_items::OutboxContentScope,
        max_content: usize,
        preparation_target: Option<&PreparationTarget>,
        cycle: Option<&SyncCycleContext>,
    ) -> Result<MaterializationRun> {
        let mut staging = self.delivery.new_staging_cleanup();
        if max_content == 0 {
            return Ok(MaterializationRun {
                processed: 0,
                hit_limit: false,
                staging,
            });
        }
        let Some((settings, pool, device_id, group)) =
            self.resolve_materialization_scope(cycle).await
        else {
            return Ok(MaterializationRun {
                processed: 0,
                hit_limit: false,
                staging,
            });
        };
        let realtime_lock = matches!(scope, db::sync_items::OutboxContentScope::RealtimeOnly);
        let _enqueue_guard = self
            .delivery
            .lock_materialization(Some(lane), realtime_lock)
            .await;
        let mut processed = 0_usize;
        let mut stored_any = false;
        let mut hit_limit = false;
        let mut materialized_content = 0_usize;
        let max_operations = usize::from(ecopaste_sync_protocol::MAX_ITEMS_PER_BATCH)
            * MAX_SYNC_BATCHES_PER_CONNECTION;

        let materialize_result: Result<()> = async {
            for _ in 0..max_operations {
                let Some(operation) = db::sync_items::next_pending_content(
                    &pool,
                    settings.sync_sensitive,
                    Some(lane),
                    scope,
                )
                .await?
                else {
                    break;
                };
                processed += 1;
                match self
                    .materialize_content_operation(
                        &pool,
                        &operation,
                        ContentMaterializationContext {
                            settings: &settings,
                            device_id: &device_id,
                            group: &group,
                            preparation_target,
                        },
                    )
                    .await
                {
                    Ok(ContentMaterialization::Completed) => {}
                    Ok(ContentMaterialization::Stored {
                        staging: content_staging,
                        has_attachments,
                    }) => {
                        stored_any = true;
                        staging.extend(content_staging);
                        materialized_content += 1;
                        if has_attachments || materialized_content >= max_content {
                            hit_limit = true;
                            break;
                        }
                    }
                    Err(error) => {
                        if operation.history_backfill
                            || (!operation.manual_share && is_missing_local_source_error(&error))
                        {
                            log::warn!(
                                "skip unavailable local sync content preparation: syncKey={} backfill={} error={error:#}",
                                &operation.sync_key[..operation.sync_key.len().min(12)],
                                operation.history_backfill,
                            );
                            db::sync_items::cancel_content_prep(&pool, operation.local_seq).await?;
                            self.discard_pending_observation(
                                &operation.item_id,
                                &operation.source_revision,
                            );
                        } else {
                            db::sync_items::defer_content_prep(
                                &pool,
                                &operation.sync_key,
                                &error.to_string(),
                            )
                            .await?;
                            log::warn!(
                                "defer local sync content preparation: syncKey={} error={error:#}",
                                &operation.sync_key[..operation.sync_key.len().min(12)],
                            );
                            self.schedule_transfer_wake(chrono::Duration::seconds(5));
                            self.emit_updated();
                            break;
                        }
                    }
                }
            }
            if !hit_limit && processed >= max_operations {
                hit_limit = true;
            }
            Ok(())
        }
        .await;

        if stored_any {
            self.wake_transfer();
            self.emit_updated();
        }
        materialize_result?;
        Ok(MaterializationRun {
            processed,
            hit_limit,
            staging,
        })
    }

    async fn materialize_content_operation(
        &self,
        pool: &SqlitePool,
        operation: &db::sync_items::PendingContentPrep,
        context: ContentMaterializationContext<'_>,
    ) -> Result<ContentMaterialization> {
        let ContentMaterializationContext {
            settings,
            device_id,
            group,
            preparation_target,
        } = context;
        let Some(item) = db::items::find_item_by_id(pool, &operation.item_id).await? else {
            db::sync_items::cancel_content_prep(pool, operation.local_seq).await?;
            self.discard_pending_observation(&operation.item_id, &operation.source_revision);
            return Ok(ContentMaterialization::Completed);
        };
        if item.source_revision != operation.source_revision || item.sync_key != operation.sync_key
        {
            db::sync_items::cancel_content_prep(pool, operation.local_seq).await?;
            self.discard_pending_observation(&operation.item_id, &operation.source_revision);
            return Ok(ContentMaterialization::Completed);
        }
        let Some(meta) = repository::load_sync_item_meta(pool, &operation.sync_key).await? else {
            return Ok(ContentMaterialization::Completed);
        };
        let preparation = if item.kind == ClipboardKind::Files
            && (!operation.history_backfill || operation.manual_share)
        {
            match preparation_target {
                Some(target) => self
                    .start_preparation_transfer(
                        pool,
                        operation,
                        &operation.sync_key,
                        &item,
                        target,
                        settings.auto_upload_max_mb,
                    )
                    .await?
                    .map(PreparationProgress::new),
                None => None,
            }
        } else {
            None
        };
        let snapshot_result = self
            .build_snapshot(pool, &item, &meta, device_id, group, preparation.as_ref())
            .await;
        let (snapshot, blob_rows, content_objects, fingerprint, staging) = match snapshot_result {
            Err(error) => {
                if let Some(preparation) = &preparation {
                    if preparation.handle.canceled() {
                        db::sync_items::cancel_content_prep(pool, operation.local_seq).await?;
                        self.discard_pending_observation(
                            &operation.item_id,
                            &operation.source_revision,
                        );
                        preparation.handle.mark_canceled(preparation.processed());
                        return Ok(ContentMaterialization::Completed);
                    } else {
                        preparation
                            .handle
                            .failed(preparation.processed(), error.to_string());
                    }
                }
                return Err(error);
            }
            Ok(value) => value,
        };
        let preparation_failure = ecopaste_core::i18n::commands::label(
            self.host.current_language(),
            ecopaste_core::i18n::commands::Key::SyncPreparationFailed,
        );
        let mut preparation_guard = PreparationCommitGuard::new(preparation, preparation_failure);
        if item.kind == ClipboardKind::Files {
            if let Some(size) = snapshot.item.as_ref().and_then(|synced| synced.size) {
                if item.size != Some(size)
                    && db::items::update_file_item_size(pool, &item.id, &item.source_revision, size)
                        .await?
                {
                    self.host.emit_clipboard_updated(serde_json::json!({
                        "id": item.id,
                        "kind": item.kind,
                        "deduplicated": true,
                    }));
                    #[cfg(target_os = "android")]
                    self.host.notify_overlay_clipboard_changed();
                }
            }
        }
        let key = group.content_key_bytes()?;
        let item_key = crypto::derive_item_key(&key, &item.sync_key);
        let deleted = snapshot.deleted();
        let protected = snapshot.protected();
        let (nonce, ciphertext) =
            crypto::encrypt_item_snapshot(&key, &item_key, deleted, protected, &snapshot)?;
        if let Err(error) = ensure_snapshot_fits_frame(&nonce, &ciphertext, blob_rows.len()) {
            if let Some(preparation) = &preparation_guard.progress {
                preparation
                    .handle
                    .failed(preparation.processed(), error.clone());
            }
            preparation_guard.abandon();
            let _key_lock = self.runtime_state.lock_sync_key(&item.sync_key).await;
            repository::record_terminal_prep_error(
                pool,
                &item.sync_key,
                Some(operation.local_seq),
                &error,
                false,
            )
            .await?;
            self.discard_pending_observation(&operation.item_id, &operation.source_revision);
            self.emit_updated();
            return Ok(ContentMaterialization::Completed);
        }
        if !preparation_guard.begin_commit() {
            db::sync_items::cancel_content_prep(pool, operation.local_seq).await?;
            self.discard_pending_observation(&operation.item_id, &operation.source_revision);
            if let Some(preparation) = &preparation_guard.progress {
                preparation.handle.mark_canceled(preparation.processed());
            }
            return Ok(ContentMaterialization::Completed);
        }

        let total_size = snapshot
            .blobs
            .iter()
            .fold(0_u64, |acc, b| acc.saturating_add(b.original_size));
        let cloud_blob_policy = Some(crate::delivery_plan::resolve_cloud_blob_policy(
            item.kind == ClipboardKind::Files,
            total_size,
            settings.auto_upload_max_mb,
            operation.cloud_blob_policy,
            operation.force_files,
        ));

        let _key_lock = self.runtime_state.lock_sync_key(&item.sync_key).await;
        let committed = repository::commit_prepared_item(
            pool,
            repository::PreparedItemCommit {
                sync_key: &item.sync_key,
                item_key: &item_key,
                item_id: Some(&item.id),
                expected_local_seq: operation.local_seq,
                updated_by_device_id: device_id,
                content_identity: snapshot.content_identity.as_deref(),
                group_id: &group.group_id,
                snapshot: &snapshot,
                nonce: &nonce,
                ciphertext: &ciphertext,
                blobs: &blob_rows,
                content_objects: &content_objects,
                cloud_blob_policy,
            },
        )
        .await?;
        drop(_key_lock);
        if !committed {
            preparation_guard.abandon();
            return Ok(ContentMaterialization::Completed);
        }
        let source_icon_blobs = {
            let uploaded = self
                .runtime_state
                .uploaded_source_icons
                .read()
                .expect("uploaded source icons poisoned");
            blob_rows
                .iter()
                .filter(|blob| {
                    blob.optional
                        && !uploaded.contains(&(group.group_id.clone(), blob.blob_id.clone()))
                })
                .map(repository::SyncItemBlobRow::to_stored_blob)
                .collect::<Vec<_>>()
        };
        if !source_icon_blobs.is_empty() {
            repository::enqueue_source_icon_uploads(pool, &group.group_id, &source_icon_blobs)
                .await?;
            self.runtime_state.source_asset_wake.notify_one();
        }
        preparation_guard.commit();
        let observation = self
            .pending_observations
            .lock()
            .expect("pending clipboard observations poisoned")
            .remove(&(operation.item_id.clone(), operation.source_revision.clone()));
        if let Some(observation) = observation.as_ref() {
            self.host
                .commit_outbound_observation(observation, fingerprint.as_deref());
        }
        Ok(ContentMaterialization::Stored {
            staging,
            has_attachments: !snapshot.blobs.is_empty(),
        })
    }

    pub(in crate::manager) fn discard_pending_observation(
        &self,
        item_id: &str,
        source_revision: &str,
    ) {
        self.pending_observations
            .lock()
            .expect("pending clipboard observations poisoned")
            .remove(&(item_id.to_owned(), source_revision.to_owned()));
    }
}
