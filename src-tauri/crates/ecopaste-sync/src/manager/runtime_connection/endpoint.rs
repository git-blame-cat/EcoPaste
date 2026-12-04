use super::super::*;

const PREFERRED_SYNC_PORT_BASE: u16 = 24_000;
const PREFERRED_SYNC_PORT_SPAN: u16 = 8_000;

/// Derives a deterministic unprivileged UDP port from this device's EndpointId so restarts
/// preserve cached LAN `ip:port` routes whenever the device remains on the same subnet.
fn preferred_sync_port(endpoint_id: &EndpointId) -> u16 {
    let hash = blake3::hash(endpoint_id.as_bytes());
    let bytes = hash.as_bytes();
    let value = u16::from_be_bytes([bytes[0], bytes[1]]);
    PREFERRED_SYNC_PORT_BASE + (value % PREFERRED_SYNC_PORT_SPAN)
}

async fn bind_sync_endpoint(
    secret_key: iroh::SecretKey,
    relay_mode: RelayMode,
    settings: &SyncSettings,
    mdns: Option<&MdnsAddressLookup>,
    port: u16,
) -> Result<Endpoint> {
    let mut builder = Endpoint::builder(presets::Minimal)
        .transport_config(sync_transport_config(false))
        .clear_ip_transports()
        .bind_addr((Ipv4Addr::UNSPECIFIED, port))
        .context("configure IPv4-only Iroh sync endpoint")?
        .secret_key(secret_key)
        .relay_mode(relay_mode);
    if settings.cloud_enabled && settings.cloud_relay_mode == CloudRelayMode::Public {
        if let Ok(target) = settings.server_endpoint_id.trim().parse() {
            builder = builder.address_lookup(CloudPkarrResolverBuilder { target });
        }
    }
    if let Some(mdns) = mdns {
        builder = builder.address_lookup(mdns.clone());
    }
    builder
        .bind()
        .await
        .context("failed to bind Iroh sync endpoint")
}

impl SyncManager {
    /// Starts one Iroh endpoint with target-scoped discovery and the configured cloud Relay mode.
    pub(in crate::manager) async fn ensure_endpoint(
        self: &Arc<Self>,
        settings: &SyncSettings,
    ) -> Result<Endpoint> {
        if self.is_storage_suspended() {
            bail!("同步存储切换中，请稍后再试");
        }
        let relay_token = self.identity.cloud_relay_auth_token();
        let config = endpoint_runtime_config(settings, relay_token.as_deref());
        let relay_mode = cloud_relay_mode(settings, relay_token.as_deref())?;
        let secret_key = self.identity.secret_key()?;
        let mut runtime = self.runtime_state.endpoint.lock().await;
        if self.is_storage_suspended() {
            bail!("同步存储切换中，请稍后再试");
        }
        if let Some(runtime) = runtime.as_ref() {
            if runtime.config == config {
                self.update_discovery_metadata(&runtime.endpoint, settings.lan_enabled)?;
                return Ok(runtime.endpoint.clone());
            }
        }
        let mdns = if settings.lan_enabled {
            let builder = MdnsAddressLookup::builder()
                .service_name("ecopaste-v1")
                .addr_filter(ipv4_direct_addr_filter());
            #[cfg(target_os = "android")]
            let builder = {
                let interfaces = self
                    .runtime_state
                    .android_lan_multicast_interfaces
                    .read()
                    .expect("Android LAN multicast interfaces poisoned")
                    .clone();
                builder
                    .multicast_enabled(!interfaces.is_empty())
                    .multicast_interfaces_v4(interfaces)
            };
            match builder.build(secret_key.public()) {
                Ok(mdns) => Some(mdns),
                Err(error) => {
                    log::warn!("LAN discovery is unavailable: {error}");
                    None
                }
            }
        } else {
            None
        };
        if let Some(previous) = runtime.take() {
            previous
                .router
                .shutdown()
                .await
                .context("failed to restart Iroh sync endpoint")?;
        }
        self.clear_connection_caches();
        *self
            .runtime_state
            .cloud_path
            .write()
            .expect("cloud connection route poisoned") = ConnectionRoute::default();
        let preferred_port = preferred_sync_port(&secret_key.public());
        let endpoint = match bind_sync_endpoint(
            secret_key.clone(),
            relay_mode.clone(),
            settings,
            mdns.as_ref(),
            preferred_port,
        )
        .await
        {
            Ok(endpoint) => endpoint,
            Err(error) => {
                log::warn!(
                    "preferred sync UDP port {preferred_port} unavailable, falling back to ephemeral port: {error:#}"
                );
                bind_sync_endpoint(secret_key, relay_mode, settings, mdns.as_ref(), 0).await?
            }
        };
        // Android immediately supplies its current Wi-Fi route through the native network
        // callback. Desktop platforms need one initial refresh before mDNS can publish an
        // address instead of only browsing for peers.
        #[cfg(not(target_os = "android"))]
        endpoint.network_change().await;
        log::info!(
            "Iroh sync endpoint bound IPv4-only: sockets={:?}",
            endpoint.bound_sockets()
        );
        if let Some(mdns) = mdns.as_ref() {
            self.configure_mdns_multicast(mdns, &endpoint.addr()).await;
        }
        self.update_discovery_metadata(&endpoint, settings.lan_enabled)?;
        let router = Router::builder(endpoint.clone())
            .accept(
                ALPN,
                PeerService {
                    manager: Arc::downgrade(self),
                },
            )
            .accept(
                JOIN_ALPN,
                JoinService {
                    manager: Arc::downgrade(self),
                },
            )
            .spawn();
        spawn_endpoint_watchers(Arc::downgrade(self), &endpoint, mdns.clone());
        *runtime = Some(EndpointRuntime {
            endpoint: endpoint.clone(),
            router,
            config,
            mdns,
        });
        Ok(endpoint)
    }

    /// Releases sockets, relay connections and the protocol router while sync is disabled.
    pub(in crate::manager) async fn stop_runtime(&self) -> Result<()> {
        if self.pairing_sessions.load(Ordering::Acquire) > 0 {
            return Ok(());
        }
        let runtime = self.runtime_state.endpoint.lock().await.take();
        if let Some(runtime) = runtime {
            runtime
                .router
                .shutdown()
                .await
                .context("failed to stop Iroh sync endpoint")?;
        }
        self.clear_connection_caches();
        *self
            .runtime_state
            .cloud_path
            .write()
            .expect("cloud connection route poisoned") = ConnectionRoute::default();
        Ok(())
    }
}
