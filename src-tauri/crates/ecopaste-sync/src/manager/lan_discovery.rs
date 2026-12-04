use super::*;

impl SyncManager {
    /// Returns whether synchronization and at least one direct LAN peer connection are active.
    pub fn has_connected_lan_peer(&self) -> bool {
        let settings = self.host.sync_settings();
        if !settings.enabled || !settings.lan_enabled || self.identity.snapshot().group.is_none() {
            return false;
        }
        self.runtime_state
            .lan_connections
            .read()
            .expect("LAN connection cache poisoned")
            .values()
            .any(|connection| connection.close_reason().is_none())
    }

    /// Reconnects LAN peers after an endpoint address or mDNS presence change.
    pub(super) fn notify_lan_connectivity_changed(&self) {
        let actors = self
            .runtime_state
            .lan_peer_actors
            .read()
            .expect("LAN peer actors poisoned")
            .values()
            .cloned()
            .collect::<Vec<_>>();
        if actors.is_empty() {
            self.wake_lan_transfer();
            return;
        }
        for actor in actors {
            actor.route_available(true);
        }
    }

    /// Refreshes only LAN discovery and peer routes when Android Wi-Fi appears or changes.
    #[cfg(target_os = "android")]
    pub fn notify_lan_network_changed(self: &Arc<Self>, interface_addresses: &str) {
        let interfaces = parse_android_lan_multicast_interfaces(interface_addresses);
        if interfaces.is_empty() {
            log::warn!("ignore Android LAN network change without IPv4 interfaces");
            return;
        }
        *self
            .runtime_state
            .android_lan_multicast_interfaces
            .write()
            .expect("Android LAN multicast interfaces poisoned") = interfaces;
        let manager = Arc::clone(self);
        tokio::spawn(async move {
            let runtime = manager
                .runtime_state
                .endpoint
                .lock()
                .await
                .as_ref()
                .map(|runtime| (runtime.endpoint.clone(), runtime.mdns.clone()));
            let mut interface_count = 0;
            if let Some((endpoint, mdns)) = runtime {
                endpoint.network_change().await;
                if let Some(mdns) = mdns {
                    interface_count = manager
                        .configure_mdns_multicast(&mdns, &endpoint.addr())
                        .await;
                }
                let settings = manager.host.sync_settings();
                if settings.enabled && settings.lan_enabled {
                    manager.advance_presence_nonce();
                    if let Err(error) = manager.update_discovery_metadata(&endpoint, true) {
                        log::debug!("publish changed Android LAN route failed: {error}");
                    }
                }
            }
            manager.notify_lan_connectivity_changed();
            log::info!(
                "Android LAN network changed: multicastInterfaces={interface_count} cloudConnectionPreserved=true"
            );
        });
    }

    /// Invalidates LAN connectivity and removes stale mDNS interfaces after Android Wi-Fi loss.
    #[cfg(target_os = "android")]
    pub fn notify_lan_network_lost(self: &Arc<Self>) {
        let manager = Arc::clone(self);
        tokio::spawn(async move {
            manager
                .runtime_state
                .android_lan_multicast_interfaces
                .write()
                .expect("Android LAN multicast interfaces poisoned")
                .clear();
            let runtime = manager
                .runtime_state
                .endpoint
                .lock()
                .await
                .as_ref()
                .map(|runtime| (runtime.endpoint.clone(), runtime.mdns.clone()));
            if let Some((endpoint, mdns)) = runtime {
                endpoint.network_change().await;
                if let Some(mdns) = mdns {
                    manager
                        .configure_mdns_multicast(&mdns, &endpoint.addr())
                        .await;
                }
            }

            let mut connections = manager
                .runtime_state
                .lan_connections
                .write()
                .expect("LAN connection cache poisoned")
                .drain()
                .map(|(_, connection)| connection)
                .collect::<Vec<_>>();
            connections.extend(
                manager
                    .runtime_state
                    .lan_data_connections
                    .write()
                    .expect("LAN data connection cache poisoned")
                    .drain()
                    .map(|(_, connection)| connection),
            );
            for connection in &connections {
                connection.close(0_u32.into(), b"Android Wi-Fi route lost");
            }

            manager
                .runtime_state
                .nearby_devices
                .write()
                .expect("nearby devices poisoned")
                .clear();
            let pool = manager.pool().await;
            let own_device_id = manager.identity.snapshot().device_id;
            match repository::list_peers(&pool).await {
                Ok(peers) => {
                    for peer in peers {
                        let device_id = peer.announcement.device_id;
                        if device_id == own_device_id {
                            continue;
                        }
                        manager.peer_connection_closed(&device_id);
                        if let Err(error) =
                            repository::mark_peer_offline(&pool, &device_id, None).await
                        {
                            log::debug!(
                                "mark peer offline after Android Wi-Fi loss failed: {error}"
                            );
                        }
                    }
                }
                Err(error) => log::debug!("load peers after Android Wi-Fi loss failed: {error}"),
            }
            manager.set_channel_status(SyncTarget::Lan, SyncChannelState::Idle, None, false);
            manager.emit_updated();
            log::info!(
                "Android LAN network lost: multicastInterfaces=0 closedLanConnections={} cloudConnectionPreserved=true",
                connections.len(),
            );
        });
    }

