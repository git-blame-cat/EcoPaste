use super::super::*;
use super::*;
#[cfg(target_os = "android")]
use crate::SyncRemoteDownloadTarget;

pub(in crate::manager) async fn download_blob(
    connection: &Connection,
    group: &GroupSecrets,
    manifest: &BlobManifest,
    destination: &Path,
    item_sync_key: Option<&str>,
    progress: Option<BlobDownloadProgress<'_>>,
) -> Result<()> {
    let limits = attachment_limits(connection);
    let _slot = limits
        .acquire(manifest.role == BlobRole::File, false)
        .await?;
    let _sync_activity = SyncActivityGuard::acquire();
    if progress.is_some_and(BlobDownloadProgress::canceled) {
        bail!("transfer canceled");
    }
    let (mut send, mut recv) = tokio::time::timeout(FIRST_FRAME_TIMEOUT, connection.open_bi())
        .await
        .context("open blob download stream timeout")??;
    let transfer_id = rand::random();
    write_frame(
        &mut send,
        &Request::GetBlob {
            group_id: group.group_id.clone(),
            access_token: group.access_token_bytes()?,
            blob_id: manifest.blob_id.clone(),
            transfer_id,
            file_content: manifest.role == BlobRole::File,
            item_sync_key: item_sync_key.map(str::to_owned),
        },
    )
    .await?;
    send.finish()?;
    let response = tokio::time::timeout(FIRST_FRAME_TIMEOUT, read_frame(&mut recv))
        .await
        .context("wait for blob download response timeout")??;
    let size = match response {
        Response::BlobReady { size } => size,
        Response::Error { code, message } if is_remote_blob_unavailable_error(code, &message) => {
            return Err(RemoteBlobUnavailable.into());
        }
        Response::Error { code, message } => return Err(RemoteSyncError { code, message }.into()),
        _ => bail!("blob is unavailable"),
    };
    if size != manifest.encrypted_size {
        bail!("encrypted blob size mismatch");
    }
    let (mut reader, mut writer) = tokio::io::duplex(64 * 1024);
    let receive = multipart::receive(
        &mut writer,
        PartPeer::client(connection.clone(), transfer_id),
        size,
        |bytes| {
            if let Some(progress) = progress {
                progress.transferred(bytes.min(size.saturating_sub(1)));
            }
        },
    );
    let save = receive_blob(
        &mut reader,
        None,
        destination,
        &manifest.blob_id,
        size,
        !manifest.stream_commitment,
        || progress.is_some_and(BlobDownloadProgress::canceled),
    );
    cancelable_transfer(
        async {
            tokio::try_join!(receive, save)?;
            confirm_download(&mut recv).await?;
            if let Some(progress) = progress {
                progress.transferred(size);
            }
            Ok(())
        },
        || progress.is_some_and(BlobDownloadProgress::canceled),
    )
    .await
}

/// Streams one authenticated remote blob directly into the user-selected destination.
#[cfg(not(target_os = "android"))]
pub(in crate::manager) async fn download_blob_to_external_path(
    manifest: &BlobManifest,
    destination: &Path,
    context: RemoteBlobTransferContext<'_>,
) -> Result<(ExternalDownloadCommit, crypto::DecryptedBlobStream)> {
    let parent = destination
        .parent()
        .context("remote file destination has no parent")?;
    tokio::fs::create_dir_all(parent).await?;
    let suffix = Uuid::new_v4().simple().to_string();
    let archive_or_file = parent.join(format!(
        ".{}.part-{suffix}",
        destination
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("ecopaste-download")
    ));
    let mut temporary_cleanup = TemporaryBlobCleanup {
        path: archive_or_file.clone(),
        armed: true,
    };
    let mut output = tokio::fs::File::create(&archive_or_file).await?;
    let decrypted = stream_remote_blob_to_writer(manifest, &mut output, context)
        .await
        .map_err(RemoteBlobTransportFailure::from_error)?;
    drop(output);
    if context.handle.canceled() {
        bail!("transfer canceled");
    }

    if manifest.is_directory_archive {
        let extraction = parent.join(format!(
            ".{}.part-dir-{suffix}",
            destination
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("ecopaste-directory")
        ));
        let mut extraction_cleanup = TemporaryDirectoryCleanup {
            path: extraction.clone(),
            armed: true,
        };
        let extraction_for_task = extraction.clone();
        let archive_for_task = archive_or_file.clone();
        let extraction_handle = context.handle.clone();
        tokio::task::spawn_blocking(move || {
            crypto::extract_directory_archive_with_cancel(
                &archive_for_task,
                &extraction_for_task,
                || extraction_handle.canceled(),
            )
        })
        .await
        .context("directory extraction task failed")??;
        if context.handle.canceled() {
            bail!("transfer canceled");
        }
        let commit = commit_external_download(&extraction, destination).await?;
        extraction_cleanup.armed = false;
        match tokio::fs::remove_file(&archive_or_file).await {
            Ok(()) => temporary_cleanup.armed = false,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                temporary_cleanup.armed = false;
            }
            Err(error) => {
                log::warn!("remove downloaded directory archive failed: {error}");
            }
        }
        Ok((commit, decrypted))
    } else {
        let commit = commit_external_download(&archive_or_file, destination).await?;
        temporary_cleanup.armed = false;
        Ok((commit, decrypted))
    }
}

