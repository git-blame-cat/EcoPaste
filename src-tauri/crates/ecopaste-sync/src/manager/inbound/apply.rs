use super::super::*;
use super::*;

/// Reuses a same-content local file record only while every referenced path is still available.
async fn available_materialized_file_item(
    host: &dyn SyncHost,
    pool: &SqlitePool,
    resources: &Path,
    sync_key: &str,
    source_revision: &str,
    content_identity: Option<&str>,
) -> Result<Option<ClipboardItem>> {
    let Some(item) = db::items::find_item_by_sync_key(pool, sync_key)
        .await?
        .filter(|item| item.kind == ClipboardKind::Files && item.remote_file_state.is_none())
    else {
        return Ok(None);
    };
    let same_content = if item.source_revision == source_revision {
        true
    } else if let Some(content_identity) = content_identity {
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM sync_items WHERE item_id = ? AND content_identity = ?)",
        )
        .bind(&item.id)
        .bind(content_identity)
        .fetch_one(pool)
        .await?
    } else {
        false
    };
    if !same_content {
        return Ok(None);
    }
    let values = item
        .content
        .lines()
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>();
    if values.is_empty() {
        return Ok(None);
    }
    for value in values {
        let Ok(path) = host.resolve_shared_path(resources, value) else {
            return Ok(None);
        };
        if !tokio::fs::try_exists(path).await.unwrap_or(false) {
            return Ok(None);
        }
    }
    Ok(Some(item))
}

impl SyncManager {
    /// Applies all pending items that require zero network blob I/O and immediately runs external
    /// side effects (clipboard writeback, source icon wake, status refresh).
    pub(in crate::manager) async fn apply_pending_inline_items(
        &self,
        pool: &SqlitePool,
        group: &GroupSecrets,
        sync_settings: &SyncSettings,
    ) -> Result<bool> {
        let (has_pending_blobs, effects) = self
            .apply_pending_inline_items_db(pool, group, sync_settings)
            .await?;
        self.finish_inline_apply_effects(pool, effects).await?;
        Ok(has_pending_blobs)
    }

    /// Runs deferred post-apply side effects (clipboard writeback, overlay notify, icon wake, UI
    /// status emit) after network response frames have already been written.
    pub(in crate::manager) async fn finish_inline_apply_effects(
        &self,
        pool: &SqlitePool,
        effects: InlineApplyEffects,
    ) -> Result<()> {
        if let Some((item, file_entries)) = effects.latest_clipboard_item.as_ref() {
            let can_write = effects.auto_write_clipboard
                && self.host.clipboard_fingerprint_generation() == effects.clipboard_generation
                && repository::is_latest_clipboard_item(pool, &item.id).await?;
            self.write_latest_synced_item_to_clipboard(item, file_entries.as_deref(), can_write);
        }
        #[cfg(target_os = "android")]
        if effects.applied_any {
            self.host.notify_overlay_clipboard_changed();
        }
        if effects.source_assets_pending {
            self.runtime_state.source_asset_wake.notify_one();
        }
        if effects.applied_any {
            self.emit_updated();
        }
        Ok(())
    }

