use super::super::*;
use super::*;

impl SyncManager {
    #[cfg(not(target_os = "android"))]
    pub(super) async fn file_upload_sources(
        &self,
        pool: &SqlitePool,
        item: &ClipboardItem,
        resources: &Path,
    ) -> Result<Vec<FileUploadSource>> {
        if item.remote_file_state.is_none() {
            let paths = item
                .content
                .lines()
                .filter(|value| !value.is_empty())
                .map(|value| self.host.resolve_shared_path(resources, value))
                .collect::<Result<Vec<_>>>()?;
            return Ok(paths
                .into_iter()
                .map(|path| FileUploadSource {
                    name: safe_file_name(&path),
                    is_directory: path.is_dir(),
                    location: FileUploadLocation::Path(path),
                })
                .collect());
        }

        let unavailable = ecopaste_core::i18n::commands::label(
            self.host.current_language(),
            ecopaste_core::i18n::commands::Key::RemoteFileNotDownloaded,
        );
        let session = repository::external_download_sessions(pool, std::slice::from_ref(&item.id))
            .await?
            .into_iter()
            .next()
            .context(unavailable)?;
        let mut sources = Vec::with_capacity(session.targets.len());
        for target in session.targets {
            if target.destination_kind != "path"
                || !external_download_target_available(&self.host, &target).await
            {
                bail!("{unavailable}");
            }
            let path = PathBuf::from(target.destination);
            sources.push(FileUploadSource {
                name: safe_file_name(&path),
                is_directory: target.is_directory,
                location: FileUploadLocation::Path(path),
            });
        }
        Ok(sources)
    }

    #[cfg(target_os = "android")]
    pub(super) async fn file_upload_sources(
        &self,
        pool: &SqlitePool,
        item: &ClipboardItem,
        resources: &Path,
    ) -> Result<Vec<FileUploadSource>> {
        if item.remote_file_state.is_none() {
            let paths = item
                .content
                .lines()
                .filter(|value| !value.is_empty())
                .map(|value| self.host.resolve_shared_path(resources, value))
                .collect::<Result<Vec<_>>>()?;
            return Ok(paths
                .into_iter()
                .map(|path| FileUploadSource {
                    name: safe_file_name(&path),
                    is_directory: path.is_dir(),
                    location: FileUploadLocation::Path(path),
                    expected_size: None,
                })
                .collect());
        }

        let unavailable = ecopaste_core::i18n::commands::label(
            self.host.current_language(),
            ecopaste_core::i18n::commands::Key::RemoteFileNotDownloaded,
        );
        let names = item
            .content
            .lines()
            .filter(|value| !value.is_empty())
            .map(sanitize_name)
            .collect::<Vec<_>>();
        let session = repository::external_download_sessions(pool, std::slice::from_ref(&item.id))
            .await?
            .into_iter()
            .next()
            .context(unavailable)?;
        if names.len() != session.targets.len() {
            bail!("{unavailable}");
        }
        let mut sources = Vec::with_capacity(session.targets.len());
        for (name, target) in names.into_iter().zip(session.targets) {
            if target.destination_kind != "uri"
                || target.is_directory
                || !external_download_target_available(&self.host, &target).await
            {
                bail!("{unavailable}");
            }
            sources.push(FileUploadSource {
                location: FileUploadLocation::AndroidUri(target.destination),
                name,
                is_directory: false,
                expected_size: Some(target.expected_size),
            });
        }
        Ok(sources)
    }

