use ecopaste_sync_protocol::{LanContentLevel, LanItemAck, SyncItemRecord, SyncItemWrite};

use super::super::*;
use super::*;

impl SyncManager {
    fn decrypt_local_or_fallback_snapshot(
        &self,
        meta: &repository::StoredSyncItemMeta,
        key: &[u8; 32],
        local_device_id: &str,
    ) -> SyncedItemSnapshot {
        if let (Some(item_key), Some(nonce), Some(ciphertext)) = (
            meta.item_key.as_deref(),
            meta.nonce.as_deref(),
            meta.ciphertext.as_deref(),
        ) {
            if let Ok(mut snapshot) = decrypt_stored_snapshot(
                key,
                item_key,
                meta.deleted,
                meta.protected,
                nonce,
                ciphertext,
            ) {
                overlay_meta_crdt_fields(&mut snapshot, meta, local_device_id);
                return snapshot;
            }
        }
        repository::snapshot_from_meta(meta, local_device_id)
    }

    /// Decrypts, validates, CRDT-merges, and persists one incoming remote snapshot.
    async fn ingest_single_remote_payload(
        &self,
        pool: &SqlitePool,
        key: &[u8; 32],
        local_device_id: &str,
        source_target_id: &str,
        removed_peers: &HashSet<String>,
        input: RemotePayloadInput<'_>,
    ) -> Result<Option<(SyncedItemSnapshot, bool, bool, bool)>> {
        if removed_peers.contains(input.updated_by_device_id) {
            return Ok(None);
        }
        let remote_snapshot = match crypto::decrypt_item_snapshot(
            key,
            input.item_key,
            input.deleted,
            input.protected,
            input.nonce,
            input.ciphertext,
        )
        .and_then(|snapshot| {
            validate_snapshot(&snapshot)?;
            Ok(snapshot)
        }) {
            Ok(snapshot) => snapshot,
            Err(error) => {
                log::warn!(
                    "ignore invalid remote sync item {}: {error:#}",
                    &input.item_key[..input.item_key.len().min(12)]
                );
                return Ok(None);
            }
        };
        let expected_item_key = crypto::derive_item_key(key, &remote_snapshot.sync_key);
        if expected_item_key != input.item_key {
            log::warn!(
                "ignore remote sync item {} with mismatched derived item_key",
                &input.item_key[..input.item_key.len().min(12)]
            );
            return Ok(None);
        }

        let _key_lock = self
            .runtime_state
            .lock_sync_key(&remote_snapshot.sync_key)
            .await;
        let existing = repository::load_sync_item_meta(pool, &remote_snapshot.sync_key).await?;
        if let Some(existing_meta) = &existing {
            // If a newer local content capture is still encrypting in the background, only a
            // strictly newer remote deletion tombstone may supersede it before prep finishes.
            let local_preparing_newer_content = (existing_meta.nonce.is_none()
                || existing_meta.prep_state == "pending_content")
                && existing_meta.is_present
                && existing_meta.content_version > remote_snapshot.content_version;
            let remote_deletes = !remote_snapshot.is_present
                && remote_snapshot.presence_version > existing_meta.presence_version;
            if local_preparing_newer_content && !remote_deletes {
                return Ok(None);
            }
        }

        let (
            final_snapshot,
            final_nonce,
            final_ciphertext,
            needs_apply,
            needs_blob_wake,
            re_push_required,
        ) = if let Some(existing_meta) = &existing {
            let local_snapshot =
                self.decrypt_local_or_fallback_snapshot(existing_meta, key, local_device_id);
            let merged = crate::model::merge_snapshots(&local_snapshot, &remote_snapshot);
            let newly_available_blobs = !merged.snapshot.deleted()
                && !merged.snapshot.blobs.is_empty()
                && existing_meta.local_state != "managed"
                && !input.available_blob_ids.is_empty();
            let needs_apply = merged.local_changed
                || (newly_available_blobs
                    && !existing_meta.needs_blob_pull
                    && existing_meta.remote_file_state.is_none());
            let needs_blob_wake = !merged.snapshot.deleted()
                && (existing_meta.needs_blob_pull || newly_available_blobs);
            if merged.remote_changed {
                let (nonce, ciphertext) = crypto::encrypt_item_snapshot(
                    key,
                    input.item_key,
                    merged.snapshot.deleted(),
                    merged.snapshot.protected(),
                    &merged.snapshot,
                )?;
                (
                    merged.snapshot,
                    nonce,
                    ciphertext,
                    needs_apply,
                    needs_blob_wake,
                    true,
                )
            } else {
                (
                    merged.snapshot,
                    input.nonce.to_vec(),
                    input.ciphertext.to_vec(),
                    needs_apply,
                    needs_blob_wake,
                    false,
                )
            }
        } else {
            let has_blobs = !remote_snapshot.deleted() && !remote_snapshot.blobs.is_empty();
            (
                remote_snapshot,
                input.nonce.to_vec(),
                input.ciphertext.to_vec(),
                true,
                has_blobs,
                false,
            )
        };

        let sync_key = final_snapshot.sync_key.clone();
        repository::store_merged_remote_item(
            pool,
            repository::StoreMergedRemoteItem {
                sync_key: &sync_key,
                item_key: input.item_key,
                updated_by_device_id: input.updated_by_device_id,
                hub_rev: input.hub_rev,
                remote_seq: input.remote_seq,
                source_target_id,
                snapshot: &final_snapshot,
                nonce: &final_nonce,
                ciphertext: &final_ciphertext,
                available_blob_ids: input.available_blob_ids,
                needs_apply,
                re_push_required,
            },
        )
        .await?;
        drop(_key_lock);
        if final_snapshot.deleted() {
            self.delivery.cancel_sync_key_transfers(&sync_key);
        }

        Ok(Some((
            final_snapshot,
            needs_apply,
            needs_blob_wake,
            re_push_required,
        )))
    }