    pub(super) fn active_lan_multicast_interfaces_v4(
        &self,
        address: &EndpointAddr,
    ) -> BTreeSet<Ipv4Addr> {
        #[cfg(target_os = "android")]
        {
            let _ = address;
            return self
                .runtime_state
                .android_lan_multicast_interfaces
                .read()
                .expect("Android LAN multicast interfaces poisoned")
                .clone();
        }
        #[cfg(not(target_os = "android"))]
        {
            lan_multicast_interfaces_v4(address)
        }
    }

    pub(super) async fn configure_mdns_multicast(
        &self,
        mdns: &MdnsAddressLookup,
        address: &EndpointAddr,
    ) -> usize {
        let interfaces = self.active_lan_multicast_interfaces_v4(address);
        let interface_count = interfaces.len();
        if interfaces.is_empty() {
            mdns.set_multicast_enabled(false).await;
            mdns.set_multicast_interfaces_v4(interfaces).await;
        } else {
            mdns.set_multicast_interfaces_v4(interfaces).await;
            mdns.set_multicast_enabled(true).await;
        }
        interface_count
    }

    pub(super) fn advance_presence_nonce(&self) {
        self.runtime_state
            .lan_presence_nonce
            .fetch_add(1, Ordering::AcqRel);
    }

    /// Immediately reconnects all paired devices or one selected device.
    pub async fn reconnect_peer(self: &Arc<Self>, device_id: Option<String>) -> Result<()> {
        if !self.host.sync_settings().lan_enabled {
            bail!("局域网同步已关闭");
        }
        self.refresh_lan_routes().await;
        self.run_lan_peer_actors(device_id.as_deref()).await
    }

    /// Sends an explicit reconnect request through each selected peer actor.
    pub(super) async fn run_lan_peer_actors(
        self: &Arc<Self>,
        device_id: Option<&str>,
    ) -> Result<()> {
        let _ = reconcile_lan_peer_actors(self).await?;
        let actors = {
            let actors = self
                .runtime_state
                .lan_peer_actors
                .read()
                .expect("LAN peer actors poisoned");
            match device_id {
                Some(device_id) => vec![actors
                    .get(device_id)
                    .cloned()
                    .context("未找到指定的已配对设备")?],
                None => actors.values().cloned().collect::<Vec<_>>(),
            }
        };
        if actors.is_empty() {
            bail!(ecopaste_core::i18n::commands::label(
                self.host.current_language(),
                ecopaste_core::i18n::commands::Key::SyncNoLanDevice,
            ));
        }

        let mut first_error = None;
        let mut succeeded = false;
        let mut tasks = tokio::task::JoinSet::new();
        for actor in actors {
            tasks.spawn(async move { actor.reconnect().await });
        }
        while let Some(result) = tasks.join_next().await {
            match result.context("LAN reconnect task failed")? {
                Ok(()) => succeeded = true,
                Err(error) => {
                    first_error.get_or_insert(error);
                }
            }
        }
        if succeeded {
            return Ok(());
        }
        match (device_id, first_error) {
            (Some(_), Some(error)) => Err(error),
            (None, Some(_)) => bail!(ecopaste_core::i18n::commands::label(
                self.host.current_language(),
                ecopaste_core::i18n::commands::Key::SyncNoLanDevice,
            )),
            (_, None) => Ok(()),
        }
    }

