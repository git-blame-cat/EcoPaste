use super::super::*;
use super::retry_delay;

pub(in crate::manager) async fn lan_transfer_worker(manager: Arc<SyncManager>) {
    loop {
        manager.runtime_state.lan_transfer_wake.notified().await;
        manager.wait_while_storage_suspended().await;
        let settings = manager.host.sync_settings();
        if !settings.enabled || !settings.lan_enabled {
            manager.set_channel_status(SyncTarget::Lan, SyncChannelState::Disabled, None, false);
            manager.stop_lan_peer_actors();
            if !settings.enabled || !server_is_configured(&settings) {
                if let Err(error) = manager.stop_runtime().await {
                    log::warn!("stop disabled sync runtime failed: {error}");
                }
            }
            continue;
        }
        if let Err(error) = dispatch_lan_peer_actors(&manager).await {
            log::warn!("dispatch LAN peer sync failed: {error}");
            manager.emit_updated();
        }
    }
}

/// Reconciles peer actors and schedules only newly created workers.
pub(in crate::manager) async fn dispatch_lan_peer_actors(manager: &Arc<SyncManager>) -> Result<()> {
    let started = reconcile_lan_peer_actors(manager).await?;
    for actor in started {
        actor.queue_work();
    }
    Ok(())
}

/// Keeps the actor registry aligned with paired devices without scheduling duplicate work.
pub(in crate::manager) async fn reconcile_lan_peer_actors(
    manager: &Arc<SyncManager>,
) -> Result<Vec<Arc<LanPeerActor>>> {
    let _lan_guard = manager.sync_activity_guard().await;
    if manager.is_storage_suspended() {
        return Ok(Vec::new());
    }
    let pool = manager.pool().await;
    let own_device_id = manager.identity.snapshot().device_id;
    let device_ids = repository::list_peers(&pool)
        .await?
        .into_iter()
        .map(|peer| peer.announcement.device_id)
        .filter(|device_id| device_id != &own_device_id)
        .collect::<HashSet<_>>();
    let mut started = Vec::new();
    let removed = {
        let mut actors = manager
            .runtime_state
            .lan_peer_actors
            .write()
            .expect("LAN peer actors poisoned");
        let removed = actors
            .keys()
            .filter(|device_id| !device_ids.contains(*device_id))
            .cloned()
            .collect::<Vec<_>>();
        for device_id in &removed {
            if let Some(actor) = actors.remove(device_id) {
                actor.stop();
            }
        }
        for device_id in device_ids {
            if !actors.contains_key(&device_id) {
                let (actor, receiver) = LanPeerActor::new();
                let actor = Arc::new(actor);
                actors.insert(device_id.clone(), actor.clone());
                started.push((device_id, actor, receiver));
            }
        }
        removed
    };
    for device_id in removed {
        manager.invalidate_lan_connection_by_device(&device_id);
    }
    let mut started_actors = Vec::with_capacity(started.len());
    for (device_id, actor, receiver) in started {
        tokio::spawn(lan_peer_worker(manager.clone(), device_id, receiver));
        started_actors.push(actor);
    }
    Ok(started_actors)
}

#[derive(Clone, Copy)]
enum LanPeerPhase {
    Idle,
    Offline,
    Backoff { retry_at: Instant },
}

