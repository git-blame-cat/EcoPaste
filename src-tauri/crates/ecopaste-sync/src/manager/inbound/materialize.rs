use super::super::*;

impl SyncManager {
    /// Verifies and stages small LAN-inlined encrypted image blobs so inline apply completes in 1 RTT.
    pub(super) async fn stage_lan_inline_image_blobs(
        &self,
        snapshot: &SyncedItemSnapshot,
        inline_blobs: &[ecopaste_sync_protocol::InlineBlobPayload],
    ) {
        let Ok(resources) = self
            .host
            .app_paths()
            .and_then(|paths| Ok(paths.resources_dir()?))
        else {
            return;
        };
        let staging_root = resources.join(SYNC_STAGING_DIR);
        for inline in inline_blobs {
            let Some(manifest) = snapshot.blobs.iter().find(|blob| {
                blob.role == BlobRole::Image
                    && !blob.stream_commitment
                    && blob.blob_id == inline.blob_id
            }) else {
                continue;
            };
            if inline.ciphertext.is_empty()
                || inline.ciphertext.len() > ecopaste_sync_protocol::LAN_INLINE_BLOB_MAX_BYTES
                || inline.ciphertext.len() as u64 != manifest.encrypted_size
            {
                continue;
            }
            if blake3::hash(&inline.ciphertext).to_hex().as_str() != inline.blob_id.as_str() {
                log::warn!(
                    "discard LAN inline image blob with mismatched digest: {}",
                    &inline.blob_id[..inline.blob_id.len().min(12)]
                );
                continue;
            }
            let Ok(path) = crypto::blob_path(&staging_root, &inline.blob_id) else {
                continue;
            };
            if path.is_file()
                && path
                    .metadata()
                    .is_ok_and(|meta| meta.len() == manifest.encrypted_size)
            {
                continue;
            }
            if let Some(parent) = path.parent() {
                if tokio::fs::create_dir_all(parent).await.is_err() {
                    continue;
                }
            }
            let temp_path = path.with_extension(format!("inline.{}.tmp", uuid::Uuid::new_v4()));
            if tokio::fs::write(&temp_path, &inline.ciphertext)
                .await
                .is_err()
            {
                let _ = tokio::fs::remove_file(&temp_path).await;
                continue;
            }
            if tokio::fs::rename(&temp_path, &path).await.is_err() {
                let _ = tokio::fs::remove_file(&temp_path).await;
            }
        }
    }

    /// Returns the staged inline encrypted image blob if it is already verified on disk.
    pub(super) fn find_staged_inline_image(
        &self,
        snapshot: &SyncedItemSnapshot,
    ) -> Option<StoredBlob> {
        let manifest = snapshot
            .blobs
            .iter()
            .find(|blob| blob.role == BlobRole::Image && !blob.stream_commitment)?;
        let staging_root = self
            .host
            .app_paths()
            .and_then(|paths| Ok(paths.resources_dir()?))
            .ok()?
            .join(SYNC_STAGING_DIR);
        let path = crypto::blob_path(&staging_root, &manifest.blob_id).ok()?;
        let len = path.metadata().ok()?.len();
        if len != manifest.encrypted_size {
            return None;
        }
        Some(StoredBlob {
            blob_id: manifest.blob_id.clone(),
            encrypted_path: path.to_string_lossy().into_owned(),
            size: manifest.encrypted_size,
            source_path: None,
            source_is_directory: false,
            stream_nonce: None,
        })
    }

