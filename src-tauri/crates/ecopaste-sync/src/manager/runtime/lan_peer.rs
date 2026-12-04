use super::super::*;

impl SyncManager {
    pub(super) async fn sync_lan_peer(
        self: Arc<Self>,
        cycle: SyncCycleContext,
        peer: SyncPeer,
        connect_timeout: Duration,
    ) -> Result<LanPeerSyncOutcome> {
        let pool = cycle.pool.clone();
        let endpoint = cycle.endpoint.clone();
        let device_id = peer.announcement.device_id.clone();
        let peer_lock = self.lan_peer_lock(&device_id);
        let _peer_guard = peer_lock.lock().await;
        let target = SyncConnectionTarget::peer(device_id.clone());
        let connection = match self
            .acquire_lan_peer_connection(&pool, &endpoint, &peer, connect_timeout)
            .await?
        {
            Ok(connection) => connection,
            Err(message) => return Ok(LanPeerSyncOutcome::ConnectionFailed(message)),
        };
        match self.sync_lan_control(&connection, &target, &cycle).await {
            Ok(latest) => {
                let (connected_address, transport) = connection_path(&connection);
                repository::mark_peer_online(
                    &pool,
                    &device_id,
                    connected_address.as_deref(),
                    transport,
                )
                .await?;
                if latest.has_more {
                    if let Some(actor) = self
                        .runtime_state
                        .lan_peer_actors
                        .read()
                        .expect("LAN peer actors poisoned")
                        .get(&device_id)
                    {
                        actor.queue_work();
                    } else {
                        self.wake_lan_transfer();
                    }
                }
                Ok(LanPeerSyncOutcome::Succeeded)
            }
            Err(error) => {
                let message = error.to_string();
                let connection_failed = connection.close_reason().is_some();
                let invalidate = connection_failed || is_shared_sync_failure(&connection, &error);
                if invalidate && self.invalidate_lan_connection(&device_id, connection.stable_id())
                {
                    connection.close(0_u32.into(), b"LAN connection invalidated");
                    if connection_failed {
                        repository::mark_peer_offline(&pool, &device_id, Some(&message)).await?;
                    } else {
                        repository::mark_peer_error(&pool, &device_id, &message).await?;
                    }
                } else if !invalidate {
                    repository::mark_peer_error(&pool, &device_id, &message).await?;
                }
                if connection_failed {
                    Ok(LanPeerSyncOutcome::ConnectionFailed(message))
                } else {
                    Ok(LanPeerSyncOutcome::TransferFailed(message))
                }
            }
        }
    }

    pub(in crate::manager) async fn latest_peer_endpoint_addr(
        &self,
        pool: &SqlitePool,
        device_id: &str,
    ) -> Option<EndpointAddr> {
        repository::list_peers(pool)
            .await
            .ok()?
            .into_iter()
            .find(|peer| peer.announcement.device_id == device_id)
            .and_then(|peer| peer_endpoint_addr(&peer.announcement).ok())
    }

