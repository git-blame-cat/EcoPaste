use super::super::*;
use super::*;

/// Encrypts either a native path or an Android SAF document directly into the active stream.
pub(in crate::manager) async fn encrypt_upload_source<W>(
    host: &Arc<dyn SyncHost>,
    source: &str,
    writer: &mut W,
    spec: crate::upload::FileEncryptionSpec<'_>,
    progress: &mut crate::upload::UploadProgress,
) -> Result<String>
where
    W: AsyncWrite + Unpin,
{
    #[cfg(target_os = "android")]
    if source.starts_with("content://") {
        let original_size = crate::crypto::original_blob_size(spec.expected_encrypted_size)?;
        let host = host.clone();
        let uri = source.to_owned();
        progress.phase = crate::upload::UploadPhase::ReadFile;
        let file = crate::upload::timed(
            spec.idle_timeout,
            crate::upload::UploadPhase::ReadFile,
            spec.language,
            async move {
                tokio::task::spawn_blocking(move || host.open_android_remote_download_source(&uri))
                    .await
                    .context("Android upload source task failed")?
            },
        )
        .await?;
        return crate::upload::encrypt_std_file(file, original_size, writer, spec, progress).await;
    }

    let _ = host;
    crate::upload::encrypt_file(Path::new(source), writer, spec, progress).await
}

/// Uploads one attachment without closing the connection used by other queues on a task timeout.
pub(in crate::manager) async fn upload_blob(
    host: &Arc<dyn SyncHost>,
    connection: &Connection,
    group: &GroupSecrets,
    blob: &StoredBlob,
    options: BlobUploadOptions,
) -> Result<()> {
    upload_blob_with_probe(host, connection, group, blob, options)
        .await
        .0
}

/// Uploads one attachment and reports whether a Cloud stall also failed the `CloudHealth` probe.
pub(in crate::manager) async fn upload_blob_with_probe(
    host: &Arc<dyn SyncHost>,
    connection: &Connection,
    group: &GroupSecrets,
    blob: &StoredBlob,
    options: BlobUploadOptions,
) -> (Result<()>, bool) {
    upload_blob_attempt(host, connection, group, blob, options, true).await
}

/// Runs one attachment upload attempt; callers that may immediately retry on a fresh connection
/// pass `finalize_failure = false` so the UI task does not flash `Failed` before the retry.
pub(in crate::manager) async fn upload_blob_attempt(
    host: &Arc<dyn SyncHost>,
    connection: &Connection,
    group: &GroupSecrets,
    blob: &StoredBlob,
    options: BlobUploadOptions,
    finalize_failure: bool,
) -> (Result<()>, bool) {
    let _slot = match options.kind {
        BlobUploadKind::Content => {
            let limits = attachment_limits(connection);
            match limits.acquire(options.file_content, true).await {
                Ok(permit) => permit,
                Err(error) => return (Err(error), false),
            }
        }
        BlobUploadKind::SourceIcon => match source_icon_limits(connection).acquire_owned().await {
            Ok(permit) => permit,
            Err(error) => return (Err(error.into()), false),
        },
    };
    let _sync_activity = SyncActivityGuard::acquire();
    let started_at = Instant::now();
    if let Some(transfer) = &options.transfer {
        transfer.connecting();
    }
    let mut progress = crate::upload::UploadProgress::new(
        connection.stable_id(),
        blob_log_ref(&blob.blob_id),
        options.transfer.clone(),
    );
    let (address, transport) = connection_path(connection);
    log::info!(
        "sync blob upload started: connectionId={} blobRef={} kind={} blobBytes={} cloud={} address={} transport={} atMs={}",
        connection.stable_id(),
        blob_log_ref(&blob.blob_id),
        options.kind.label(),
        blob.size,
        options.is_cloud,
        address.as_deref().unwrap_or("unknown"),
        transport.unwrap_or("unknown"),
        Utc::now().timestamp_millis(),
    );
    let result = upload_blob_inner(host, connection, group, blob, &options, &mut progress).await;
    let mut unhealthy_connection = false;
    if let Err(error) = &result {
        let probe = if options.is_cloud && is_cloud_data_timeout(error) {
            let status = check_stalled_cloud_upload(connection).await;
            unhealthy_connection = status != "healthy";
            status
        } else {
            "not-needed"
        };
        log::warn!(
            "sync blob upload failed: connectionId={} blobRef={} phase={:?} writtenBytes={} firstWriteMs={:?} totalMs={} probe={} closeReason={:?} stats={:?} error={error:#}",
            connection.stable_id(),
            blob_log_ref(&blob.blob_id),
            progress.phase,
            progress.written_bytes,
            progress.first_write_ms,
            started_at.elapsed().as_millis(),
            probe,
            connection.close_reason(),
            connection.stats(),
        );
    }
    if let Some(transfer) = &options.transfer {
        let reported = transfer.reported_bytes();
        match &result {
            Ok(BlobUploadOutcome::AlreadyAvailable) => transfer.already_available(blob.size),
            Ok(BlobUploadOutcome::Uploaded) => transfer.completed(blob.size),
            Err(_) if transfer.canceled() => transfer.mark_canceled(reported),
            Err(error) if finalize_failure => transfer.failed(reported, error.to_string()),
            Err(_) => {}
        }
    }
    (result.map(|_| ()), unhealthy_connection)
}

