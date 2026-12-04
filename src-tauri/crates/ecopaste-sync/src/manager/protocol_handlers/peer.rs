use super::super::*;
use super::peer_blob::handle_get_blob;

#[derive(Clone)]
pub(in crate::manager) struct PeerService {
    pub(in crate::manager) manager: Weak<SyncManager>,
}

impl std::fmt::Debug for PeerService {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PeerService")
            .finish_non_exhaustive()
    }
}

impl ProtocolHandler for PeerService {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let Some(manager) = self.manager.upgrade() else {
            return Ok(());
        };
        if let Err(error) = serve_peer_connection(manager, connection).await {
            log::warn!("LAN peer connection failed: {error}");
        }
        Ok(())
    }
}

/// Starts the same request server on a locally initiated QUIC connection so either peer can pull.
pub(in crate::manager) fn spawn_peer_connection_service(
    manager: Arc<SyncManager>,
    connection: Connection,
) {
    tokio::spawn(async move {
        if let Err(error) = serve_peer_connection(manager, connection).await {
            log::warn!("outgoing LAN peer connection failed: {error}");
        }
    });
}

async fn serve_peer_connection(manager: Arc<SyncManager>, connection: Connection) -> Result<()> {
    let stable_id = connection.stable_id();
    let claimed = manager
        .runtime_state
        .lan_served_connections
        .write()
        .expect("served LAN connections poisoned")
        .insert(stable_id);
    if !claimed {
        return Ok(());
    }
    let result = serve_claimed_peer_connection(manager.clone(), connection).await;
    manager
        .runtime_state
        .lan_served_connections
        .write()
        .expect("served LAN connections poisoned")
        .remove(&stable_id);
    result
}