    #[cfg(target_os = "android")]
    pub(super) async fn refresh_lan_routes(self: &Arc<Self>) {
        let _guard = AndroidLanDiscoveryGuard::acquire(self.host.clone());
        let _ = tokio::time::timeout(
            Duration::from_secs(2),
            self.runtime_state.nearby_wake.notified(),
        )
        .await;
    }

    #[cfg(not(target_os = "android"))]
    pub(super) async fn refresh_lan_routes(self: &Arc<Self>) {
        let settings = self.host.sync_settings();
        if !settings.enabled || !settings.lan_enabled {
            return;
        }
        self.advance_presence_nonce();
        let Ok(endpoint) = self.ensure_endpoint(&settings).await else {
            return;
        };
        endpoint.network_change().await;
        let mdns = self
            .runtime_state
            .endpoint
            .lock()
            .await
            .as_ref()
            .and_then(|runtime| runtime.mdns.clone());
        if let Some(mdns) = mdns {
            self.configure_mdns_multicast(&mdns, &endpoint.addr()).await;
        }
        if let Err(error) = self.update_discovery_metadata(&endpoint, true) {
            log::debug!("refresh desktop LAN discovery metadata failed: {error}");
        }
    }

    pub(super) fn announcement(&self, endpoint: &Endpoint) -> PeerAnnouncement {
        let device = self.device_announcement(endpoint);
        PeerAnnouncement {
            device_id: device.device_id,
            device_name: device.device_name,
            platform: device.platform,
            endpoint_id: device.endpoint_id,
            direct_addresses: device.direct_addresses,
            relay_urls: device.relay_urls,
            last_seen_ms: Utc::now().timestamp_millis(),
        }
    }

    pub(super) fn device_announcement(&self, endpoint: &Endpoint) -> DeviceAnnouncement {
        let identity = self.identity.snapshot();
        self.device_announcement_for(endpoint, &identity.device_id, &identity.device_name)
    }

    pub(super) fn device_announcement_for(
        &self,
        endpoint: &Endpoint,
        device_id: &str,
        device_name: &str,
    ) -> DeviceAnnouncement {
        let address = endpoint.addr();
        DeviceAnnouncement {
            device_id: device_id.to_owned(),
            device_name: device_name.to_owned(),
            platform: std::env::consts::OS.into(),
            endpoint_id: endpoint.id().to_string(),
            direct_addresses: address
                .ip_addrs()
                .filter(|address| is_lan_ip(address.ip()))
                .map(ToString::to_string)
                .collect(),
            relay_urls: Vec::new(),
            app_version: env!("CARGO_PKG_VERSION").to_owned(),
        }
    }

    /// Builds a lock-free local identity announcement for lightweight LAN receipt frames.
    pub(super) fn receipt_device_announcement(&self) -> Result<DeviceAnnouncement> {
        let identity = self.identity.snapshot();
        let endpoint_id = self.identity.secret_key()?.public().to_string();
        Ok(DeviceAnnouncement {
            device_id: identity.device_id,
            device_name: identity.device_name,
            platform: std::env::consts::OS.into(),
            endpoint_id,
            direct_addresses: Vec::new(),
            relay_urls: Vec::new(),
            app_version: env!("CARGO_PKG_VERSION").to_owned(),
        })
    }