/// Replaces an existing external destination without exposing a delete-before-rename window.
#[cfg(not(target_os = "android"))]
pub(in crate::manager) async fn commit_external_download(
    temporary: &Path,
    destination: &Path,
) -> Result<ExternalDownloadCommit> {
    if !tokio::fs::try_exists(destination).await? {
        tokio::fs::rename(temporary, destination).await?;
        return Ok(ExternalDownloadCommit {
            backup: None,
            destination: destination.to_path_buf(),
        });
    }

    let parent = destination
        .parent()
        .context("remote file destination has no parent")?;
    let backup = parent.join(format!(
        ".{}.backup-{}",
        destination
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("ecopaste-download"),
        Uuid::new_v4().simple()
    ));
    tokio::fs::rename(destination, &backup).await?;
    match tokio::fs::rename(temporary, destination).await {
        Ok(()) => Ok(ExternalDownloadCommit {
            backup: Some(backup),
            destination: destination.to_path_buf(),
        }),
        Err(commit_error) => match tokio::fs::rename(&backup, destination).await {
            Ok(()) => Err(commit_error.into()),
            Err(restore_error) => bail!(
                "下载文件替换失败，原文件保留在 {}：写入错误：{}；恢复错误：{}",
                backup.display(),
                commit_error,
                restore_error
            ),
        },
    }
}

#[cfg(not(target_os = "android"))]
pub(in crate::manager) struct ExternalDownloadCommit {
    backup: Option<PathBuf>,
    destination: PathBuf,
}

#[cfg(not(target_os = "android"))]
impl ExternalDownloadCommit {
    pub(in crate::manager) fn destination(&self) -> &Path {
        &self.destination
    }

    pub(in crate::manager) async fn finalize(self) {
        let Some(backup) = self.backup else {
            return;
        };
        if let Err(error) = remove_external_path(&backup).await {
            log::warn!(
                "remove replaced remote download backup {} failed: {error}",
                backup.display()
            );
        }
    }

    pub(in crate::manager) async fn rollback(self) {
        match remove_external_path(&self.destination).await {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                log::warn!(
                    "rollback remote download {} failed: {error}",
                    self.destination.display()
                );
                return;
            }
        }
        let Some(backup) = self.backup else {
            return;
        };
        if let Err(error) = tokio::fs::rename(&backup, &self.destination).await {
            log::warn!(
                "restore replaced remote download {} from {} failed: {error}",
                self.destination.display(),
                backup.display()
            );
        }
    }
}

#[cfg(not(target_os = "android"))]
pub(in crate::manager) async fn remove_external_path(path: &Path) -> std::io::Result<()> {
    if tokio::fs::metadata(path).await?.is_dir() {
        tokio::fs::remove_dir_all(path).await
    } else {
        tokio::fs::remove_file(path).await
    }
}

#[cfg(not(target_os = "android"))]
pub(in crate::manager) async fn finalize_external_downloads(commits: Vec<ExternalDownloadCommit>) {
    for commit in commits {
        commit.finalize().await;
    }
}

#[cfg(not(target_os = "android"))]
pub(in crate::manager) async fn rollback_external_downloads(commits: Vec<ExternalDownloadCommit>) {
    for commit in commits.into_iter().rev() {
        commit.rollback().await;
    }
}