async fn serve_claimed_peer_connection(
    manager: Arc<SyncManager>,
    connection: Connection,
) -> Result<()> {
    if let Err(error) = ensure_lan_connection(&connection, LAN_PATH_SELECTION_TIMEOUT).await {
        if connection.close_reason().is_some() {
            log::debug!("LAN peer connection closed before path selection: {error}");
            return Ok(());
        }
        bail!("rejected non-LAN sync connection: {error}");
    }
    let connection_admission = Arc::new(Semaphore::new(8));
    let connection_blobs = Arc::new(TransferLimits::default());
    let transfers = Arc::new(Transfers::default());
    let protocol_error_logged = Arc::new(AtomicBool::new(false));
    loop {
        let (send, recv) = match connection.accept_bi().await {
            Ok(value) => value,
            Err(_) => break,
        };
        let global_admission = match manager
            .runtime_state
            .inbound_stream_admission
            .clone()
            .acquire_owned()
            .await
        {
            Ok(permit) => permit,
            Err(_) => break,
        };
        let connection_admission = match connection_admission.clone().acquire_owned().await {
            Ok(permit) => permit,
            Err(_) => break,
        };
        let manager = manager.clone();
        let connection = connection.clone();
        let connection_blobs = connection_blobs.clone();
        let transfers = transfers.clone();
        let protocol_error_logged = protocol_error_logged.clone();
        tokio::spawn(async move {
            if let Err(error) = handle_peer_stream(
                manager,
                connection,
                send,
                recv,
                (global_admission, connection_admission),
                connection_blobs,
                transfers,
                protocol_error_logged,
            )
            .await
            {
                log::warn!("LAN sync request failed: {error}");
            }
        });
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn handle_peer_stream(
    manager: Arc<SyncManager>,
    connection: Connection,
    mut send: SendStream,
    mut recv: RecvStream,
    admission_permits: (OwnedSemaphorePermit, OwnedSemaphorePermit),
    connection_blobs: Arc<TransferLimits>,
    transfers: Arc<Transfers>,
    protocol_error_logged: Arc<AtomicBool>,
) -> Result<()> {
    let request: Request = match tokio::time::timeout(FIRST_FRAME_TIMEOUT, read_frame(&mut recv))
        .await
        .context("LAN request frame timeout")?
    {
        Ok(request) => request,
        Err(error @ (FrameError::Decode(_) | FrameError::TooLarge { .. })) => {
            // Incompatible peer versions otherwise spin-retry streams on the same QUIC connection.
            connection.close(1_u32.into(), b"incompatible sync protocol frame");
            if !protocol_error_logged.swap(true, Ordering::AcqRel) {
                log::warn!(
                    "closed incompatible LAN peer connection {}: {error}",
                    connection.remote_id()
                );
            }
            return Ok(());
        }
        Err(error) => return Err(error.into()),
    };
    drop(admission_permits);
    if let Request::BlobPart { transfer_id, index } = request {
        return transfers.route(transfer_id, index, send, recv).await;
    }
    let lane = request.attachment_lane();
    let blob_request = lane.is_some();
    let _blob_permit = if let Some((files, sending)) = lane {
        Some(connection_blobs.acquire(files, sending).await?)
    } else {
        None
    };
    let _cleanup_guard = if blob_request {
        Some(manager.sync_activity_guard().await)
    } else {
        None
    };
    let result = dispatch_peer(
        &manager,
        &connection,
        &mut send,
        &mut recv,
        request,
        &transfers,
    )
    .await;
    if let Err(error) = result {
        let code = error
            .downcast_ref::<RemoteSyncError>()
            .map(|failure| failure.code)
            .unwrap_or(ErrorCode::InvalidRequest);
        write_frame(
            &mut send,
            &Response::Error {
                code,
                message: error.to_string(),
            },
        )
        .await?;
    }
    send.finish()?;
    Ok(())
}

async fn dispatch_peer(
    manager: &Arc<SyncManager>,
    connection: &Connection,
    send: &mut SendStream,
    _recv: &mut RecvStream,
    request: Request,
    transfers: &Arc<Transfers>,
) -> Result<()> {
    let _sync_activity = SyncActivityGuard::acquire();
    let settings = manager.host.settings_snapshot();
    if !settings.sync.enabled || !settings.sync.lan_enabled {
        bail!("LAN sync is disabled");
    }
    match request {
        Request::Health => {
            write_frame(
                send,
                &Response::Health {
                    protocol_version: PROTOCOL_VERSION,
                    server_time_ms: Utc::now().timestamp_millis(),
                },
            )
            .await?
        }
        Request::SyncItems {
            group_id,
            access_token,
            device,
            after_seq,
            before_seq,
            items,
            limit,
        } => {
            let group = authenticate_local(manager, &group_id, &access_token)?;
            let remote_endpoint_id = connection.remote_id().to_string();
            if device.endpoint_id != remote_endpoint_id {
                bail!("device endpoint identity does not match the connection");
            }
            if items.len() > usize::from(ecopaste_sync_protocol::MAX_ITEMS_PER_BATCH) {
                bail!("too many sync items");
            }
            let pool = manager.pool().await;
            if repository::is_peer_removed(&pool, &device.device_id, &remote_endpoint_id).await? {
                bail!("device was removed; pair it again before syncing");
            }
            let already_active_conn = manager
                .cached_lan_connection(&device.device_id)
                .is_some_and(|cached| cached.stable_id() == connection.stable_id());
            let (connected_address, transport) = connection_path(connection);
            if !already_active_conn {
                repository::upsert_peer_identity(
                    &pool,
                    &PeerAnnouncement {
                        device_id: device.device_id.clone(),
                        device_name: device.device_name.clone(),
                        platform: device.platform.clone(),
                        endpoint_id: device.endpoint_id.clone(),
                        direct_addresses: device.direct_addresses.clone(),
                        relay_urls: device.relay_urls.clone(),
                        last_seen_ms: Utc::now().timestamp_millis(),
                    },
                )
                .await?;
                let verified_routes =
                    verified_lan_peer_addresses(connection, &device.direct_addresses);
                let _ = repository::update_peer_routes(
                    &pool,
                    &remote_endpoint_id,
                    &verified_routes,
                    true,
                )
                .await?;
                manager.store_lan_connection(&device.device_id, connection.clone());
                repository::mark_peer_online(
                    &pool,
                    &device.device_id,
                    connected_address.as_deref(),
                    transport,
                )
                .await?;
                manager.peer_connection_ready(&device.device_id);
                manager.set_channel_status(SyncTarget::Lan, SyncChannelState::Online, None, true);
            }

            // Ingest incoming writes and persist inline rows (1 RTT -> green WiFi!), while
            // deferring OS clipboard writeback and UI refreshes until after `write_frame`.
            let (acks, needs_blob_pull, needs_repush, inline_effects) = manager
                .ingest_lan_writes(&pool, &group, &settings.sync, &device.device_id, &items)
                .await?;

            // Serve our newest-first sliding window back to the peer.
            let (outgoing, latest_seq, had_more) = repository::list_items_window_for_peer(
                &pool,
                after_seq,
                before_seq,
                limit.clamp(1, ecopaste_sync_protocol::MAX_ITEMS_PER_BATCH),
            )
            .await?;
            let mut response = Response::LanSynced {
                acks,
                items: outgoing,
                latest_seq,
                next_before_seq: None,
            };
            ecopaste_sync_protocol::limit_sync_response(&mut response, had_more)?;
            write_frame(send, &response).await?;
            if !items.is_empty() {
                manager.poke_cloud_watch_path();
            }

            if already_active_conn {
                if let Err(error) = repository::mark_peer_online(
                    &pool,
                    &device.device_id,
                    connected_address.as_deref(),
                    transport,
                )
                .await
                {
                    log::debug!("refresh LAN peer online state failed: {error:#}");
                }
            }
            let applied_any = inline_effects.applied_any();
            if let Err(error) = manager
                .finish_inline_apply_effects(&pool, inline_effects)
                .await
            {
                log::warn!("finish LAN inline apply side effects failed: {error:#}");
            }

            let (served_count, next_before_seq) = lan_sync_serve_progress(&response);
            let remaining_count = match next_before_seq {
                Some(next_before) => {
                    repository::count_items_remaining_for_peer(&pool, after_seq, next_before)
                        .await?
                }
                None => 0,
            };
            manager.record_peer_catchup_serve(
                &device.device_id,
                &device.device_name,
                served_count,
                remaining_count,
                next_before_seq.is_some(),
            );
            if !applied_any && (!already_active_conn || served_count > 0 || !items.is_empty()) {
                manager.emit_updated();
            }
            if needs_blob_pull {
                manager.wake_attachments();
            }
            if needs_repush {
                manager.wake_lan_transfer();
            }
        }
        Request::AckLanItems {
            group_id,
            access_token,
            device,
            acks,
        } => {
            authenticate_local(manager, &group_id, &access_token)?;
            if acks.len() > usize::from(ecopaste_sync_protocol::MAX_ITEMS_PER_BATCH) {
                bail!("too many LAN item acks");
            }
            let remote_endpoint_id = connection.remote_id().to_string();
            if device.endpoint_id != remote_endpoint_id {
                bail!("device endpoint identity does not match the connection");
            }
            let pool = manager.pool().await;
            if repository::is_peer_removed(&pool, &device.device_id, &remote_endpoint_id).await? {
                bail!("device was removed; pair it again before syncing");
            }
            let target = SyncConnectionTarget::peer(device.device_id);
            repository::record_lan_acks(&pool, target.delivery_target(), &acks).await?;
            manager.emit_updated();
            write_frame(send, &Response::LanAcknowledged).await?;
        }
        Request::SyncRemovedDevices {
            group_id,
            access_token,
            devices,
        } => {
            authenticate_local(manager, &group_id, &access_token)?;
            if devices.len() > 256 {
                bail!("too many removed devices");
            }
            let pool = manager.pool().await;
            let remote_endpoint_id = connection.remote_id().to_string();
            let remote_was_removed =
                repository::is_peer_removed(&pool, "", &remote_endpoint_id).await?;
            let changed = if !remote_was_removed {
                repository::merge_removed_devices(&pool, &devices).await?
            } else {
                false
            };
            let removed = repository::removed_devices(&pool).await?;
            let identity = manager.identity.snapshot();
            let own_endpoint_id = manager.identity.secret_key()?.public().to_string();
            let removed_self = removed.iter().any(|device| {
                device.is_removed()
                    && (device.device_id == identity.device_id
                        || device.endpoint_id == own_endpoint_id)
            });
            write_frame(send, &Response::RemovedDevices { devices: removed }).await?;
            if changed {
                manager.runtime_state.bump_removed_devices_epoch();
                manager.emit_updated();
            }
            if removed_self {
                manager.leave_after_removal(&pool).await?;
            }
        }
        Request::GetBlob {
            group_id,
            access_token,
            blob_id,
            transfer_id,
            file_content: _,
            item_sync_key,
        } => {
            handle_get_blob(
                manager,
                connection,
                send,
                transfers,
                &group_id,
                &access_token,
                &blob_id,
                transfer_id,
                item_sync_key.as_deref(),
            )
            .await?;
        }
        Request::BlobPart { .. }
        | Request::CreateGroup { .. }
        | Request::CloudHealth
        | Request::CloudSyncItems { .. }
        | Request::WatchCloud { .. }
        | Request::ListItems { .. }
        | Request::ListDevices { .. }
        | Request::PutManagedBlob { .. }
        | Request::PutManagedSourceIcon { .. }
        | Request::PutManagedStreamBlob { .. }
        | Request::CommitStreamBlob { .. }
        | Request::CheckCloudBlobs { .. } => {
            bail!("LAN peer does not support this cloud operation")
        }
    }
    Ok(())
}

fn lan_sync_serve_progress(response: &Response) -> (u64, Option<u64>) {
    match response {
        Response::LanSynced {
            items,
            next_before_seq,
            ..
        } => (u64::try_from(items.len()).unwrap_or(0), *next_before_seq),
        _ => (0, None),
    }
}