    /// Merges a batch of `SyncItemRecord` rows pulled from Cloud (`items` + `conflicts`) or LAN.
    pub(in crate::manager) async fn ingest_remote_records(
        &self,
        pool: &SqlitePool,
        group: &GroupSecrets,
        source_target_id: &str,
        records: &[SyncItemRecord],
        is_cloud: bool,
    ) -> Result<IngestBatchSummary> {
        let mut summary = IngestBatchSummary::default();
        if records.is_empty() {
            return Ok(summary);
        }
        let _sync_activity = SyncActivityGuard::acquire();
        let removed_peers = repository::removed_peer_ids(pool).await?;
        let key = group.content_key_bytes()?;
        let local_device_id = self.identity.snapshot().device_id;

        for record in records {
            let Some((snapshot, needs_apply, needs_blob_wake, re_push)) = self
                .ingest_single_remote_payload(
                    pool,
                    &key,
                    &local_device_id,
                    source_target_id,
                    &removed_peers,
                    RemotePayloadInput {
                        item_key: &record.item_key,
                        updated_by_device_id: &record.updated_by_device_id,
                        hub_rev: is_cloud.then_some(record.hub_rev),
                        remote_seq: if is_cloud { 0 } else { record.seq },
                        deleted: record.deleted,
                        protected: record.protected,
                        nonce: &record.nonce,
                        ciphertext: &record.ciphertext,
                        available_blob_ids: &record.available_blob_ids,
                    },
                )
                .await?
            else {
                continue;
            };
            summary.needs_apply |= needs_apply;
            summary.needs_repush |= re_push;
            if needs_blob_wake || (needs_apply && !snapshot.deleted() && !snapshot.blobs.is_empty())
            {
                summary.needs_blob_pull = true;
            }
        }
        Ok(summary)
    }