    async fn fingerprint_upload_source(
        &self,
        source: &FileUploadSource,
        preparation: Option<&PreparationProgress>,
        progress_base: u64,
    ) -> Result<(u64, String)> {
        let preparation = preparation.cloned();
        match &source.location {
            FileUploadLocation::Path(path) => {
                let path = path.clone();
                tokio::task::spawn_blocking(move || {
                    let size = path.metadata()?.len();
                    let content_hash = crypto::hash_file_with_progress(
                        &path,
                        || {
                            preparation
                                .as_ref()
                                .is_some_and(|progress| progress.handle.canceled())
                        },
                        |processed| {
                            if let Some(progress) = &preparation {
                                progress.report(progress_base.saturating_add(processed));
                            }
                        },
                    )?;
                    Ok::<_, anyhow::Error>((size, content_hash))
                })
                .await
                .context("file hashing task failed")?
            }
            #[cfg(target_os = "android")]
            FileUploadLocation::AndroidUri(uri) => {
                let host = self.host.clone();
                let uri = uri.clone();
                let expected_size = source.expected_size;
                tokio::task::spawn_blocking(move || {
                    let mut file = host.open_android_remote_download_source(&uri)?;
                    let (size, content_hash) = crypto::fingerprint_reader_with_progress(
                        &mut file,
                        || {
                            preparation
                                .as_ref()
                                .is_some_and(|progress| progress.handle.canceled())
                        },
                        |processed| {
                            if let Some(progress) = &preparation {
                                progress.report(progress_base.saturating_add(processed));
                            }
                        },
                    )?;
                    if expected_size.is_some_and(|expected| expected != size) {
                        bail!("Android upload source size changed");
                    }
                    Ok::<_, anyhow::Error>((size, content_hash))
                })
                .await
                .context("Android file hashing task failed")?
            }
        }
    }