    async fn acquire_lan_peer_connection(
        self: &Arc<Self>,
        pool: &SqlitePool,
        endpoint: &Endpoint,
        peer: &SyncPeer,
        connect_timeout: Duration,
    ) -> Result<std::result::Result<Connection, String>> {
        let device_id = &peer.announcement.device_id;
        let endpoint_id = &peer.announcement.endpoint_id;
        let mut discovered_address = self
            .latest_peer_endpoint_addr(pool, device_id)
            .await
            .or_else(|| peer_endpoint_addr(&peer.announcement).ok());
        if let Some(connection) = self.cached_lan_connection(device_id).filter(|connection| {
            if cached_lan_connection_is_usable(connection, endpoint_id, discovered_address.as_ref())
            {
                return true;
            }
            self.invalidate_lan_connection(device_id, connection.stable_id());
            connection.close(0_u32.into(), b"LAN route no longer discovered");
            false
        }) {
            return Ok(Ok(connection));
        }

        let mut address = match discovered_address.take() {
            Some(value) => value,
            None => match peer_endpoint_addr(&peer.announcement) {
                Ok(value) => value,
                Err(error) => {
                    log::debug!("ignore invalid discovered peer route: {error}");
                    let message = error.to_string();
                    repository::mark_peer_offline(pool, device_id, Some(&message)).await?;
                    return Ok(Err(message));
                }
            },
        };

        repository::mark_peer_connecting(pool, device_id).await?;
        let mut route_retried = false;
        loop {
            let target_address = address.clone();
            let dial = connect_peer(endpoint, target_address, connect_timeout);
            tokio::pin!(dial);
            let next_address = loop {
                let notified = self.runtime_state.lan_peer_route_ready.notified();
                let latest_discovered = self.latest_peer_endpoint_addr(pool, device_id).await;
                if let Some(connection) = self.cached_lan_connection(device_id).filter(|conn| {
                    cached_lan_connection_is_usable(conn, endpoint_id, latest_discovered.as_ref())
                }) {
                    return Ok(Ok(connection));
                }
                if !route_retried {
                    if let Some(updated) = latest_discovered {
                        if updated != address {
                            break updated;
                        }
                    }
                }
                tokio::select! {
                    result = &mut dial => {
                        match result {
                            Ok(connection) => {
                                crate::manager::protocol_handlers::spawn_peer_connection_service(
                                    self.clone(),
                                    connection.clone(),
                                );
                                self.store_lan_connection(device_id, connection.clone());
                                return Ok(Ok(connection));
                            }
                            Err(error) => {
                                let latest_discovered =
                                    self.latest_peer_endpoint_addr(pool, device_id).await;
                                if let Some(connection) =
                                    self.cached_lan_connection(device_id).filter(|conn| {
                                        cached_lan_connection_is_usable(
                                            conn,
                                            endpoint_id,
                                            latest_discovered.as_ref(),
                                        )
                                    })
                                {
                                    return Ok(Ok(connection));
                                }
                                if !route_retried {
                                    if let Some(updated) = latest_discovered {
                                        if updated != address {
                                            break updated;
                                        }
                                    }
                                }
                                let message = error.to_string();
                                log::debug!("LAN peer {device_id} unavailable: {message}");
                                repository::mark_peer_offline(pool, device_id, Some(&message))
                                    .await?;
                                return Ok(Err(message));
                            }
                        }
                    }
                    _ = notified => {}
                }
            };
            route_retried = true;
            address = next_address;
        }
    }

