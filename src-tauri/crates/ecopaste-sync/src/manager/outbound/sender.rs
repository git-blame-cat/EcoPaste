use super::super::*;
use super::*;

impl SyncManager {
    /// Builds a privacy-preserving source reference and reuses the existing blob transport.
    pub(super) async fn build_source_app_ref(
        &self,
        item: &ClipboardItem,
        group: &GroupSecrets,
        blob_root: &Path,
        stored_blobs: &mut Vec<StoredBlob>,
    ) -> Result<Option<SourceAppRef>> {
        let Some(app_id) = item.source_app_id.as_deref() else {
            return Ok(None);
        };
        let pool = self.pool().await;
        let Some(mut app) = db::apps::find_app_by_id(&pool, app_id).await? else {
            return Ok(None);
        };
        let key = group.content_key_bytes()?;
        let source_key = source_app_key(&key, app.platform, &app.id);
        let mut icon_ref = None;
        if let Some(icon_file) = app.icon_file.clone() {
            let cache_key = (group.group_id.clone(), icon_file.clone());
            let cached = self
                .runtime_state
                .prepared_source_icons
                .read()
                .expect("prepared source icons poisoned")
                .get(&cache_key)
                .cloned();
            let cached_usable = cached.as_ref().is_some_and(|entry| {
                let uploaded = self
                    .runtime_state
                    .uploaded_source_icons
                    .read()
                    .expect("uploaded source icons poisoned")
                    .contains(&(group.group_id.clone(), entry.blob.blob_id.clone()));
                uploaded || Path::new(&entry.blob.encrypted_path).is_file()
            });
            if let Some(entry) = cached.filter(|_| cached_usable) {
                icon_ref = Some(entry.icon_ref);
                stored_blobs.push(entry.blob);
            } else {
                match self.host.refresh_app_icon_metadata(&icon_file) {
                    Ok(metadata) => {
                        app.icon_file = Some(metadata.file_name.clone());
                        app.icon_hash = Some(metadata.icon_hash.clone());
                        app.accent_start = Some(metadata.accent_start.clone());
                        app.accent_end = Some(metadata.accent_end.clone());
                        if let Err(error) = db::apps::upsert_app(&pool, &app).await {
                            log::warn!(
                                "persist normalized source app icon metadata failed: {error}"
                            );
                        }
                        let source = self.host.app_icon_path(&metadata.file_name);
                        let source_for_task = source.clone();
                        let root = blob_root.to_path_buf();
                        let hash = metadata.icon_hash.clone();
                        let encrypted = tokio::task::spawn_blocking(move || {
                            crypto::encrypt_stable_blob(&source_for_task, &root, &key, &hash)
                        })
                        .await;
                        match encrypted {
                            Ok(Ok(mut blob)) => {
                                blob.source_path = Some(source.to_string_lossy().into_owned());
                                let built_ref = SourceIconRef {
                                    icon_hash: metadata.icon_hash,
                                    blob_id: blob.blob_id.clone(),
                                    original_size: metadata.original_size,
                                    encrypted_size: blob.size,
                                };
                                self.runtime_state
                                    .prepared_source_icons
                                    .write()
                                    .expect("prepared source icons poisoned")
                                    .insert(
                                        cache_key,
                                        crate::manager::runtime_state::PreparedSourceIconCache {
                                            icon_ref: built_ref.clone(),
                                            blob: blob.clone(),
                                        },
                                    );
                                icon_ref = Some(built_ref);
                                stored_blobs.push(blob);
                            }
                            Ok(Err(error)) => {
                                log::warn!("encrypt source app icon failed: {error}");
                            }
                            Err(error) => {
                                log::warn!("source app icon encryption task failed: {error}");
                            }
                        }
                    }
                    Err(error) => {
                        log::warn!("normalize source app icon {icon_file} failed: {error}");
                    }
                }
            }
        }
        let (fallback_start, fallback_end) = self.host.fallback_accent_colors(&source_key);
        Ok(Some(SourceAppRef {
            version: 1,
            source_key,
            platform: platform_string(app.platform).to_owned(),
            display_name: sanitize_source_app_name(&app.name),
            icon: icon_ref,
            accent_start: Some(app.accent_start.unwrap_or(fallback_start)),
            accent_end: Some(app.accent_end.unwrap_or(fallback_end)),
        }))
    }