    pub(super) async fn build_snapshot(
        &self,
        pool: &SqlitePool,
        item: &ClipboardItem,
        meta: &repository::StoredSyncItemMeta,
        device_id: &str,
        group: &GroupSecrets,
        preparation: Option<&PreparationProgress>,
    ) -> Result<(
        SyncedItemSnapshot,
        Vec<repository::SyncItemBlobRow>,
        Vec<StoredContentObject>,
        Option<Vec<SyncFileEntryFingerprint>>,
        TaskStagingCleanup,
    )> {
        let _sync_activity = SyncActivityGuard::acquire();
        let _resource_guard = if item.kind != ClipboardKind::Image {
            None
        } else {
            Some(self.host.lock_shared_files().await)
        };
        let key = group.content_key_bytes()?;
        let resources = self.host.app_paths()?.resources_dir()?;
        let blob_root = resources.join(SYNC_STAGING_DIR);
        let mut manifests = Vec::new();
        let mut stored_blobs = Vec::new();
        let mut content_objects = Vec::new();
        let mut staging = self.delivery.new_staging_cleanup();
        let mut envelope_size = item.size;
        let mut file_entries_fingerprint = None;
        match item.kind {
            ClipboardKind::Text => {}
            ClipboardKind::Image => {
                let source = self.host.image_origin_path(&item.content);
                let original_size = tokio::fs::metadata(&source)
                    .await
                    .with_context(|| {
                        format!(
                            "failed to stat local sync image source {}",
                            source.display()
                        )
                    })?
                    .len();
                let expected_encrypted_size = crypto::encrypted_blob_size(original_size)?;
                let reusable =
                    repository::reusable_content_object(pool, &group.group_id, &item.content_hash)
                        .await?
                        .filter(|object| {
                            object.original_size == original_size
                                && object.encrypted_size == expected_encrypted_size
                        })
                        .map(|object| (object.blob_id, object.stream_nonce));
                let source_for_task = source.clone();
                let root_for_task = blob_root.clone();
                let mut blob = tokio::task::spawn_blocking(move || -> Result<StoredBlob> {
                    if let Some((expected_blob_id, stream_nonce)) = reusable {
                        if let Ok(rebuilt) = crypto::encrypt_blob_with_stream_nonce(
                            &source_for_task,
                            &root_for_task,
                            &key,
                            &stream_nonce,
                        ) {
                            if rebuilt.blob_id == expected_blob_id
                                && rebuilt.size == expected_encrypted_size
                            {
                                return Ok(rebuilt);
                            }
                            if rebuilt.blob_id != expected_blob_id {
                                let _ = fs::remove_file(&rebuilt.encrypted_path);
                            }
                        }
                    }
                    crypto::encrypt_blob(&source_for_task, &root_for_task, &key)
                })
                .await
                .context("image encryption task failed")??;
                staging.track(&blob);
                blob.source_path = Some(source.to_string_lossy().into_owned());
                if let Some(stream_nonce) = blob.stream_nonce.clone() {
                    content_objects.push(StoredContentObject {
                        plaintext_hash: item.content_hash.clone(),
                        blob_id: blob.blob_id.clone(),
                        stream_nonce,
                        original_size,
                        encrypted_size: blob.size,
                    });
                }
                manifests.push(BlobManifest {
                    blob_id: blob.blob_id.clone(),
                    name: item.content.clone(),
                    original_size,
                    encrypted_size: blob.size,
                    role: BlobRole::Image,
                    file_index: None,
                    is_directory_archive: false,
                    stream_commitment: false,
                });
                stored_blobs.push(blob);
            }
            ClipboardKind::Files => {
                let paths = self.file_upload_sources(pool, item, &resources).await?;
                if paths.is_empty() {
                    bail!("没有可同步的文件");
                }
                let mut packed_total_size = 0_u64;
                let mut file_fingerprints = Vec::with_capacity(paths.len());
                for (index, source) in paths.into_iter().enumerate() {
                    let name = source.name.clone();
                    let is_directory = source.is_directory;
                    let progress_base = preparation
                        .map(PreparationProgress::processed)
                        .unwrap_or(packed_total_size);
                    let (mut blob, original_size, content_size, content_hash, content_object) =
                        if is_directory {
                            let source_for_task = source
                                .path()
                                .context("directory upload source is unavailable")?
                                .to_path_buf();
                            let root_for_task = blob_root.clone();
                            let key_for_task = key;
                            let preparation_for_task = preparation.cloned();
                            tokio::task::spawn_blocking(move || {
                                let temporary = tempfile::tempdir()?;
                                let archive_path = temporary.path().join("directory.zip");
                                let archived = crypto::archive_directory_with_progress(
                                    &source_for_task,
                                    &archive_path,
                                    || {
                                        preparation_for_task
                                            .as_ref()
                                            .is_some_and(|progress| progress.handle.canceled())
                                    },
                                    |processed| {
                                        if let Some(progress) = &preparation_for_task {
                                            progress
                                                .report(progress_base.saturating_add(processed));
                                        }
                                    },
                                )?;
                                let archive_size = archive_path.metadata()?.len();
                                let blob = crypto::encrypt_blob_with_cancel(
                                    &archive_path,
                                    &root_for_task,
                                    &key_for_task,
                                    || {
                                        preparation_for_task
                                            .as_ref()
                                            .is_some_and(|progress| progress.handle.canceled())
                                    },
                                )?;
                                Ok::<_, anyhow::Error>((
                                    blob,
                                    archive_size,
                                    archived.content_size,
                                    archived.fingerprint,
                                    None,
                                ))
                            })
                            .await
                            .context("directory encryption task failed")??
                        } else {
                            let (size, content_hash) = self
                                .fingerprint_upload_source(&source, preparation, progress_base)
                                .await?;
                            let encrypted_size = crypto::encrypted_blob_size(size)?;
                            let reusable = repository::reusable_content_object(
                                pool,
                                &group.group_id,
                                &content_hash,
                            )
                            .await?
                            .filter(|object| {
                                object.original_size == size
                                    && object.encrypted_size == encrypted_size
                                    && crypto::stream_blob_id(
                                        &key,
                                        &object.stream_nonce,
                                        &content_hash,
                                    )
                                    .is_ok_and(|blob_id| blob_id == object.blob_id)
                            });
                            let object = match reusable {
                                Some(object) => object,
                                None => {
                                    let stream_nonce =
                                        crypto::derive_stream_nonce(&key, &content_hash)?;
                                    StoredContentObject {
                                        blob_id: crypto::stream_blob_id(
                                            &key,
                                            &stream_nonce,
                                            &content_hash,
                                        )?,
                                        plaintext_hash: content_hash.clone(),
                                        stream_nonce,
                                        original_size: size,
                                        encrypted_size,
                                    }
                                }
                            };
                            (
                                StoredBlob {
                                    blob_id: object.blob_id.clone(),
                                    encrypted_path: String::new(),
                                    size: object.encrypted_size,
                                    source_path: Some(source.locator()),
                                    source_is_directory: false,
                                    stream_nonce: Some(object.stream_nonce.clone()),
                                },
                                size,
                                size,
                                content_hash,
                                Some(object),
                            )
                        };
                    staging.track(&blob);
                    if preparation.is_some_and(|progress| progress.handle.canceled()) {
                        bail!("transfer canceled");
                    }
                    blob.source_path = Some(source.locator());
                    blob.source_is_directory = is_directory;
                    packed_total_size = packed_total_size
                        .checked_add(content_size)
                        .context("clipboard file size overflow")?;
                    if is_directory {
                        if let Some(preparation) = preparation {
                            preparation.report(packed_total_size);
                        }
                    }
                    file_fingerprints.push(SyncFileEntryFingerprint {
                        name: name.clone(),
                        is_directory,
                        content_hash,
                    });
                    if let Some(content_object) = content_object {
                        content_objects.push(content_object);
                    }
                    manifests.push(BlobManifest {
                        blob_id: blob.blob_id.clone(),
                        name,
                        original_size,
                        encrypted_size: blob.size,
                        role: BlobRole::File,
                        file_index: Some(index as u32),
                        is_directory_archive: is_directory,
                        stream_commitment: !is_directory,
                    });
                    stored_blobs.push(blob);
                }
                envelope_size = Some(
                    i64::try_from(packed_total_size)
                        .context("clipboard file size exceeds supported range")?,
                );
                file_entries_fingerprint =
                    (!file_fingerprints.is_empty()).then_some(file_fingerprints);
            }
        }
        let source_blob_start = stored_blobs.len();
        let source_app = self
            .build_source_app_ref(item, group, &blob_root, &mut stored_blobs)
            .await?;
        for blob in &stored_blobs[source_blob_start..] {
            staging.track(blob);
        }
        let content_identity = match item.kind {
            ClipboardKind::Files => file_entries_fingerprint
                .as_deref()
                .and_then(|entries| self.host.file_entries_content_identity(entries))
                .context("missing synchronized file content identity")?,
            ClipboardKind::Text | ClipboardKind::Image => item.content_hash.clone(),
        };

        let mut blob_rows = Vec::with_capacity(stored_blobs.len());
        for (index, blob) in stored_blobs.into_iter().enumerate() {
            let is_source_icon = index >= source_blob_start;
            let (role, original_size, stream_commitment) = if is_source_icon {
                let icon_orig = source_app
                    .as_ref()
                    .and_then(|s| s.icon.as_ref())
                    .map(|i| i.original_size)
                    .unwrap_or(blob.size);
                ("source_icon".to_owned(), icon_orig, false)
            } else {
                let manifest = &manifests[index];
                let role = match manifest.role {
                    BlobRole::Image => "image",
                    BlobRole::File => "file",
                };
                (
                    role.to_owned(),
                    manifest.original_size,
                    manifest.stream_commitment,
                )
            };
            blob_rows.push(repository::SyncItemBlobRow {
                blob_id: blob.blob_id,
                role,
                optional: is_source_icon,
                size: blob.size,
                original_size,
                encrypted_path: blob.encrypted_path,
                source_path: blob.source_path,
                source_is_directory: blob.source_is_directory,
                stream_nonce: blob.stream_nonce,
                stream_commitment,
                cloud_available: false,
                local_available: true,
            });
        }

        let mut snapshot = repository::snapshot_from_meta(meta, device_id);
        snapshot.is_present = true;
        snapshot.is_favorite = item.is_favorite;
        snapshot.is_pinned = item.is_pinned;
        snapshot.note = item.note.clone();
        snapshot.item = Some(SyncedClipboardItem {
            kind: kind_string(item.kind).into(),
            sub_kind: item.sub_kind.map(sub_kind_string).map(str::to_owned),
            content: item.content.clone(),
            search_text: item.search_text.clone(),
            summary: item.summary.clone(),
            file_types: item.file_types.clone(),
            size: envelope_size,
            width: item.width,
            height: item.height,
            is_sensitive: item.is_sensitive,
            source_platform: platform_string(item.platform).into(),
            created_at_ms: item.created_at.timestamp_millis(),
            sync_key: item.sync_key.clone(),
            updated_at_ms: Some(item.updated_at.timestamp_millis()),
            source_revision: Some(item.source_revision.clone()),
            source_device_id: item.source_device_id.clone(),
            source_device_name: item.source_device_name.clone(),
            source_updated_at_ms: item.source_updated_at.map(|value| value.timestamp_millis()),
        });
        snapshot.blobs = manifests;
        snapshot.source_app = source_app;
        snapshot.content_identity = Some(content_identity);

        Ok((
            snapshot,
            blob_rows,
            content_objects,
            file_entries_fingerprint,
            staging,
        ))
    }
}