/// Diagnoses a stalled upload; the watch supervisor owns connection recovery.
pub(in crate::manager) async fn check_stalled_cloud_upload(
    connection: &Connection,
) -> &'static str {
    if connection.close_reason().is_some() {
        return "already-closed";
    }
    let health = tokio::time::timeout(
        CLOUD_UPLOAD_PROBE_TIMEOUT,
        call(connection, Request::CloudHealth),
    )
    .await;
    if matches!(health, Ok(Ok(Response::CloudHealth { .. }))) {
        return "healthy";
    }
    log::warn!(
        "cloud attachment stalled and health probe failed; retaining shared connection: connectionId={}",
        connection.stable_id()
    );
    "failed-retained"
}

pub(in crate::manager) async fn upload_blob_inner(
    host: &Arc<dyn SyncHost>,
    connection: &Connection,
    group: &GroupSecrets,
    blob: &StoredBlob,
    options: &BlobUploadOptions,
    progress: &mut crate::upload::UploadProgress,
) -> Result<BlobUploadOutcome> {
    use crate::upload::{self, UploadPhase};
    let total_started_at = Instant::now();
    let open_started_at = Instant::now();
    let control_timeout = if options.is_cloud {
        CLOUD_CONTROL_REQUEST_TIMEOUT
    } else {
        FIRST_FRAME_TIMEOUT
    };
    progress.phase = UploadPhase::OpenStream;
    let (mut send, mut recv) = upload::timed(
        control_timeout,
        progress.phase,
        options.language,
        connection.open_bi(),
    )
    .await?;
    let open_elapsed = open_started_at.elapsed();
    let result = async {
        let write_started_at = Instant::now();
        let source_mode = blob.outgoing_source().ok_or(RemoteBlobUnavailable)?;
        let streaming = matches!(source_mode, OutgoingBlobSource::DirectStream { .. });
        let transfer_id = rand::random();
        let request = match (options.kind, streaming) {
            (BlobUploadKind::Content, true) => Request::PutManagedStreamBlob {
                group_id: group.group_id.clone(),
                access_token: group.access_token_bytes()?,
                blob_id: blob.blob_id.clone(),
                size: blob.size,
                transfer_id,
                file_content: options.file_content,
            },
            (BlobUploadKind::SourceIcon, false) => Request::PutManagedSourceIcon {
                group_id: group.group_id.clone(),
                access_token: group.access_token_bytes()?,
                blob_id: blob.blob_id.clone(),
                size: blob.size,
                transfer_id,
                file_content: options.file_content,
            },
            (BlobUploadKind::Content, false) => Request::PutManagedBlob {
                group_id: group.group_id.clone(),
                access_token: group.access_token_bytes()?,
                blob_id: blob.blob_id.clone(),
                size: blob.size,
                transfer_id,
                file_content: options.file_content,
            },
            (BlobUploadKind::SourceIcon, true) => {
                bail!("source icons cannot use streaming upload")
            }
        };
        progress.phase = UploadPhase::SendRequest;
        upload::timed(
            control_timeout,
            progress.phase,
            options.language,
            write_frame(&mut send, &request),
        )
        .await?;
        let write_elapsed = write_started_at.elapsed();
        let response_started_at = Instant::now();
        progress.phase = UploadPhase::WaitForReady;
        match upload::timed(
            control_timeout,
            progress.phase,
            options.language,
            read_frame::<_, Response>(&mut recv),
        )
        .await?
        {
            Response::BlobStored => {
                if progress.canceled() {
                    bail!("transfer canceled");
                }
                send.finish()?;
                log_blob_upload_completed(
                    connection,
                    blob,
                    options.kind,
                    "already-stored",
                    0,
                    BlobUploadTimings {
                        open: open_elapsed,
                        write: write_elapsed,
                        response: response_started_at.elapsed(),
                        total: total_started_at.elapsed(),
                        ..Default::default()
                    },
                );
                return Ok(BlobUploadOutcome::AlreadyAvailable);
            }
            Response::BlobReady { .. } => {}
            Response::Error { code, message } => {
                return Err(RemoteSyncError { code, message }.into());
            }
            _ => bail!("invalid blob upload response"),
        }
        if progress.canceled() {
            bail!("transfer canceled");
        }
        let readiness_elapsed = response_started_at.elapsed();
        if let Some(started) = &options.started {
            let _ = started.send(blob.blob_id.clone());
        }
        log::info!(
            "sync blob upload ready: connectionId={} blobRef={} readyMs={}",
            connection.stable_id(),
            blob_log_ref(&blob.blob_id),
            total_started_at.elapsed().as_millis()
        );
        let transfer_started_at = Instant::now();
        let idle_timeout = if options.is_cloud {
            CLOUD_UPLOAD_IDLE_TIMEOUT
        } else {
            BLOB_IDLE_TIMEOUT
        };
        let peer = PartPeer::client(connection.clone(), transfer_id)
            .with_priority(options.stream_priority)
            .with_idle_timeout(idle_timeout);
        let (mut encrypted_reader, mut encrypted_writer) = tokio::io::duplex(2 * 1024 * 1024);
        progress.report_transferred = false;
        let produce = async {
            match source_mode {
                OutgoingBlobSource::DirectStream {
                    source_path,
                    stream_nonce,
                } => {
                    if !source_path.starts_with("content://") && !Path::new(source_path).is_file() {
                        return Err(RemoteBlobUnavailable.into());
                    }
                    encrypt_upload_source(
                        host,
                        source_path,
                        &mut encrypted_writer,
                        upload::FileEncryptionSpec {
                            expected_encrypted_size: blob.size,
                            expected_blob_id: &blob.blob_id,
                            key: group.content_key_bytes()?,
                            stream_nonce,
                            idle_timeout: BLOB_IDLE_TIMEOUT,
                            language: options.language,
                        },
                        progress,
                    )
                    .await?;
                }
                OutgoingBlobSource::StagedLease => {
                    let mut file = tokio::fs::File::open(&blob.encrypted_path).await?;
                    upload::copy(
                        &mut file,
                        &mut encrypted_writer,
                        BLOB_IDLE_TIMEOUT,
                        options.language,
                        progress,
                    )
                    .await?;
                }
            }
            encrypted_writer.shutdown().await?;
            Ok::<_, anyhow::Error>(())
        };
        let transmit = async {
            multipart::send(&mut encrypted_reader, peer, blob.size, |bytes| {
                if let Some(handle) = &options.transfer {
                    handle.transferred(bytes);
                }
            })
            .await
            .map_err(|error| upload::map_write_timeout(error, options.language))
        };
        cancelable_transfer(
            async {
                tokio::try_join!(produce, transmit)?;
                Ok(())
            },
            || {
                options
                    .transfer
                    .as_ref()
                    .is_some_and(|handle| handle.canceled())
            },
        )
        .await?;
        if streaming {
            write_frame(
                &mut send,
                &Request::CommitStreamBlob {
                    blob_id: blob.blob_id.clone(),
                },
            )
            .await?;
        }
        send.finish()?;
        let transfer_elapsed = transfer_started_at.elapsed();
        let confirmation_started_at = Instant::now();
        progress.phase = UploadPhase::WaitForConfirmation;
        match upload::timed(
            idle_timeout,
            progress.phase,
            options.language,
            read_frame(&mut recv),
        )
        .await?
        {
            Response::BlobStored => {
                if progress.canceled() {
                    bail!("transfer canceled");
                }
                log_blob_upload_completed(
                    connection,
                    blob,
                    options.kind,
                    "uploaded",
                    blob.size,
                    BlobUploadTimings {
                        open: open_elapsed,
                        write: write_elapsed,
                        response: readiness_elapsed,
                        transfer: transfer_elapsed,
                        confirmation: confirmation_started_at.elapsed(),
                        total: total_started_at.elapsed(),
                    },
                );
                Ok(BlobUploadOutcome::Uploaded)
            }
            Response::Error { code, message } => Err(RemoteSyncError { code, message }.into()),
            _ => bail!("invalid blob stored response"),
        }
    }
    .await;
    if result.is_err() {
        let _ = send.reset(0_u32.into());
        let _ = recv.stop(0_u32.into());
    }
    result
}