    /// Merges incoming LAN `SyncItemWrite` pushes, persists inline items & file cards so 1-RTT
    /// `LanItemAck` receipts stay exact, advances contiguous `pull_cursor`, and returns deferred
    /// external side effects (clipboard writeback / UI notify) to run after flushing the response.
    pub(in crate::manager) async fn ingest_lan_writes(
        &self,
        pool: &SqlitePool,
        group: &GroupSecrets,
        sync_settings: &SyncSettings,
        peer_device_id: &str,
        writes: &[SyncItemWrite],
    ) -> Result<(Vec<LanItemAck>, bool, bool, InlineApplyEffects)> {
        if writes.is_empty() {
            return Ok((Vec::new(), false, false, InlineApplyEffects::empty()));
        }
        let _sync_activity = SyncActivityGuard::acquire();
        let removed_peers = repository::removed_peer_ids(pool).await?;
        let key = group.content_key_bytes()?;
        let local_device_id = self.identity.snapshot().device_id;
        let source_target_id = format!("peer:{peer_device_id}");
        let mut staged_acks = Vec::with_capacity(writes.len());
        let mut received_seqs = Vec::with_capacity(writes.len());
        let mut any_repush = false;

        for write in writes {
            let Some((snapshot, needs_apply, _needs_blob_wake, re_push)) = self
                .ingest_single_remote_payload(
                    pool,
                    &key,
                    &local_device_id,
                    &source_target_id,
                    &removed_peers,
                    RemotePayloadInput {
                        item_key: &write.item_key,
                        updated_by_device_id: &write.updated_by_device_id,
                        hub_rev: None,
                        remote_seq: write.local_seq,
                        deleted: write.deleted,
                        protected: write.protected,
                        nonce: &write.nonce,
                        ciphertext: &write.ciphertext,
                        available_blob_ids: &write.blob_ids,
                    },
                )
                .await?
            else {
                continue;
            };
            any_repush |= re_push;
            if needs_apply
                && !write.inline_blobs.is_empty()
                && !snapshot.deleted()
                && snapshot
                    .item
                    .as_ref()
                    .is_some_and(|item| item.kind == "image")
            {
                self.stage_lan_inline_image_blobs(&snapshot, &write.inline_blobs)
                    .await;
            }
            received_seqs.push(write.local_seq);
            staged_acks.push((write.item_key.clone(), write.local_seq, snapshot));
        }

        if !received_seqs.is_empty() {
            if let Err(error) = repository::advance_peer_pull_cursor_contiguous(
                pool,
                peer_device_id,
                &received_seqs,
            )
            .await
            {
                log::debug!("advance LAN peer pull cursor for {peer_device_id} failed: {error:#}");
            }
        }

        // Persist inline DB rows BEFORE replying so 1-RTT acks are exact, while deferring OS
        // clipboard writeback and UI notifications until after `write_frame`.
        let (has_pending_blobs, inline_effects) = self
            .apply_pending_inline_items_db(pool, group, sync_settings)
            .await?;

        let mut acks = Vec::with_capacity(staged_acks.len());
        let mut needs_blob_pull = has_pending_blobs;
        for (item_key, local_seq, snapshot) in staged_acks {
            let level = if snapshot.deleted() || snapshot.blobs.is_empty() {
                LanContentLevel::Complete
            } else {
                let meta = repository::load_sync_item_meta(pool, &snapshot.sync_key).await?;
                if meta.as_ref().is_some_and(|row| {
                    matches!(row.local_state.as_str(), "managed" | "external")
                        && row.item_id.is_some()
                }) {
                    LanContentLevel::Complete
                } else {
                    if meta.as_ref().is_some_and(|row| row.needs_blob_pull) {
                        needs_blob_pull = true;
                    }
                    LanContentLevel::Metadata
                }
            };
            acks.push(LanItemAck {
                item_key,
                local_seq,
                level,
            });
        }

        Ok((acks, needs_blob_pull, any_repush, inline_effects))
    }

    /// Sends `AckLanItems` with each peer's recorded `remote_seq` once blob materialization or
    /// manual download completes, covering both direct LAN pulls and dual-channel Cloud pulls.
    pub(in crate::manager) async fn send_lan_acks_for_completed_item(
        &self,
        pool: &SqlitePool,
        group: &GroupSecrets,
        sync_key: &str,
        item_key: &str,
    ) {
        let peer_seqs = match repository::lan_remote_seqs_for_item(pool, sync_key).await {
            Ok(seqs) => seqs,
            Err(error) => {
                log::debug!("read LAN remote sequences for ack failed: {error:#}");
                return;
            }
        };
        for (peer_device_id, remote_seq) in peer_seqs {
            let Some(control_conn) = self.cached_lan_connection(&peer_device_id) else {
                continue;
            };
            if let Err(error) = self
                .send_lan_acks(
                    &control_conn,
                    group,
                    vec![LanItemAck {
                        item_key: item_key.to_owned(),
                        local_seq: remote_seq,
                        level: LanContentLevel::Complete,
                    }],
                )
                .await
            {
                log::debug!(
                    "send LAN attachment completion ack to {peer_device_id} failed: {error:#}"
                );
            }
        }
    }
}