    pub(in crate::manager) fn lan_peer_lock(&self, device_id: &str) -> Arc<Mutex<()>> {
        if let Some(lock) = self
            .runtime_state
            .lan_peer_locks
            .read()
            .expect("LAN peer locks poisoned")
            .get(device_id)
            .cloned()
        {
            return lock;
        }
        self.runtime_state
            .lan_peer_locks
            .write()
            .expect("LAN peer locks poisoned")
            .entry(device_id.to_owned())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    pub(in crate::manager) fn cached_lan_connection(&self, device_id: &str) -> Option<Connection> {
        let connection = self
            .runtime_state
            .lan_connections
            .read()
            .expect("LAN connection cache poisoned")
            .get(device_id)
            .cloned();
        connection.filter(|connection| connection.close_reason().is_none())
    }

    pub(in crate::manager) fn store_lan_connection(
        self: &Arc<Self>,
        device_id: &str,
        connection: Connection,
    ) {
        let stable_id = connection.stable_id();
        let should_watch = {
            let mut connections = self
                .runtime_state
                .lan_connections
                .write()
                .expect("LAN connection cache poisoned");
            if connections
                .get(device_id)
                .is_some_and(|current| current.stable_id() == stable_id)
            {
                false
            } else {
                connections.insert(device_id.to_owned(), connection.clone());
                true
            }
        };
        if !should_watch {
            return;
        }
        self.runtime_state.lan_peer_route_ready.notify_waiters();
        self.on_route_connected();

        let manager = Arc::downgrade(self);
        let device_id = device_id.to_owned();
        tokio::spawn(async move {
            let reason = connection.closed().await.to_string();
            let Some(manager) = manager.upgrade() else {
                return;
            };
            manager
                .handle_lan_connection_closed(&device_id, stable_id, &reason)
                .await;
        });
    }

    /// Applies one connection-close event without letting an old path overwrite a replacement.
    pub(in crate::manager) async fn handle_lan_connection_closed(
        &self,
        device_id: &str,
        stable_id: usize,
        reason: &str,
    ) {
        if !self.invalidate_lan_connection(device_id, stable_id) {
            return;
        }
        if self.cached_lan_connection(device_id).is_some() {
            return;
        }

        let pool = self.pool().await;
        if let Err(error) = repository::mark_peer_offline(&pool, device_id, Some(reason)).await {
            log::debug!("mark closed LAN peer offline failed: {error}");
        }
        if let Some(connection) = self.cached_lan_connection(device_id) {
            let (connected_address, transport) = connection_path(&connection);
            if let Err(error) = repository::mark_peer_online(
                &pool,
                device_id,
                connected_address.as_deref(),
                transport,
            )
            .await
            {
                log::debug!("restore replaced LAN peer status failed: {error}");
            }
            self.peer_connection_ready(device_id);
            self.set_channel_status(SyncTarget::Lan, SyncChannelState::Online, None, true);
        } else {
            self.peer_connection_closed(device_id);
            match repository::list_peer_statuses(&pool).await {
                Ok(peers)
                    if peers
                        .iter()
                        .any(|peer| peer.state == SyncChannelState::Online) => {}
                Ok(_) => {
                    self.set_channel_status(SyncTarget::Lan, SyncChannelState::Idle, None, false)
                }
                Err(error) => log::debug!("refresh closed LAN channel status failed: {error}"),
            }
        }
        self.emit_updated();
    }

    pub(in crate::manager) fn invalidate_lan_connection(
        &self,
        device_id: &str,
        stable_id: usize,
    ) -> bool {
        let mut connections = self
            .runtime_state
            .lan_connections
            .write()
            .expect("LAN connection cache poisoned");
        if connections
            .get(device_id)
            .is_some_and(|connection| connection.stable_id() == stable_id)
        {
            connections.remove(device_id);
            if let Some(data_conn) = self
                .runtime_state
                .lan_data_connections
                .write()
                .expect("LAN data connection cache poisoned")
                .remove(device_id)
            {
                data_conn.close(0_u32.into(), b"LAN control connection invalidated");
            }
            return true;
        }
        false
    }

    pub(in crate::manager) fn invalidate_lan_connection_by_device(&self, device_id: &str) {
        self.runtime_state
            .lan_connections
            .write()
            .expect("LAN connection cache poisoned")
            .remove(device_id);
        if let Some(data_conn) = self
            .runtime_state
            .lan_data_connections
            .write()
            .expect("LAN data connection cache poisoned")
            .remove(device_id)
        {
            data_conn.close(0_u32.into(), b"LAN peer removed");
        }
    }

    pub(in crate::manager) fn stop_lan_peer_actors(&self) {
        let actors = self
            .runtime_state
            .lan_peer_actors
            .write()
            .expect("LAN peer actors poisoned")
            .drain()
            .map(|(_, actor)| actor)
            .collect::<Vec<_>>();
        for actor in actors {
            actor.stop();
        }
        self.runtime_state
            .lan_connections
            .write()
            .expect("LAN connection cache poisoned")
            .clear();
        self.runtime_state
            .lan_data_connections
            .write()
            .expect("LAN data connection cache poisoned")
            .clear();
    }

    /// Delivers discovery evidence to the peer actor that owns reconnect decisions.
    pub(in crate::manager) fn peer_route_available(&self, device_id: &str, changed: bool) {
        let actor = self
            .runtime_state
            .lan_peer_actors
            .read()
            .expect("LAN peer actors poisoned")
            .get(device_id)
            .cloned();
        let Some(actor) = actor else {
            self.wake_lan_transfer();
            return;
        };
        actor.route_available(changed);
    }

    /// Records a proven live inbound connection without starting a reciprocal empty sync.
    pub(in crate::manager) fn peer_connection_ready(&self, device_id: &str) {
        if let Some(actor) = self
            .runtime_state
            .lan_peer_actors
            .read()
            .expect("LAN peer actors poisoned")
            .get(device_id)
        {
            actor.connection_ready();
        }
    }

    /// Moves one peer actor to offline until discovery or a manual reconnect arrives.
    pub(in crate::manager) fn peer_connection_closed(&self, device_id: &str) {
        if let Some(actor) = self
            .runtime_state
            .lan_peer_actors
            .read()
            .expect("LAN peer actors poisoned")
            .get(device_id)
        {
            actor.connection_closed();
        }
    }
}
