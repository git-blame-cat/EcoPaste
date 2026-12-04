use sqlx::Row;

use super::super::*;

impl SyncManager {
    pub(super) async fn apply_tombstone_snapshot(
        &self,
        pool: &SqlitePool,
        sync_key: &str,
    ) -> Result<()> {
        let resources = self.host.app_paths()?.resources_dir()?;
        let _resource_guard = self.host.lock_shared_files().await;
        let rows = sqlx::query("SELECT kind, content FROM clipboard_items WHERE sync_key = ?")
            .bind(sync_key)
            .fetch_all(pool)
            .await
            .context("query deleted synchronized clipboard items")?;
        if rows.is_empty() {
            return Ok(());
        }
        let mut deleted_images = Vec::new();
        for row in rows {
            let kind: ClipboardKind = row.try_get("kind")?;
            let content: String = row.try_get("content")?;
            if kind == ClipboardKind::Image && !content.is_empty() {
                deleted_images.push(content);
            }
        }
        sqlx::query("DELETE FROM clipboard_items WHERE sync_key = ?")
            .bind(sync_key)
            .execute(pool)
            .await
            .context("delete synchronized clipboard item")?;

        self.host.emit_clipboard_updated(
            serde_json::json!({ "deletedHash": sync_key, "reconciled": true }),
        );
        if !deleted_images.is_empty() {
            if let Err(error) = self
                .host
                .reclaim_deleted_images(pool, &deleted_images)
                .await
            {
                log::warn!("reclaim deleted synchronized images failed: {error:#}");
            }
        }
        if let Err(error) = self
            .host
            .cleanup_shared_resources_locked(pool, resources)
            .await
        {
            log::warn!("reclaim deleted synchronized files failed: {error:#}");
        }
        Ok(())
    }

    pub(super) async fn ensure_blob(
        &self,
        connection: &Connection,
        group: &GroupSecrets,
        manifest: &BlobManifest,
        item_sync_key: Option<&str>,
        progress: Option<BlobDownloadProgress<'_>>,
    ) -> Result<PathBuf> {
        let root = self
            .host
            .app_paths()?
            .resources_dir()?
            .join(SYNC_STAGING_DIR);
        self.ensure_blob_at(connection, group, manifest, &root, item_sync_key, progress)
            .await
    }

    /// Downloads one encrypted blob into the caller-owned cache root.
    pub(in crate::manager) async fn ensure_blob_at(
        &self,
        connection: &Connection,
        group: &GroupSecrets,
        manifest: &BlobManifest,
        root: &Path,
        item_sync_key: Option<&str>,
        progress: Option<BlobDownloadProgress<'_>>,
    ) -> Result<PathBuf> {
        validate_blob_manifest(manifest)?;
        let path = crypto::blob_path(root, &manifest.blob_id)?;
        let download_lock = {
            let mut locks = self.blob_download_locks.lock().await;
            locks.retain(|_, lock| lock.strong_count() > 0);
            match locks.get(&path).and_then(Weak::upgrade) {
                Some(lock) => lock,
                None => {
                    let lock = Arc::new(Mutex::new(()));
                    locks.insert(path.clone(), Arc::downgrade(&lock));
                    lock
                }
            }
        };
        let _download_guard = download_lock.lock().await;
        if progress.is_some_and(|progress| progress.canceled()) {
            bail!("transfer canceled");
        }
        if path.is_file() && path.metadata()?.len() == manifest.encrypted_size {
            if let Some(progress) = progress {
                progress.transferred(manifest.encrypted_size);
            }
            return Ok(path);
        }
        download_blob(connection, group, manifest, &path, item_sync_key, progress).await?;
        Ok(path)
    }

    /// Downloads and decrypts a cloud-only image into an ephemeral cache outside durable history.
    pub(in crate::manager) async fn cloud_record_image_path(
        &self,
        connection: &Connection,
        group: &GroupSecrets,
        snapshot: &SyncedItemSnapshot,
    ) -> Result<Option<String>> {
        let Some(manifest) = snapshot
            .blobs
            .iter()
            .find(|blob| blob.role == BlobRole::Image)
        else {
            return Ok(None);
        };
        let group_cache = self
            .host
            .app_paths()?
            .cache_dir()?
            .join(CLOUD_RECORD_CACHE_DIR)
            .join(blake3::hash(group.group_id.as_bytes()).to_hex().as_str());
        let encrypted = self
            .ensure_blob_at(
                connection,
                group,
                manifest,
                &group_cache.join("blobs"),
                Some(&snapshot.sync_key),
                None,
            )
            .await?;
        let destination = group_cache
            .join("images")
            .join(format!("{}.png", manifest.blob_id));
        if !destination.is_file() || destination.metadata()?.len() != manifest.original_size {
            fs::create_dir_all(
                destination
                    .parent()
                    .context("cloud record image cache has no parent")?,
            )?;
            let destination_for_task = destination.clone();
            let original_size = manifest.original_size;
            let key = group.content_key_bytes()?;
            tokio::task::spawn_blocking(move || {
                crypto::decrypt_blob(&encrypted, &destination_for_task, original_size, &key)
            })
            .await
            .context("cloud image decryption task failed")??;
        }

        Ok(Some(destination.to_string_lossy().into_owned()))
    }
}