    /// Applies all pending inline items to SQLite without blocking on OS clipboard writeback.
    pub(super) async fn apply_pending_inline_items_db(
        &self,
        pool: &SqlitePool,
        group: &GroupSecrets,
        sync_settings: &SyncSettings,
    ) -> Result<(bool, InlineApplyEffects)> {
        let key = group.content_key_bytes()?;
        let history = self.host.settings_snapshot().clipboard.history;
        let history_target_bytes = history_target_bytes(&history);
        let clipboard_generation = self.host.clipboard_fingerprint_generation();
        let mut latest_clipboard_item: Option<(
            ClipboardItem,
            Option<Vec<SyncFileEntryFingerprint>>,
        )> = None;
        let mut source_assets_pending = false;
        let mut applied_any = false;
        let mut has_pending_blobs = false;

        loop {
            let pending = repository::list_items_needing_apply(pool, 64).await?;
            if pending.is_empty() {
                break;
            }
            let batch_len = pending.len();

            for chunk in pending.chunks(16) {
                let _apply_guard = self.apply_lock.lock().await;
                for meta in chunk {
                    let (Some(item_key), Some(nonce), Some(ciphertext)) = (
                        meta.item_key.as_deref(),
                        meta.nonce.as_deref(),
                        meta.ciphertext.as_deref(),
                    ) else {
                        repository::clear_item_needs_apply(pool, &meta.sync_key).await?;
                        continue;
                    };
                    let snapshot = match decrypt_stored_snapshot(
                        &key,
                        item_key,
                        meta.deleted,
                        meta.protected,
                        nonce,
                        ciphertext,
                    )
                    .and_then(|snapshot| {
                        validate_snapshot(&snapshot)?;
                        Ok(snapshot)
                    }) {
                        Ok(snapshot) => snapshot,
                        Err(error) => {
                            log::warn!(
                                "discard invalid pending sync item {}: {error:#}",
                                meta.sync_key
                            );
                            repository::clear_item_needs_apply(pool, &meta.sync_key).await?;
                            continue;
                        }
                    };

                    if !snapshot.is_present {
                        self.apply_tombstone_snapshot(pool, &snapshot.sync_key)
                            .await?;
                        repository::mark_item_applied(pool, &meta.sync_key, None, "managed", None)
                            .await?;
                        applied_any = true;
                        continue;
                    }

                    let Some(synced_item) = snapshot.item.as_ref() else {
                        let existing_id =
                            self.apply_metadata_only_snapshot(pool, &snapshot).await?;
                        repository::mark_item_applied(
                            pool,
                            &meta.sync_key,
                            existing_id.as_deref(),
                            &meta.local_state,
                            None,
                        )
                        .await?;
                        applied_any |= existing_id.is_some();
                        continue;
                    };

                    source_assets_pending |= snapshot
                        .source_app
                        .as_ref()
                        .and_then(valid_source_icon)
                        .is_some();

                    let kind = parse_kind(&synced_item.kind)?;
                    match kind {
                        ClipboardKind::Text => {
                            let (item_id, item, fingerprint, deduplicated) = self
                                .apply_materialized_snapshot(pool, &snapshot, group, false, false)
                                .await?;
                            repository::mark_item_applied(
                                pool,
                                &meta.sync_key,
                                (!item_id.is_empty()).then_some(item_id.as_str()),
                                "managed",
                                None,
                            )
                            .await?;
                            if !item_id.is_empty() {
                                self.emit_clipboard_item_updated(&item, deduplicated);
                                if latest_clipboard_item
                                    .as_ref()
                                    .is_none_or(|(latest, _)| item.updated_at >= latest.updated_at)
                                {
                                    latest_clipboard_item = Some((item, fingerprint));
                                }
                                applied_any = true;
                            }
                        }
                        ClipboardKind::Image => {
                            // Reuse local image immediately if already present on disk (e.g. metadata update).
                            let already_local = if let Some(existing) =
                                db::items::find_item_by_sync_key(pool, &snapshot.sync_key).await?
                            {
                                existing.kind == ClipboardKind::Image
                                    && self.host.image_origin_path(&existing.content).is_file()
                            } else {
                                false
                            };
                            if already_local {
                                let (item_id, item, _, deduplicated) = self
                                    .apply_materialized_snapshot(
                                        pool, &snapshot, group, true, false,
                                    )
                                    .await?;
                                repository::mark_item_applied(
                                    pool,
                                    &meta.sync_key,
                                    (!item_id.is_empty()).then_some(item_id.as_str()),
                                    "managed",
                                    None,
                                )
                                .await?;
                                if !item_id.is_empty() {
                                    self.emit_clipboard_item_updated(&item, deduplicated);
                                    applied_any = true;
                                }
                            } else if let Some(staged_image) =
                                self.find_staged_inline_image(&snapshot)
                            {
                                match self
                                    .apply_materialized_snapshot(
                                        pool, &snapshot, group, false, false,
                                    )
                                    .await
                                {
                                    Ok((item_id, item, fingerprint, deduplicated)) => {
                                        if !item_id.is_empty() {
                                            if let Ok(sources) = self
                                                .materialized_blob_sources(
                                                    &item,
                                                    &snapshot.blobs,
                                                    std::slice::from_ref(&staged_image),
                                                )
                                                .await
                                            {
                                                for source_blob in sources {
                                                    let _ = repository::update_blob_local_source(
                                                        pool,
                                                        &meta.sync_key,
                                                        &source_blob.blob_id,
                                                        source_blob.encrypted_path.as_str(),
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
                                        let _ =
                                            tokio::fs::remove_file(&staged_image.encrypted_path)
                                                .await;
                                        if !item_id.is_empty() {
                                            self.emit_clipboard_item_updated(&item, deduplicated);
                                            if latest_clipboard_item.as_ref().is_none_or(
                                                |(latest, _)| item.updated_at >= latest.updated_at,
                                            ) {
                                                latest_clipboard_item = Some((item, fingerprint));
                                            }
                                            applied_any = true;
                                        }
                                    }
                                    Err(error) => {
                                        log::warn!(
                                            "inline LAN image materialize failed for {}: {error:#}",
                                            meta.sync_key
                                        );
                                        let _ =
                                            tokio::fs::remove_file(&staged_image.encrypted_path)
                                                .await;
                                        repository::mark_item_needs_blob_pull(
                                            pool,
                                            &meta.sync_key,
                                            None,
                                            "metadata",
                                            None,
                                        )
                                        .await?;
                                        has_pending_blobs = true;
                                    }
                                }
                            } else {
                                repository::mark_item_needs_blob_pull(
                                    pool,
                                    &meta.sync_key,
                                    None,
                                    "metadata",
                                    None,
                                )
                                .await?;
                                has_pending_blobs = true;
                            }
                        }
                        ClipboardKind::Files => {
                            let resources = self.host.app_paths()?.resources_dir()?;
                            let source_revision = synced_item
                                .source_revision
                                .as_deref()
                                .unwrap_or(&snapshot.sync_key);
                            if let Some(existing) = available_materialized_file_item(
                                self.host.as_ref(),
                                pool,
                                &resources,
                                &snapshot.sync_key,
                                source_revision,
                                snapshot.content_identity.as_deref(),
                            )
                            .await?
                            {
                                let _ = self.apply_metadata_only_snapshot(pool, &snapshot).await?;
                                repository::mark_item_applied(
                                    pool,
                                    &meta.sync_key,
                                    Some(&existing.id),
                                    "managed",
                                    None,
                                )
                                .await?;
                                self.emit_clipboard_item_updated(&existing, true);
                                applied_any = true;
                                continue;
                            }

                            // Preserve externally saved file cards when only metadata (favorite/pin/note) changed.
                            if matches!(meta.local_state.as_str(), "external" | "external_missing")
                            {
                                if let Some(existing) =
                                    db::items::find_item_by_sync_key(pool, &snapshot.sync_key)
                                        .await?
                                {
                                    let _ =
                                        self.apply_metadata_only_snapshot(pool, &snapshot).await?;
                                    repository::mark_item_applied(
                                        pool,
                                        &meta.sync_key,
                                        Some(&existing.id),
                                        &meta.local_state,
                                        Some("available"),
                                    )
                                    .await?;
                                    self.emit_clipboard_item_updated(&existing, true);
                                    applied_any = true;
                                    continue;
                                }
                            }

                            // Always materialize or refresh the remote file metadata card immediately.
                            let (card_id, card_item, deduplicated) = self
                                .apply_remote_file_metadata_snapshot(pool, &snapshot, group)
                                .await?;
                            if !card_id.is_empty() {
                                self.emit_clipboard_item_updated(&card_item, deduplicated);
                                applied_any = true;
                            }
                            if should_defer_remote_file_download(
                                &snapshot,
                                sync_settings.auto_download_max_mb,
                                history_target_bytes,
                            ) {
                                repository::mark_item_applied(
                                    pool,
                                    &meta.sync_key,
                                    (!card_id.is_empty()).then_some(card_id.as_str()),
                                    "metadata",
                                    Some("available"),
                                )
                                .await?;
                            } else {
                                repository::mark_item_needs_blob_pull(
                                    pool,
                                    &meta.sync_key,
                                    (!card_id.is_empty()).then_some(card_id.as_str()),
                                    "metadata",
                                    Some("available"),
                                )
                                .await?;
                                has_pending_blobs = true;
                            }
                        }
                    }
                }
                drop(_apply_guard);
                tokio::task::yield_now().await;
            }
            if batch_len < 64 {
                break;
            }
        }

        Ok((
            has_pending_blobs,
            InlineApplyEffects {
                latest_clipboard_item,
                clipboard_generation,
                auto_write_clipboard: sync_settings.auto_write_clipboard,
                source_assets_pending,
                applied_any,
            },
        ))
    }

    async fn apply_metadata_only_snapshot(
        &self,
        pool: &SqlitePool,
        snapshot: &SyncedItemSnapshot,
    ) -> Result<Option<String>> {
        let existing: Option<String> = sqlx::query_scalar(
            "SELECT id FROM clipboard_items WHERE sync_key = ? ORDER BY created_at DESC LIMIT 1",
        )
        .bind(&snapshot.sync_key)
        .fetch_optional(pool)
        .await
        .context("find clipboard item for metadata snapshot")?;
        let Some(item_id) = existing else {
            return Ok(None);
        };
        sqlx::query(
            r#"
            UPDATE clipboard_items
            SET is_favorite = CASE WHEN ? > 0 THEN ? ELSE is_favorite END,
                is_pinned = CASE WHEN ? > 0 THEN ? ELSE is_pinned END,
                note = CASE WHEN ? > 0 THEN ? ELSE note END
            WHERE id = ?
            "#,
        )
        .bind(i64::try_from(snapshot.favorite_version.seq).unwrap_or(i64::MAX))
        .bind(snapshot.is_favorite)
        .bind(i64::try_from(snapshot.pinned_version.seq).unwrap_or(i64::MAX))
        .bind(snapshot.is_pinned)
        .bind(i64::try_from(snapshot.note_version.seq).unwrap_or(i64::MAX))
        .bind(snapshot.note.as_deref())
        .bind(&item_id)
        .execute(pool)
        .await
        .context("apply metadata-only sync snapshot")?;

        self.host.emit_clipboard_updated(serde_json::json!({
            "id": item_id,
            "deduplicated": true,
            "reconciled": true,
        }));
        Ok(Some(item_id))
    }

    async fn apply_remote_file_metadata_snapshot(
        &self,
        pool: &SqlitePool,
        snapshot: &SyncedItemSnapshot,
        group: &GroupSecrets,
    ) -> Result<(String, ClipboardItem, bool)> {
        let synced = snapshot
            .item
            .as_ref()
            .context("missing item in remote file snapshot")?;
        if parse_kind(&synced.kind)? != ClipboardKind::Files {
            bail!("不支持的远端文件元数据");
        }
        let mut manifests = snapshot
            .blobs
            .iter()
            .filter(|blob| blob.role == BlobRole::File)
            .collect::<Vec<_>>();
        manifests.sort_by_key(|blob| blob.file_index.unwrap_or(u32::MAX));
        let content = manifests
            .iter()
            .map(|blob| sanitize_name(&blob.name))
            .collect::<Vec<_>>()
            .join("\n");
        if content.is_empty() {
            bail!("远端文件元数据为空");
        }

        let (created_at, updated_at) = synced_item_timestamps(synced, synced.created_at_ms);
        let source_updated_at = synced
            .source_updated_at_ms
            .and_then(|value| Utc.timestamp_millis_opt(value).single())
            .unwrap_or(updated_at);
        let source_revision = synced
            .source_revision
            .clone()
            .unwrap_or_else(|| snapshot.sync_key.clone());
        let source_app_id = if let Some(source_app) = snapshot.source_app.as_ref() {
            match self
                .resolve_received_source_app(
                    pool,
                    group,
                    source_app,
                    source_updated_at,
                    &source_revision,
                )
                .await
            {
                Ok(app_id) => Some(app_id),
                Err(error) => {
                    log::warn!("ignore invalid synchronized source app: {error}");
                    None
                }
            }
        } else {
            None
        };
        let sync_key = snapshot.sync_key.clone();
        let mut item = ClipboardItem {
            id: Uuid::new_v4().to_string(),
            kind: ClipboardKind::Files,
            sub_kind: None,
            group_id: None,
            source_app_id,
            source_revision,
            source_device_id: synced.source_device_id.clone(),
            source_device_name: synced.source_device_name.clone(),
            source_updated_at: Some(source_updated_at),
            source_device_is_local: false,
            content: content.clone(),
            content_hash: sync_key.clone(),
            sync_key,
            search_text: Some(content),
            summary: synced.summary.clone(),
            text_char_count: None,
            file_types: synced.file_types.clone(),
            size: synced.size,
            width: None,
            height: None,
            use_count: 1,
            is_favorite: snapshot.is_favorite,
            is_pinned: snapshot.is_pinned,
            is_sensitive: synced.is_sensitive,
            platform: parse_platform(&synced.source_platform),
            note: snapshot.note.clone(),
            created_at,
            updated_at,
            source_app_name: None,
            source_app_icon_file: None,
            source_app_icon_path: None,
            source_app_accent_start: None,
            source_app_accent_end: None,
            image_thumbnail_path: None,
            file_entries: None,
            files_preview_kind: None,
            remote_file_state: Some("available".to_owned()),
            available_actions: Vec::new(),
            color_preview: None,
            display_created_at: String::new(),
        };
        let result = db::items::upsert_remote_file_item(pool, &item).await?;
        item.id.clone_from(&result.id);
        if let Some(materialized) = db::items::find_item_by_id(pool, &result.id).await? {
            item = materialized;
        }
        Ok((result.id, item, result.deduplicated))
    }
}