/// Authenticates a remote encrypted blob while streaming plaintext to an arbitrary destination.
pub(in crate::manager) async fn stream_remote_blob_to_writer<W>(
    manifest: &BlobManifest,
    output: &mut W,
    context: RemoteBlobTransferContext<'_>,
) -> Result<crypto::DecryptedBlobStream>
where
    W: AsyncWrite + Unpin,
{
    let limits = attachment_limits(context.connection);
    let _slot = limits
        .acquire(manifest.role == BlobRole::File, false)
        .await?;
    validate_blob_manifest(manifest)?;
    let (mut send, mut recv) =
        tokio::time::timeout(FIRST_FRAME_TIMEOUT, context.connection.open_bi())
            .await
            .context("open remote file download stream timeout")??;
    let transfer_id = rand::random();
    write_frame(
        &mut send,
        &Request::GetBlob {
            group_id: context.group.group_id.clone(),
            access_token: context.group.access_token_bytes()?,
            blob_id: manifest.blob_id.clone(),
            transfer_id,
            file_content: manifest.role == BlobRole::File,
            item_sync_key: context.item_sync_key.map(str::to_owned),
        },
    )
    .await?;
    send.finish()?;
    let response = tokio::time::timeout(FIRST_FRAME_TIMEOUT, read_frame(&mut recv))
        .await
        .context("wait for remote file download response timeout")??;
    let size = match response {
        Response::BlobReady { size } => size,
        Response::Error { code, message } if is_remote_blob_unavailable_error(code, &message) => {
            return Err(RemoteBlobUnavailable.into());
        }
        Response::Error { message, .. } => bail!(message),
        _ => bail!("blob is unavailable"),
    };
    if size != manifest.encrypted_size {
        bail!("encrypted blob size mismatch");
    }

    let (mut reader, mut writer) = tokio::io::duplex(2 * 1024 * 1024);
    let receive = multipart::receive(
        &mut writer,
        PartPeer::client(context.connection.clone(), transfer_id),
        size,
        |bytes| {
            let total = context
                .completed_bytes
                .saturating_add(bytes.min(size.saturating_sub(1)));
            context.transferred.store(total, Ordering::Release);
            context.handle.transferred(total);
        },
    );
    let decrypt = crypto::decrypt_blob_stream(
        &mut reader,
        output,
        crypto::BlobStreamSpec {
            original_size: manifest.original_size,
            encrypted_size: manifest.encrypted_size,
            expected_hash: &manifest.blob_id,
            stream_commitment: manifest.stream_commitment,
            key: context.key,
            write_timeout: BLOB_IDLE_TIMEOUT,
        },
        |_| {},
        || context.handle.canceled(),
    );
    cancelable_transfer(
        async {
            let ((), decrypted) = tokio::try_join!(receive, decrypt)?;
            confirm_download(&mut recv).await?;
            let total = context.completed_bytes.saturating_add(size);
            context.transferred.store(total, Ordering::Release);
            context.handle.transferred(total);
            Ok(decrypted)
        },
        || context.handle.canceled(),
    )
    .await
}

#[cfg(target_os = "android")]
pub(in crate::manager) async fn download_blob_to_android_destination(
    host: &Arc<dyn SyncHost>,
    manifest: &BlobManifest,
    destination: &SyncRemoteDownloadTarget,
    context: RemoteBlobTransferContext<'_>,
) -> Result<(String, crypto::DecryptedBlobStream)> {
    use std::os::fd::FromRawFd;

    let sink = host.open_android_remote_download_sink(
        destination,
        &sanitize_name(&manifest.name),
        "application/octet-stream",
        manifest.is_directory_archive,
    )?;
    let standard_file = unsafe { std::fs::File::from_raw_fd(sink.fd) };
    let mut output = tokio::fs::File::from_std(standard_file);
    let result = stream_remote_blob_to_writer(manifest, &mut output, context)
        .await
        .map_err(RemoteBlobTransportFailure::from_error);
    drop(output);

    let success = result.is_ok() && !context.handle.canceled();
    let token = sink.token;
    if !success {
        let host_for_cancel = host.clone();
        let cancel_token = token.clone();
        if let Err(error) = tokio::task::spawn_blocking(move || {
            host_for_cancel.cancel_android_remote_download_sink(&cancel_token)
        })
        .await
        .context("Android remote file cancellation task failed")
        .and_then(|value| value)
        {
            log::warn!("signal Android remote file cancellation failed: {error:#}");
        }
    }
    let host_for_finish = host.clone();
    let finish_token = token.clone();
    let finish = tokio::task::spawn_blocking(move || {
        host_for_finish.finish_android_remote_download_sink(&finish_token, success)
    });
    tokio::pin!(finish);
    let mut cancellation_sent = !success;
    let finish = loop {
        tokio::select! {
            joined = &mut finish => {
                break joined.context("Android remote file finalization task failed")?;
            }
            _ = tokio::time::sleep(Duration::from_millis(100)), if !cancellation_sent => {
                if context.handle.canceled() {
                    let host_for_cancel = host.clone();
                    let cancel_token = token.clone();
                    if let Err(error) = tokio::task::spawn_blocking(move || {
                        host_for_cancel.cancel_android_remote_download_sink(&cancel_token)
                    })
                    .await
                    .context("Android remote file cancellation task failed")
                    .and_then(|value| value)
                    {
                        log::warn!("signal Android remote file cancellation failed: {error:#}");
                    }
                    cancellation_sent = true;
                }
            }
        }
    };
    let decrypted = result?;
    let committed_uri = finish?;
    if context.handle.canceled() {
        if !committed_uri.is_empty() {
            let host_for_rollback = host.clone();
            let rollback_uri = committed_uri.clone();
            tokio::task::spawn_blocking(move || {
                host_for_rollback.discard_android_remote_download_document(&rollback_uri)
            })
            .await
            .context("Android canceled download rollback task failed")??;
        }
        bail!("transfer canceled");
    }
    Ok((committed_uri, decrypted))
}