/// Records which stage of a blob existence check or upload consumed the elapsed time.
pub(in crate::manager) fn log_blob_upload_completed(
    connection: &Connection,
    blob: &StoredBlob,
    kind: BlobUploadKind,
    outcome: &str,
    uploaded_bytes: u64,
    timings: BlobUploadTimings,
) {
    let (address, transport) = connection_path(connection);
    let rtt = connection
        .paths()
        .iter()
        .find(|path| path.is_selected())
        .map(|path| path.rtt().as_millis().to_string())
        .unwrap_or_else(|| "unknown".to_owned());
    log::info!(
        "sync blob upload completed: blobRef={} kind={} outcome={outcome} blobBytes={} uploadedBytes={uploaded_bytes} openMs={} writeMs={} responseMs={} transferMs={} confirmationMs={} totalMs={} address={} transport={} rttMs={rtt}",
        blob_log_ref(&blob.blob_id),
        kind.label(),
        blob.size,
        timings.open.as_millis(),
        timings.write.as_millis(),
        timings.response.as_millis(),
        timings.transfer.as_millis(),
        timings.confirmation.as_millis(),
        timings.total.as_millis(),
        address.as_deref().unwrap_or("unknown"),
        transport.unwrap_or("unknown"),
    );
}

/// Uploads independent encrypted blobs over a small number of parallel QUIC streams.
pub(in crate::manager) async fn upload_blobs(
    manager: Arc<SyncManager>,
    connection: &Connection,
    group: &GroupSecrets,
    blobs: Vec<StoredBlob>,
    options: BlobUploadOptions,
) -> Result<()> {
    let mut waiting = blobs.into_iter();
    let mut tasks = tokio::task::JoinSet::new();
    let mut failure = None;
    loop {
        while tasks.len() < MAX_CONCURRENT_BLOB_TRANSFERS {
            if let Some(reason) = connection.close_reason() {
                failure.get_or_insert_with(|| anyhow::anyhow!(reason));
                break;
            }
            let Some(blob) = waiting.next() else {
                break;
            };
            let connection = connection.clone();
            let group = group.clone();
            let options = options.clone();
            let manager = manager.clone();
            tasks.spawn(async move {
                let (staged, _staging_lease) =
                    manager.lease_outgoing_staging(&group, &blob).await?;
                upload_blob(&manager.host, &connection, &group, &staged, options).await
            });
        }
        let Some(result) = tasks.join_next().await else {
            break;
        };
        if let Err(error) = result
            .context("blob upload task failed")
            .and_then(|value| value)
        {
            failure.get_or_insert(error);
        }
    }
    match failure {
        Some(error) => Err(error),
        None => Ok(()),
    }
}