    /// Verifies that all underlying local or externally saved files still exist before staging
    /// a manual retry/upload, surfacing a clear missing-file error instead of a silent no-op.
    pub(in crate::manager) async fn ensure_file_upload_sources_available(
        &self,
        pool: &SqlitePool,
        item: &ClipboardItem,
        lang: ecopaste_core::settings::Language,
    ) -> Result<()> {
        let resources = self.host.app_paths()?.resources_dir()?;
        let sources = self.file_upload_sources(pool, item, &resources).await?;
        if sources.is_empty() {
            bail!(ecopaste_core::i18n::commands::label(
                lang,
                ecopaste_core::i18n::commands::Key::AndroidFileMissing
            ));
        }
        for source in &sources {
            if let Some(path) = source.path() {
                if !tokio::fs::try_exists(path).await.unwrap_or(false) {
                    bail!(ecopaste_core::i18n::commands::label(
                        lang,
                        ecopaste_core::i18n::commands::Key::AndroidFileMissing
                    ));
                }
            }
        }
        Ok(())
    }

    /// Computes total byte size for a local file entry and rejects items with missing paths.
    async fn backfill_file_item_size(
        &self,
        pool: &SqlitePool,
        item: &ClipboardItem,
        sources: &[FileUploadSource],
        resources: &Path,
    ) -> Result<Option<u64>> {
        for source in sources {
            if let Some(path) = source.path() {
                if !tokio::fs::try_exists(path).await.unwrap_or(false) {
                    return Ok(None);
                }
            }
        }
        if let Some(size) = item.size.and_then(|value| u64::try_from(value).ok()) {
            return Ok(Some(size));
        }
        #[cfg(target_os = "android")]
        if item.remote_file_state.is_some() {
            let total = sources
                .iter()
                .filter_map(|source| source.expected_size)
                .fold(0_u64, u64::saturating_add);
            return Ok(Some(total));
        }
        match self
            .host
            .calculate_current_file_item_size(pool, item, resources)
            .await
        {
            Ok(Some(size)) => Ok(u64::try_from(size).ok()),
            Ok(None) | Err(_) => Ok(None),
        }
    }

    /// Recovers local history omitted before captures were retained while synchronization paused.
    pub(in crate::manager) async fn backfill_local_history(
        &self,
        pool: &SqlitePool,
        group: &GroupSecrets,
    ) -> Result<()> {
        if repository::history_backfill_completed(pool, &group.group_id).await? {
            return Ok(());
        }

        let snapshot = self.host.settings_snapshot();
        let sync_sensitive = snapshot.sync.sync_sensitive;
        let auto_upload_max_mb = snapshot.sync.auto_upload_max_mb;
        let history = snapshot.clipboard.history;
        let cutoff = retention_cutoff(&history.retention, Utc::now());
        let max_count = (history.max_count > 0).then_some(history.max_count as usize);
        let resources = self.host.app_paths()?.resources_dir()?;

        let item_ids = db::items::local_item_ids_for_sync(pool).await?;
        let mut selected = Vec::new();
        let mut valid_count = 0_usize;
        for item_id in item_ids {
            let Some(mut item) = db::items::find_item_by_id(pool, &item_id).await? else {
                continue;
            };
            if !item.is_favorite && !item.is_pinned {
                if cutoff.is_some_and(|cutoff| item.created_at < cutoff)
                    || max_count.is_some_and(|limit| valid_count >= limit)
                {
                    continue;
                }
                valid_count += 1;
            }
            if item.is_sensitive && !sync_sensitive {
                continue;
            }
            match item.kind {
                ClipboardKind::Text => selected.push(item),
                ClipboardKind::Image => {
                    let path = self.host.image_origin_path(&item.content);
                    let Ok(metadata) = tokio::fs::metadata(&path).await else {
                        continue;
                    };
                    if !metadata.is_file() {
                        continue;
                    }
                    selected.push(item);
                }
                ClipboardKind::Files => {
                    let Ok(sources) = self.file_upload_sources(pool, &item, &resources).await
                    else {
                        continue;
                    };
                    if sources.is_empty() {
                        continue;
                    }
                    let Some(size) = self
                        .backfill_file_item_size(pool, &item, &sources, &resources)
                        .await?
                    else {
                        continue;
                    };
                    if item.size.is_none() {
                        let size_i64 = i64::try_from(size).unwrap_or(i64::MAX);
                        let _ = db::items::fill_file_item_size(
                            pool,
                            &item.id,
                            &item.source_revision,
                            size_i64,
                        )
                        .await;
                        item.size = Some(size_i64);
                    }
                    if permits_automatic_file_upload(size, auto_upload_max_mb)
                        || sources.iter().all(|source| !source.is_directory)
                    {
                        selected.push(item);
                    }
                }
            }
        }
        // Stage newest-first in small cooperative steps so realtime copies always jump ahead.
        for item in selected {
            db::sync_items::stage_existing_content(
                pool,
                &item,
                db::sync_items::ContentSyncOptions {
                    history_backfill: true,
                    ..Default::default()
                },
            )
            .await?;
            tokio::task::yield_now().await;
        }
        repository::mark_history_backfill_completed(pool, &group.group_id).await?;
        self.notify_local_outbox();
        self.emit_updated();
        Ok(())
    }
}