    pub(super) async fn apply_materialized_snapshot(
        &self,
        pool: &SqlitePool,
        snapshot: &SyncedItemSnapshot,
        group: &GroupSecrets,
        skip_existing_image_decrypt: bool,
        lock_apply: bool,
    ) -> Result<(
        String,
        ClipboardItem,
        Option<Vec<SyncFileEntryFingerprint>>,
        bool,
    )> {
        let _sync_activity = SyncActivityGuard::acquire();
        let synced = snapshot
            .item
            .as_ref()
            .context("missing item in materialized snapshot")?;
        let kind = parse_kind(&synced.kind)?;
        let image_apply_guard =
            if lock_apply && kind == ClipboardKind::Image && !skip_existing_image_decrypt {
                Some(self.apply_lock.lock().await)
            } else {
                None
            };
        let mut resource_guard = if kind == ClipboardKind::Image {
            Some(self.host.lock_shared_files().await)
        } else {
            None
        };
        let resources = self.host.app_paths()?.resources_dir()?;
        let blob_root = resources.join(SYNC_STAGING_DIR);
        let mut file_apply_guard = None;
        let (content, files_fingerprint) = match kind {
            ClipboardKind::Text => (synced.content.clone(), None),
            ClipboardKind::Image => {
                let manifest = snapshot
                    .blobs
                    .iter()
                    .find(|blob| blob.role == BlobRole::Image)
                    .context("同步图片缺少数据")?;
                let image_name = sanitize_name(&manifest.name);
                let destination = self.host.image_origin_path(&image_name);
                if !(skip_existing_image_decrypt && destination.is_file()) {
                    let encrypted = crypto::blob_path(&blob_root, &manifest.blob_id)?;
                    let key = group.content_key_bytes()?;
                    let original_size = manifest.original_size;
                    tokio::task::spawn_blocking(move || {
                        crypto::decrypt_blob(&encrypted, &destination, original_size, &key)
                    })
                    .await
                    .context("image decryption task failed")??;
                }
                (image_name, None)
            }
            ClipboardKind::Files => {
                let temporary = tempfile::Builder::new()
                    .prefix("sync-receive-")
                    .tempdir_in(&resources)?;
                let directory = temporary.path().join("files");
                let final_directory = resources
                    .join("sync-files")
                    .join(Uuid::new_v4().to_string());
                let mut paths = Vec::new();
                let mut file_fingerprints = Vec::new();
                for manifest in &snapshot.blobs {
                    if manifest.role != BlobRole::File {
                        continue;
                    }
                    let destination = synced_file_destination(
                        &directory,
                        manifest.file_index.unwrap_or(0),
                        &manifest.name,
                    );
                    let encrypted = crypto::blob_path(&blob_root, &manifest.blob_id)?;
                    let key = group.content_key_bytes()?;
                    let size = manifest.original_size;
                    let destination_for_task = destination.clone();
                    let is_directory = manifest.is_directory_archive;
                    let stream_commitment = manifest.stream_commitment;
                    let expected_blob_id = manifest.blob_id.clone();
                    let content_hash = tokio::task::spawn_blocking(move || {
                        if is_directory {
                            let archive_path =
                                destination_for_task.with_extension("ecopaste-dir.zip");
                            crypto::decrypt_blob(&encrypted, &archive_path, size, &key)?;
                            let fingerprint = crypto::extract_directory_archive(
                                &archive_path,
                                &destination_for_task,
                            )?;
                            fs::remove_file(archive_path).ok();
                            Ok::<_, anyhow::Error>(fingerprint)
                        } else {
                            let content_hash = crypto::decrypt_blob_with_fingerprint(
                                &encrypted,
                                &destination_for_task,
                                size,
                                &key,
                            )?;
                            if stream_commitment {
                                crypto::verify_stream_blob_id(
                                    &key,
                                    &encrypted,
                                    &content_hash,
                                    &expected_blob_id,
                                )?;
                            }
                            Ok(content_hash)
                        }
                    })
                    .await
                    .context("file decryption task failed")??;
                    file_fingerprints.push(SyncFileEntryFingerprint {
                        name: manifest.name.clone(),
                        is_directory,
                        content_hash,
                    });
                    paths.push(destination.to_string_lossy().into_owned());
                }
                if kind == ClipboardKind::Files {
                    file_apply_guard = Some(self.apply_lock.lock().await);
                    resource_guard = Some(self.host.lock_shared_files().await);
                }
                tokio::fs::create_dir_all(resources.join("sync-files")).await?;
                tokio::fs::rename(&directory, &final_directory).await?;
                let physical_content = paths
                    .iter()
                    .map(|path| {
                        final_directory
                            .join(
                                Path::new(path)
                                    .strip_prefix(&directory)
                                    .expect("received file is inside temporary directory"),
                            )
                            .to_string_lossy()
                            .into_owned()
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                let content = self
                    .host
                    .normalize_owned_shared_content(&resources, &physical_content)?
                    .context("materialized synchronized files are outside the managed root")?;
                (
                    content,
                    (!file_fingerprints.is_empty()).then_some(file_fingerprints),
                )
            }
        };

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
            kind,
            sub_kind: synced.sub_kind.as_deref().map(parse_sub_kind).transpose()?,
            group_id: None,
            source_app_id,
            source_revision,
            source_device_id: synced.source_device_id.clone(),
            source_device_name: synced.source_device_name.clone(),
            source_updated_at: Some(source_updated_at),
            source_device_is_local: false,
            content_hash: if kind == ClipboardKind::Files {
                db::items::content_hash(kind, &content)
            } else {
                sync_key.clone()
            },
            sync_key,
            content,
            search_text: synced.search_text.clone(),
            summary: synced.summary.clone(),
            text_char_count: None,
            file_types: synced.file_types.clone(),
            size: synced.size,
            width: synced.width,
            height: synced.height,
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
            remote_file_state: None,
            available_actions: Vec::new(),
            color_preview: None,
            display_created_at: String::new(),
        };
        let result = db::items::upsert_materialized_synced_item(pool, &item).await?;
        drop(resource_guard);
        drop(file_apply_guard);
        drop(image_apply_guard);
        if result.id.is_empty() {
            return Ok((String::new(), item, None, result.deduplicated));
        }
        item.id.clone_from(&result.id);
        if let Some(materialized) = db::items::find_item_by_id(pool, &result.id).await? {
            item = materialized;
        }
        let fingerprint = files_fingerprint;
        Ok((result.id, item, fingerprint, result.deduplicated))
    }

    /// Maps a materialized item back to its plaintext sources so staging ciphertext can be deleted.
    pub(super) async fn materialized_blob_sources(
        &self,
        item: &ClipboardItem,
        manifests: &[BlobManifest],
        staged: &[StoredBlob],
    ) -> Result<Vec<StoredBlob>> {
        let resources = self.host.app_paths()?.resources_dir()?;
        let source_paths = match item.kind {
            ClipboardKind::Text => Vec::new(),
            ClipboardKind::Image => vec![self.host.image_origin_path(&item.content)],
            ClipboardKind::Files => item
                .content
                .lines()
                .filter(|value| !value.is_empty())
                .map(|value| self.host.resolve_shared_path(&resources, value))
                .collect::<Result<Vec<_>>>()?,
        };
        let content_manifests = manifests
            .iter()
            .filter(|manifest| {
                manifest.role != BlobRole::Image || item.kind == ClipboardKind::Image
            })
            .collect::<Vec<_>>();
        if content_manifests.len() != source_paths.len() {
            bail!("materialized sync blob source count mismatch");
        }
        let mut sources = Vec::with_capacity(source_paths.len());
        for (manifest, source_path) in content_manifests.into_iter().zip(source_paths) {
            let staged = staged
                .iter()
                .find(|blob| blob.blob_id == manifest.blob_id)
                .context("materialized sync blob staging is missing")?;
            sources.push(StoredBlob {
                blob_id: staged.blob_id.clone(),
                encrypted_path: staged.encrypted_path.clone(),
                size: staged.size,
                source_path: Some(source_path.to_string_lossy().into_owned()),
                source_is_directory: manifest.is_directory_archive,
                stream_nonce: Some(crypto::blob_stream_nonce(Path::new(
                    &staged.encrypted_path,
                ))?),
            });
        }
        Ok(sources)
    }

    pub(super) fn write_latest_synced_item_to_clipboard(
        &self,
        item: &ClipboardItem,
        file_entries: Option<&[SyncFileEntryFingerprint]>,
        auto_write_clipboard: bool,
    ) {
        if !auto_write_clipboard {
            return;
        }
        let mut resolved_item = item.clone();
        let resources = match self
            .host
            .app_paths()
            .and_then(|paths| Ok(paths.resources_dir()?))
        {
            Ok(resources) => resources,
            Err(error) => {
                log::warn!("resolve synchronized clipboard resources failed: {error:#}");
                return;
            }
        };
        if let Err(error) = self
            .host
            .resolve_shared_item_content(&resources, &mut resolved_item)
        {
            log::warn!("resolve synchronized clipboard item failed: {error:#}");
            return;
        }

        if let Err(error) = self
            .host
            .write_synced_item_to_clipboard(&resolved_item, file_entries)
        {
            log::warn!(
                "synchronized item {} was persisted but clipboard writeback failed: {error}",
                item.id
            );
        }
    }
}