pub(in crate::manager) async fn lan_peer_worker(
    manager: Arc<SyncManager>,
    device_id: String,
    mut signals: mpsc::UnboundedReceiver<LanPeerSignal>,
) {
    let mut phase = LanPeerPhase::Idle;
    let mut pending_work = false;
    let mut failure_count = 0_usize;
    loop {
        let retry_at = match phase {
            LanPeerPhase::Backoff { retry_at } => Some(retry_at),
            LanPeerPhase::Idle | LanPeerPhase::Offline => None,
        };
        let signal = if let Some(retry_at) = retry_at {
            tokio::select! {
                signal = signals.recv() => signal,
                _ = tokio::time::sleep_until(retry_at.into()) => Some(LanPeerSignal::RetryElapsed),
            }
        } else {
            signals.recv().await
        };
        let Some(signal) = signal else { break };

        let mut reconnect_reply = None;
        let should_run = match signal {
            LanPeerSignal::WorkQueued => {
                pending_work = true;
                matches!(phase, LanPeerPhase::Idle)
            }
            LanPeerSignal::RetryElapsed => {
                phase = LanPeerPhase::Idle;
                pending_work = true;
                true
            }
            LanPeerSignal::RouteAvailable { changed } => {
                let should_run = changed || matches!(phase, LanPeerPhase::Offline);
                if should_run {
                    phase = LanPeerPhase::Idle;
                }
                should_run
            }
            LanPeerSignal::ConnectionReady => {
                phase = LanPeerPhase::Idle;
                failure_count = 0;
                pending_work
            }
            LanPeerSignal::ConnectionClosed => {
                phase = LanPeerPhase::Offline;
                failure_count = 0;
                false
            }
            LanPeerSignal::ManualReconnect(reply) => {
                phase = LanPeerPhase::Idle;
                failure_count = 0;
                pending_work = true;
                reconnect_reply = Some(reply);
                true
            }
            LanPeerSignal::Stop => break,
        };
        if !should_run {
            continue;
        }

        manager.wait_while_storage_suspended().await;
        let settings = manager.host.sync_settings();
        if !settings.enabled || !settings.lan_enabled {
            if let Some(reply) = reconnect_reply {
                let _ = reply.send(Err("局域网同步已关闭".to_owned()));
            }
            continue;
        }

        pending_work = false;
        let outcome = manager
            .run_lan_peer_actor_cycle(&device_id, LAN_EVENT_CONNECT_TIMEOUT)
            .await;
        let response = match outcome {
            Ok(LanPeerSyncOutcome::Succeeded) => {
                phase = LanPeerPhase::Idle;
                failure_count = 0;
                Ok(())
            }
            Ok(LanPeerSyncOutcome::ConnectionFailed(message)) => {
                phase = LanPeerPhase::Offline;
                failure_count = 0;
                pending_work = true;
                log::debug!(
                    "LAN peer {device_id} is offline; wait for a discovery event: {message}"
                );
                manager.emit_updated();
                Err(message)
            }
            Ok(LanPeerSyncOutcome::TransferFailed(message)) => {
                failure_count = failure_count.saturating_add(1);
                let delay = retry_delay(failure_count);
                phase = LanPeerPhase::Backoff {
                    retry_at: Instant::now() + delay,
                };
                pending_work = true;
                log::warn!(
                    "LAN peer transfer failed: deviceId={device_id} attempt={failure_count} retryInSecs={} error={message}",
                    delay.as_secs(),
                );
                manager.emit_updated();
                Err(message)
            }
            Err(_) if manager.is_storage_suspended() => {
                failure_count = 0;
                phase = LanPeerPhase::Idle;
                pending_work = true;
                Err("同步存储切换中，已暂停连接".to_owned())
            }
            Err(error) => {
                let message = error.to_string();
                {
                    let _activity = manager.sync_activity_guard().await;
                    if !manager.is_storage_suspended() {
                        let pool = manager.pool().await;
                        if let Err(state_error) =
                            repository::mark_peer_error(&pool, &device_id, &message).await
                        {
                            log::warn!(
                                "record retryable LAN peer failure: deviceId={device_id} error={state_error:#}"
                            );
                        }
                    }
                }
                failure_count = failure_count.saturating_add(1);
                let delay = retry_delay(failure_count);
                phase = LanPeerPhase::Backoff {
                    retry_at: Instant::now() + delay,
                };
                pending_work = true;
                log::warn!(
                    "LAN peer cycle failed: deviceId={device_id} attempt={failure_count} retryInSecs={} error={error:#}",
                    delay.as_secs(),
                );
                manager.emit_updated();
                Err(message)
            }
        };
        if let Some(reply) = reconnect_reply {
            let _ = reply.send(response);
        }
    }
}

/// Connects only to the explicit LAN routes supplied by current discovery metadata.
pub(in crate::manager) async fn connect_peer(
    endpoint: &Endpoint,
    discovered_address: EndpointAddr,
    total_timeout: Duration,
) -> Result<Connection> {
    if discovered_address.is_empty() {
        bail!("当前没有可用的局域网地址");
    }
    let discovered_ips = discovered_address
        .ip_addrs()
        .map(SocketAddr::ip)
        .collect::<HashSet<_>>();
    match tokio::time::timeout(total_timeout, async {
        let connection = endpoint.connect(discovered_address, ALPN).await?;
        ensure_discovered_lan_connection(&connection, LAN_PATH_SELECTION_TIMEOUT, &discovered_ips)
            .await?;
        Ok::<_, anyhow::Error>(connection)
    })
    .await
    {
        Ok(Ok(connection)) => Ok(connection),
        Ok(Err(error)) => Err(error),
        Err(_) => bail!("连接超时"),
    }
}