    pub(super) fn update_discovery_metadata(
        &self,
        endpoint: &Endpoint,
        lan_enabled: bool,
    ) -> Result<()> {
        let identity = self.identity.snapshot();
        let metadata = match (lan_enabled, identity.group.as_ref()) {
            (true, Some(group)) => Some(DiscoveryMetadata {
                version: JOIN_PROTOCOL_VERSION,
                space_id: discovery_space_id(group)?,
                device_name: identity.device_name.clone(),
                platform: std::env::consts::OS.into(),
                presence_nonce: Some(
                    self.runtime_state
                        .lan_presence_nonce
                        .load(Ordering::Acquire),
                ),
            }),
            _ => None,
        };
        let user_data: Option<UserData> = metadata.map(|value| value.encode()).transpose()?;
        endpoint.set_user_data_for_address_lookup(user_data);
        Ok(())
    }

    pub(super) fn nearby_spaces(&self) -> Vec<NearbySyncSpace> {
        let cutoff = Utc::now() - chrono::Duration::seconds(30);
        let own_endpoint_id = self
            .identity
            .secret_key()
            .ok()
            .map(|key| key.public().to_string());
        let current_space_id = self
            .identity
            .snapshot()
            .group
            .as_ref()
            .and_then(|group| discovery_space_id(group).ok());
        let mut spaces = HashMap::<String, NearbySyncSpace>::new();
        for entry in self
            .runtime_state
            .nearby_devices
            .read()
            .expect("nearby devices poisoned")
            .values()
        {
            if entry.last_seen_at < cutoff
                || own_endpoint_id
                    .as_ref()
                    .is_some_and(|own| own == &entry.address.id.to_string())
            {
                continue;
            }
            let space = spaces
                .entry(entry.metadata.space_id.clone())
                .or_insert_with(|| NearbySyncSpace {
                    space_id: entry.metadata.space_id.clone(),
                    same_group: current_space_id.as_ref() == Some(&entry.metadata.space_id),
                    devices: Vec::new(),
                });
            space.devices.push(NearbySyncDevice {
                device_name: entry.metadata.device_name.clone(),
                platform: entry.metadata.platform.clone(),
                endpoint_id: entry.address.id.to_string(),
                direct_addresses: entry
                    .address
                    .ip_addrs()
                    .filter(|address| is_lan_ip(address.ip()))
                    .map(ToString::to_string)
                    .collect(),
                relay_urls: Vec::new(),
                last_seen_at: entry.last_seen_at.to_rfc3339(),
            });
        }
        let mut values = spaces.into_values().collect::<Vec<_>>();
        values.sort_by(|left, right| left.space_id.cmp(&right.space_id));
        for space in &mut values {
            space
                .devices
                .sort_by(|left, right| left.device_name.cmp(&right.device_name));
        }
        values
    }

    pub(super) fn finish_outgoing_join(&self, request_id: &str, result: Result<JoinResponse>) {
        let mut attempts = self
            .outgoing_join_attempts
            .write()
            .expect("outgoing join attempts poisoned");
        let Some(attempt) = attempts.get_mut(request_id) else {
            return;
        };
        match result {
            Ok(JoinResponse::Approved { .. }) => {
                attempt.state = NearbyJoinState::Approved;
                attempt.last_error = None;
            }
            Ok(JoinResponse::Rejected) => attempt.state = NearbyJoinState::Rejected,
            Ok(JoinResponse::Expired) => attempt.state = NearbyJoinState::Expired,
            Ok(JoinResponse::Error { message }) => {
                attempt.state = NearbyJoinState::Error;
                attempt.last_error = Some(message);
            }
            Err(error) => {
                let message = error.to_string();
                attempt.state = if message.contains("超时") {
                    NearbyJoinState::Expired
                } else {
                    NearbyJoinState::Error
                };
                attempt.last_error = Some(message);
            }
        }
        let updated = attempt.clone();
        drop(attempts);
        match serde_json::to_value(updated) {
            Ok(payload) => self
                .host
                .emit_event_json(JOIN_ATTEMPT_UPDATED_EVENT, payload),
            Err(error) => log::debug!("serialize join attempt update failed: {error}"),
        }
    }
}
