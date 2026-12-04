use super::super::*;

#[allow(clippy::too_many_arguments)]
pub(super) async fn handle_get_blob(
    manager: &Arc<SyncManager>,
    connection: &Connection,
    send: &mut SendStream,
    transfers: &Arc<Transfers>,
    group_id: &str,
    access_token: &[u8],
    blob_id: &str,
    transfer_id: u64,
    item_sync_key: Option<&str>,
) -> Result<()> {
    let group = authenticate_local(manager, group_id, access_token)?;
    let pool = manager.pool().await;
    if repository::is_peer_removed(&pool, "", &connection.remote_id().to_string()).await? {
        bail!("device was removed; pair it again before syncing");
    }
    let serve_info = repository::blob_serve_info(&pool, blob_id, item_sync_key).await?;
    let mut resolved_source = None;
    for _ in 0..32 {
        let Some((row_sync_key, candidate)) =
            repository::outgoing_blob(&pool, blob_id, item_sync_key).await?
        else {
            break;
        };
        match candidate.outgoing_source() {
            Some(OutgoingBlobSource::DirectStream {
                source_path,
                stream_nonce,
            }) => {
                if !source_path.starts_with("content://") && !Path::new(source_path).is_file() {
                    if let Some(ref key) = row_sync_key {
                        let _ =
                            repository::mark_blob_local_unavailable(&pool, key, &candidate.blob_id)
                                .await;
                        continue;
                    }
                    break;
                }
                resolved_source = Some((
                    row_sync_key,
                    candidate.clone(),
                    Some((source_path.to_owned(), stream_nonce.to_vec())),
                    None,
                ));
                break;
            }
            Some(OutgoingBlobSource::StagedLease) => {
                match manager.lease_outgoing_staging(&group, &candidate).await {
                    Ok(staged) => {
                        resolved_source = Some((row_sync_key, candidate, None, Some(staged)));
                        break;
                    }
                    Err(error) if error.downcast_ref::<RemoteBlobUnavailable>().is_some() => {
                        if let Some(ref key) = row_sync_key {
                            let _ = repository::mark_blob_local_unavailable(
                                &pool,
                                key,
                                &candidate.blob_id,
                            )
                            .await;
                            continue;
                        }
                        break;
                    }
                    Err(error) => return Err(error),
                }
            }
            None => {
                if let Some(ref key) = row_sync_key {
                    let _ = repository::mark_blob_local_unavailable(&pool, key, &candidate.blob_id)
                        .await;
                    continue;
                }
                break;
            }
        }
    }
    let Some((actual_sync_key, blob, streaming_source, staged)) = resolved_source else {
        write_frame(
            send,
            &Response::Error {
                code: ErrorCode::NotFound,
                message: "blob is unavailable".to_owned(),
            },
        )
        .await?;
        return Ok(());
    };
    let peer_info =
        repository::peer_by_endpoint_id(&pool, &connection.remote_id().to_string()).await?;
    let catchup_blob_guard = peer_info.as_ref().and_then(|(peer_device_id, peer_name)| {
        manager.begin_peer_catchup_blob(peer_device_id, peer_name)
    });
    let now_ms = Utc::now().timestamp_millis();
    let serve_handle = match (&peer_info, &serve_info) {
        (Some((peer_device_id, _)), Some(info))
            if tracks_individual_transfer(
                &info.kind,
                !info.history_backfill,
                info.manual_share,
                info.payload_updated_at_ms,
                now_ms,
            ) =>
        {
            let target = format!("peer:{peer_device_id}");
            let task_key = format!("{}\0{target}\0serve\0{}", info.sync_key, blob.blob_id);
            let task_id = blake3::hash(task_key.as_bytes()).to_hex().to_string();
            let handle = manager.delivery.start_serve(crate::progress::TransferTask {
                id: task_id,
                revision: 0,
                started_at_ms: now_ms,
                operation_id: info.sync_key.clone(),
                item_id: info.item_id.clone(),
                direction: crate::progress::TransferDirection::Serve,
                route: crate::progress::TransferRoute::Lan,
                target,
                file_name: info.single_file_name.clone(),
                phase: crate::progress::TransferPhase::Connecting,
                transferred_bytes: 0,
                total_bytes: blob.size,
                speed_bytes_per_second: 0,
                elapsed_ms: 0,
                eta_seconds: None,
                error: None,
                cancellable: true,
            });
            handle.transferred(0);
            Some(handle)
        }
        _ => None,
    };
    manager.emit_updated();
    let lock_sync_key = actual_sync_key.as_deref().or(item_sync_key);
    let transfer_lock_id = lock_lan_pull_item(&pool, &blob, lock_sync_key).await?;
    let language = manager.host.current_language();
    let mut progress = crate::upload::UploadProgress::new(
        connection.stable_id(),
        blob_log_ref(&blob.blob_id),
        serve_handle.clone(),
    );
    progress.report_transferred = false;
    let result = async {
        let session = transfers.register(transfer_id, blob.size)?;
        write_frame(send, &Response::BlobReady { size: blob.size }).await?;
        let (mut reader, mut writer) = tokio::io::duplex(2 * 1024 * 1024);
        let produce = async {
            if let Some((source, nonce)) = streaming_source {
                encrypt_upload_source(
                    &manager.host,
                    &source,
                    &mut writer,
                    crate::upload::FileEncryptionSpec {
                        expected_encrypted_size: blob.size,
                        expected_blob_id: &blob.blob_id,
                        key: group.content_key_bytes()?,
                        stream_nonce: &nonce,
                        idle_timeout: BLOB_IDLE_TIMEOUT,
                        language,
                    },
                    &mut progress,
                )
                .await?;
            } else if let Some((staged, _staging_lease)) = staged {
                let path = PathBuf::from(&staged.encrypted_path);
                let mut file = tokio::fs::File::open(path).await?;
                crate::upload::copy(
                    &mut file,
                    &mut writer,
                    BLOB_IDLE_TIMEOUT,
                    language,
                    &mut progress,
                )
                .await?;
            }
            writer.shutdown().await?;
            Ok::<(), anyhow::Error>(())
        };
        let transmit = multipart::send(
            &mut reader,
            session.peer_with_connection(connection.clone()),
            blob.size,
            |bytes| {
                if let Some(handle) = &serve_handle {
                    handle.transferred(bytes);
                }
            },
        );
        cancelable_transfer(
            multipart::until_stopped(send, async {
                tokio::try_join!(produce, transmit)?;
                Ok(())
            }),
            || {
                serve_handle
                    .as_ref()
                    .is_some_and(|handle| handle.canceled())
            },
        )
        .await?;
        write_frame(send, &Response::BlobStored).await?;
        Ok::<_, anyhow::Error>(())
    }
    .await;
    if let Some(handle) = &serve_handle {
        let reported = handle.reported_bytes();
        match &result {
            Ok(()) => handle.completed(blob.size),
            Err(_) if handle.canceled() => handle.mark_canceled(reported),
            Err(error) => handle.failed(reported, error.to_string()),
        }
    }
    if let Some(guard) = catchup_blob_guard {
        guard.finish(result.is_ok() && serve_info.is_some());
    }
    manager.emit_updated();
    if let Some(lock_id) = transfer_lock_id {
        if let Err(error) = repository::unlock_transfer_item(&pool, &lock_id).await {
            log::warn!("release LAN pull transfer protection failed: {error:#}");
        }
    }
    result
}

/// Protects the local clipboard item from history cleanup while a LAN peer streams its blob.
async fn lock_lan_pull_item(
    pool: &SqlitePool,
    blob: &StoredBlob,
    item_sync_key: Option<&str>,
) -> Result<Option<String>> {
    let Some((sync_key, item_id)) =
        repository::item_id_for_blob(pool, &blob.blob_id, item_sync_key).await?
    else {
        return Ok(None);
    };
    let lock_id = format!(
        "lan-pull:{}:{}:{}",
        sync_key,
        blob.blob_id,
        Uuid::new_v4().simple()
    );
    repository::lock_transfer_item(pool, &lock_id, &item_id).await?;
    Ok(Some(lock_id))
}