/// Wakes synchronization when our route changes or a paired endpoint is rediscovered by mDNS.
pub(in crate::manager) fn spawn_endpoint_watchers(
    manager: Weak<SyncManager>,
    endpoint: &Endpoint,
    mdns: Option<MdnsAddressLookup>,
) {
    let mut address_stream = endpoint.watch_addr().stream();
    let address_closed = endpoint.closed();
    let address_manager = manager.clone();
    let address_mdns = mdns.clone();
    #[cfg(not(target_os = "android"))]
    let address_endpoint = endpoint.clone();
    tokio::spawn(address_closed.run_until(async move {
        let mut initial = true;
        let mut last_lan_interfaces = BTreeSet::<Ipv4Addr>::new();
        while let Some(address) = address_stream.next().await {
            let Some(manager) = address_manager.upgrade() else {
                break;
            };
            if let Some(mdns) = address_mdns.as_ref() {
                manager.configure_mdns_multicast(mdns, &address).await;
            }
            let current_lan_interfaces = manager.active_lan_multicast_interfaces_v4(&address);
            if initial {
                initial = false;
                last_lan_interfaces = current_lan_interfaces;
                continue;
            }
            let lan_interfaces_changed = current_lan_interfaces != last_lan_interfaces;
            last_lan_interfaces = current_lan_interfaces;
            if lan_interfaces_changed {
                #[cfg(not(target_os = "android"))]
                if !last_lan_interfaces.is_empty() {
                    let settings = manager.host.sync_settings();
                    if settings.enabled && settings.lan_enabled {
                        manager.advance_presence_nonce();
                        if let Err(error) =
                            manager.update_discovery_metadata(&address_endpoint, true)
                        {
                            log::debug!("publish changed desktop LAN route failed: {error}");
                        }
                    }
                }
                manager.notify_lan_connectivity_changed();
            }
            #[cfg(not(target_os = "android"))]
            manager.notify_cloud_connectivity_changed();
        }
    }));

    let Some(mdns) = mdns else {
        return;
    };
    let pending_events = Arc::new(RwLock::new(HashMap::<String, PendingMdnsEvent>::new()));
    let pending_wake = Arc::new(Notify::new());
    let subscriber_events = pending_events.clone();
    let subscriber_wake = pending_wake.clone();
    let subscriber_closed = endpoint.closed();
    tokio::spawn(subscriber_closed.run_until(async move {
        let mut events = mdns.subscribe().await;
        while let Some(event) = events.next().await {
            let event = match event {
                DiscoveryEvent::Discovered { endpoint_info, .. } => {
                    let metadata = endpoint_info
                        .data
                        .user_data()
                        .and_then(|value| DiscoveryMetadata::decode(value).ok());
                    let endpoint_id = endpoint_info.endpoint_id.to_string();
                    PendingMdnsEvent::Discovered {
                        endpoint_id,
                        metadata,
                        address: endpoint_info.into(),
                    }
                }
                DiscoveryEvent::Expired { endpoint_id } => PendingMdnsEvent::Expired {
                    endpoint_id: endpoint_id.to_string(),
                },
                _ => continue,
            };
            let endpoint_id = match &event {
                PendingMdnsEvent::Discovered { endpoint_id, .. }
                | PendingMdnsEvent::Expired { endpoint_id } => endpoint_id.clone(),
            };
            subscriber_events
                .write()
                .expect("pending mDNS events poisoned")
                .insert(endpoint_id, event);
            subscriber_wake.notify_one();
        }
    }));

    let processor_closed = endpoint.closed();
    tokio::spawn(processor_closed.run_until(async move {
        loop {
            pending_wake.notified().await;
            let events = std::mem::take(
                &mut *pending_events
                    .write()
                    .expect("pending mDNS events poisoned"),
            );
            for event in events.into_values() {
                let Some(manager) = manager.upgrade() else {
                    return;
                };
                process_mdns_event(&manager, event).await;
            }
        }
    }));
}