#[cfg(not(target_os = "android"))]
pub(in crate::manager) fn non_conflicting_external_path(root: &Path, name: &str) -> PathBuf {
    let candidate = root.join(name);
    if !candidate.exists() {
        return candidate;
    }
    let path = Path::new(name);
    let stem = path
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("file");
    let extension = path.extension().and_then(|value| value.to_str());
    for index in 1..=999_u16 {
        let file_name = match extension {
            Some(extension) => format!("{stem} ({index}).{extension}"),
            None => format!("{stem} ({index})"),
        };
        let candidate = root.join(file_name);
        if !candidate.exists() {
            return candidate;
        }
    }
    root.join(format!("{stem}-{}", Uuid::new_v4().simple()))
}

pub(in crate::manager) async fn receive_blob<R: AsyncRead + Unpin>(
    recv: &mut R,
    commit: Option<&mut RecvStream>,
    destination: &Path,
    expected_hash: &str,
    size: u64,
    verify_ciphertext_hash: bool,
    canceled: impl Fn() -> bool,
) -> Result<()> {
    let _sync_activity = SyncActivityGuard::acquire();
    let parent = destination.parent().context("blob path has no parent")?;
    tokio::fs::create_dir_all(parent).await?;
    let temporary = destination.with_extension(format!("part-{}", uuid::Uuid::new_v4()));
    let mut cleanup = TemporaryBlobCleanup {
        path: temporary.clone(),
        armed: true,
    };
    let result = async {
        let mut file = tokio::fs::File::create(&temporary).await?;
        let mut remaining = size;
        let mut hasher = blake3::Hasher::new();
        let mut buffer = vec![0_u8; 64 * 1024];
        while remaining > 0 {
            if canceled() {
                bail!("transfer canceled");
            }
            let requested =
                usize::try_from(remaining.min(buffer.len() as u64)).unwrap_or(buffer.len());
            // Multipart owns the network deadline; this pipe waits for an entire ordered part.
            let read = recv.read(&mut buffer[..requested]).await?;
            if read == 0 {
                bail!("blob ended early");
            }
            file.write_all(&buffer[..read]).await?;
            hasher.update(&buffer[..read]);
            remaining -= read as u64;
        }
        if canceled() {
            bail!("transfer canceled");
        }
        file.flush().await?;
        drop(file);
        if verify_ciphertext_hash && hasher.finalize().to_hex().as_str() != expected_hash {
            bail!("blob hash mismatch");
        }
        if let Some(control) = commit {
            let commit: Request = tokio::time::timeout(BLOB_IDLE_TIMEOUT, read_frame(control))
                .await
                .context("streaming blob commit timeout")??;
            if commit
                != (Request::CommitStreamBlob {
                    blob_id: expected_hash.to_owned(),
                })
            {
                bail!("invalid streaming blob commit");
            }
        }
        tokio::fs::rename(&temporary, destination).await?;
        cleanup.armed = false;
        Ok(())
    }
    .await;
    result
}

/// Keeps the parent stream alive until the sender has validated its source and finished all parts.
async fn confirm_download(recv: &mut RecvStream) -> Result<()> {
    match tokio::time::timeout(BLOB_IDLE_TIMEOUT, read_frame(recv))
        .await
        .context("download confirmation timeout")??
    {
        Response::BlobStored => Ok(()),
        Response::Error { code, message } => Err(RemoteSyncError { code, message }.into()),
        _ => bail!("invalid download confirmation"),
    }
}