/// Applies coalesced mDNS state without ever blocking the discovery subscription.
pub(in crate::manager) async fn process_mdns_event(
    manager: &Arc<SyncManager>,
    event: PendingMdnsEvent,
) {
    match event {
        PendingMdnsEvent::Expired { endpoint_id } => {
            manager
                .runtime_state
                .nearby_devices
                .write()
                .expect("nearby devices poisoned")
                .remove(&endpoint_id);
        }
        PendingMdnsEvent::Discovered {
            endpoint_id,
            metadata,
            address,
        } => {
            let (newly_discovered, presence_changed) = if let Some(metadata) = metadata {
                let presence_nonce = metadata.presence_nonce;
                let previous = manager
                    .runtime_state
                    .nearby_devices
                    .write()
                    .expect("nearby devices poisoned")
                    .insert(
                        endpoint_id.clone(),
                        NearbyDeviceEntry {
                            metadata,
                            address: address.clone(),
                            last_seen_at: Utc::now(),
                        },
                    );
                manager.runtime_state.nearby_wake.notify_waiters();
                let presence_changed = previous.as_ref().is_some_and(|entry| {
                    presence_nonce_changed(entry.metadata.presence_nonce, presence_nonce)
                });
                (previous.is_none(), presence_changed)
            } else {
                (false, false)
            };
            let direct_addresses = address
                .ip_addrs()
                .filter(|address| is_lan_ip(address.ip()))
                .map(ToString::to_string)
                .collect::<Vec<_>>();
            if manager.is_storage_suspended() {
                return;
            }
            let pool = manager.pool().await;
            match repository::update_peer_routes(
                &pool,
                &endpoint_id,
                &direct_addresses,
                newly_discovered || presence_changed,
            )
            .await
            {
                Ok(routes_changed) => {
                    if routes_changed {
                        manager.runtime_state.lan_peer_route_ready.notify_waiters();
                    }
                    match repository::peer_device_id_by_endpoint(&pool, &endpoint_id).await {
                        Ok(Some(device_id)) => manager.peer_route_available(
                            &device_id,
                            routes_changed || newly_discovered || presence_changed,
                        ),
                        Ok(_) => {}
                        Err(error) => log::debug!("resolve discovered LAN peer failed: {error}"),
                    }
                }
                Err(error) => log::debug!("refresh discovered peer route failed: {error}"),
            }
        }
    }
}

pub(in crate::manager) fn presence_nonce_changed(
    previous: Option<u64>,
    current: Option<u64>,
) -> bool {
    current.is_some() && previous != current
}

/// Returns every private or link-local IPv4 address on which mDNS should operate.
#[cfg(not(target_os = "android"))]
pub(in crate::manager) fn lan_multicast_interfaces_v4(
    address: &EndpointAddr,
) -> BTreeSet<Ipv4Addr> {
    collect_lan_multicast_interfaces_v4(address.ip_addrs().map(|address| address.ip()))
}

pub(in crate::manager) fn ipv4_direct_addr_filter() -> AddrFilter {
    AddrFilter::new(|addresses| {
        std::borrow::Cow::Owned(
            addresses
                .iter()
                .filter(|address| matches!(address, TransportAddr::Ip(socket) if socket.is_ipv4()))
                .cloned()
                .collect(),
        )
    })
}

#[cfg(not(target_os = "android"))]
pub(in crate::manager) fn collect_lan_multicast_interfaces_v4(
    addresses: impl IntoIterator<Item = IpAddr>,
) -> BTreeSet<Ipv4Addr> {
    addresses
        .into_iter()
        .filter_map(|address| match address {
            IpAddr::V4(ip) if !ip.is_loopback() && is_lan_ip(ip.into()) => Some(ip),
            _ => None,
        })
        .collect()
}

#[cfg(target_os = "android")]
pub(in crate::manager) fn parse_android_lan_multicast_interfaces(
    value: &str,
) -> BTreeSet<Ipv4Addr> {
    value
        .split(',')
        .filter_map(|address| address.parse::<Ipv4Addr>().ok())
        .collect()
}
