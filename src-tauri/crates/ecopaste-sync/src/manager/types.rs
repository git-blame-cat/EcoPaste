use super::*;

/// Applies transfer flow-control windows and keep-alive intervals.
pub(super) fn sync_transport_config(cloud: bool) -> QuicTransportConfig {
    let (stream_receive_window, send_window, keep_alive) = if cloud {
        (
            CLOUD_STREAM_RECEIVE_WINDOW_BYTES,
            CLOUD_SEND_WINDOW_BYTES,
            CLOUD_PATH_KEEP_ALIVE_INTERVAL,
        )
    } else {
        (
            LAN_STREAM_RECEIVE_WINDOW_BYTES,
            LAN_SEND_WINDOW_BYTES,
            LAN_PATH_KEEP_ALIVE_INTERVAL,
        )
    };
    let mut builder = QuicTransportConfig::builder()
        .stream_receive_window(iroh::endpoint::VarInt::from_u32(stream_receive_window))
        .send_window(send_window)
        .keep_alive_interval(keep_alive);
    if cloud {
        // Iroh caps path-level keep-alive at 5s; only Cloud paths need it for NAT traversal.
        builder = builder.default_path_keep_alive_interval(CLOUD_PATH_KEEP_ALIVE_INTERVAL);
    }
    builder.build()
}

#[cfg(not(target_os = "android"))]
pub(super) async fn external_download_target_available(
    _host: &Arc<dyn SyncHost>,
    target: &repository::ExternalDownloadTarget,
) -> bool {
    if target.destination_kind != "path" {
        return false;
    }
    let Ok(metadata) = tokio::fs::metadata(&target.destination).await else {
        return false;
    };
    if target.is_directory {
        metadata.is_dir()
    } else {
        metadata.is_file() && metadata.len() == target.expected_size
    }
}

#[cfg(target_os = "android")]
pub(super) async fn external_download_target_available(
    host: &Arc<dyn SyncHost>,
    target: &repository::ExternalDownloadTarget,
) -> bool {
    if target.destination_kind != "uri" {
        return false;
    }
    let host = host.clone();
    let destination = target.destination.clone();
    let expected_size = target.expected_size;
    let is_directory = target.is_directory;
    tokio::task::spawn_blocking(move || {
        host.is_android_remote_download_document_available(
            &destination,
            expected_size,
            is_directory,
        )
        .unwrap_or(false)
    })
    .await
    .unwrap_or(false)
}

#[derive(Clone)]
pub(super) struct NearbyDeviceEntry {
    pub(super) metadata: DiscoveryMetadata,
    pub(super) address: EndpointAddr,
    pub(super) last_seen_at: chrono::DateTime<Utc>,
}

pub(super) enum PendingMdnsEvent {
    Discovered {
        endpoint_id: String,
        metadata: Option<DiscoveryMetadata>,
        address: EndpointAddr,
    },
    Expired {
        endpoint_id: String,
    },
}

pub(super) struct PendingIncomingJoinRequest {
    pub(super) public: IncomingJoinRequest,
    pub(super) responder: oneshot::Sender<JoinResponse>,
}

pub(super) struct PairingInvitation {
    pub(super) secret_hash: [u8; 32],
    pub(super) expires_at_ms: i64,
}

pub(super) struct EndpointRuntime {
    pub(super) endpoint: Endpoint,
    pub(super) router: Router,
    pub(super) config: EndpointRuntimeConfig,
    pub(super) mdns: Option<MdnsAddressLookup>,
}

#[derive(Clone, Debug)]
pub(super) struct CloudSessionState {
    pub(super) connection_id: usize,
    pub(super) group_id: String,
}

#[derive(Debug, Clone)]
pub(super) enum SyncConnectionTarget {
    Cloud,
    Peer {
        device_id: String,
        delivery_target: String,
    },
}

impl SyncConnectionTarget {
    pub(super) fn peer(device_id: String) -> Self {
        Self::Peer {
            delivery_target: format!("peer:{device_id}"),
            device_id,
        }
    }

    pub(super) fn is_cloud(&self) -> bool {
        matches!(self, Self::Cloud)
    }

    pub(super) fn delivery_target(&self) -> &str {
        match self {
            Self::Cloud => CLOUD_TARGET,
            Self::Peer {
                delivery_target, ..
            } => delivery_target,
        }
    }

    pub(super) fn peer_device_id(&self) -> Option<&str> {
        match self {
            Self::Cloud => None,
            Self::Peer { device_id, .. } => Some(device_id),
        }
    }
}

pub(super) enum LanPeerSignal {
    WorkQueued,
    RetryElapsed,
    RouteAvailable { changed: bool },
    ConnectionReady,
    ConnectionClosed,
    ManualReconnect(oneshot::Sender<std::result::Result<(), String>>),
    Stop,
}

pub(super) struct LanPeerActor {
    signals: mpsc::UnboundedSender<LanPeerSignal>,
}

impl LanPeerActor {
    pub(super) fn new() -> (Self, mpsc::UnboundedReceiver<LanPeerSignal>) {
        let (signals, receiver) = mpsc::unbounded_channel();
        (Self { signals }, receiver)
    }

    pub(super) fn queue_work(&self) {
        let _ = self.signals.send(LanPeerSignal::WorkQueued);
    }

    pub(super) fn route_available(&self, changed: bool) {
        let _ = self.signals.send(LanPeerSignal::RouteAvailable { changed });
    }

    pub(super) fn connection_ready(&self) {
        let _ = self.signals.send(LanPeerSignal::ConnectionReady);
    }

    pub(super) fn connection_closed(&self) {
        let _ = self.signals.send(LanPeerSignal::ConnectionClosed);
    }

    pub(super) async fn reconnect(&self) -> Result<()> {
        let (reply, response) = oneshot::channel();
        if self
            .signals
            .send(LanPeerSignal::ManualReconnect(reply))
            .is_err()
        {
            bail!("局域网同步任务已停止");
        }
        match response.await.context("wait for LAN peer reconnect")? {
            Ok(()) => Ok(()),
            Err(message) => bail!(message),
        }
    }

    pub(super) fn stop(&self) {
        let _ = self.signals.send(LanPeerSignal::Stop);
    }
}

#[derive(Clone)]
pub(super) enum LanPeerSyncOutcome {
    Succeeded,
    ConnectionFailed(String),
    TransferFailed(String),
}

pub(super) struct SyncConnectionOutcome {
    pub(super) has_more: bool,
}

#[derive(Clone)]
pub(super) struct SyncCycleContext {
    pub(super) target: SyncTarget,
    pub(super) settings: SyncSettings,
    pub(super) device_id: String,
    pub(super) device: DeviceAnnouncement,
    pub(super) group: GroupSecrets,
    pub(super) endpoint: Endpoint,
    pub(super) pool: SqlitePool,
}

#[derive(Debug, Clone, Copy)]
pub(super) enum CloudAttemptPhase {
    OpenStream,
    WriteRequest,
    ReadResponseHeader,
    ReadResponseBody,
}

impl CloudAttemptPhase {
    fn label(self, language: Language) -> &'static str {
        use ecopaste_core::i18n::sync::Key;

        let key = match self {
            Self::OpenStream => Key::OpenStream,
            Self::WriteRequest => Key::SendRequest,
            Self::ReadResponseHeader => Key::WaitForResponse,
            Self::ReadResponseBody => Key::ReadResponse,
        };
        ecopaste_core::i18n::sync::label(language, key)
    }
}

#[derive(Debug)]
pub(super) struct CloudAttemptTimeout {
    pub(super) phase: CloudAttemptPhase,
    pub(super) language: Language,
}

impl std::fmt::Display for CloudAttemptTimeout {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.phase.label(self.language))
    }
}

impl std::error::Error for CloudAttemptTimeout {}

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub(super) struct RemoteSyncError {
    pub(super) code: ErrorCode,
    pub(super) message: String,
}

#[derive(Debug)]
pub(super) struct RemoteBlobUnavailable;

impl std::fmt::Display for RemoteBlobUnavailable {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("远端文件内容暂不可用，请稍后重试")
    }
}

impl std::error::Error for RemoteBlobUnavailable {}

#[derive(Debug)]
pub(super) struct RemoteBlobTransportFailure {
    pub(super) message: String,
    pub(super) unavailable: bool,
    pub(super) timed_out: bool,
}

impl RemoteBlobTransportFailure {
    pub(super) fn from_error(error: anyhow::Error) -> Self {
        Self {
            unavailable: error.downcast_ref::<RemoteBlobUnavailable>().is_some(),
            timed_out: is_cloud_data_timeout(&error),
            message: format!("{error:#}"),
        }
    }
}

impl std::fmt::Display for RemoteBlobTransportFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for RemoteBlobTransportFailure {}

pub(super) fn conclude_remote_blob_failure(
    error: anyhow::Error,
    only_unavailable: bool,
) -> anyhow::Error {
    if only_unavailable
        && error
            .downcast_ref::<RemoteBlobTransportFailure>()
            .is_some_and(|failure| failure.unavailable)
    {
        return RemoteBlobUnavailable.into();
    }
    error
}

/// Notifies a deferred cleanup after a shared transport lease is actually released.
pub(super) struct SyncReadGuard<'a> {
    pub(super) guard: Option<tokio::sync::RwLockReadGuard<'a, ()>>,
    pub(super) runtime: &'a RuntimeCoordinator,
}

impl Drop for SyncReadGuard<'_> {
    fn drop(&mut self) {
        drop(self.guard.take());
        notify_cleanup_ready(self.runtime);
    }
}

pub(super) struct CleanupWakeGuard<'a>(pub(super) &'a RuntimeCoordinator);

impl Drop for CleanupWakeGuard<'_> {
    fn drop(&mut self) {
        notify_cleanup_ready(self.0);
    }
}

pub(super) fn notify_cleanup_ready(runtime: &RuntimeCoordinator) {
    runtime.cleanup_ready.notify_one();
}

pub(super) struct SyncQuiescenceLocks<'a> {
    pub(super) _cloud_guard: tokio::sync::MutexGuard<'a, ()>,
    pub(super) _lan_guard: tokio::sync::RwLockWriteGuard<'a, ()>,
    pub(super) _maintenance_guard: tokio::sync::MutexGuard<'a, ()>,
    pub(super) _enqueue_guard: super::super::delivery::EnqueueLocks<'a>,
    pub(super) _apply_guard: tokio::sync::MutexGuard<'a, ()>,
}

/// Suspends active synchronization workers while database or cache storage changes.
pub struct SyncStorageSuspension<'a> {
    pub(super) manager: &'a SyncManager,
    pub(super) suspended_runtime: bool,
    pub(super) locks: Option<SyncQuiescenceLocks<'a>>,
}

impl Drop for SyncStorageSuspension<'_> {
    fn drop(&mut self) {
        drop(self.locks.take());
        if self.suspended_runtime {
            self.manager
                .runtime_state
                .storage_suspended
                .send_replace(false);
        }
        notify_cleanup_ready(&self.manager.runtime_state);
        if self.suspended_runtime {
            self.manager.wake();
        }
    }
}

pub(super) struct MaterializationRun {
    pub(super) processed: usize,
    pub(super) hit_limit: bool,
    pub(super) staging: TaskStagingCleanup,
}

pub(super) struct ContentMaterializationContext<'a> {
    pub(super) settings: &'a SyncSettings,
    pub(super) device_id: &'a str,
    pub(super) group: &'a GroupSecrets,
    pub(super) preparation_target: Option<&'a PreparationTarget>,
}

pub(super) enum ContentMaterialization {
    Completed,
    Stored {
        staging: TaskStagingCleanup,
        has_attachments: bool,
    },
}

pub(super) type RemoteDownloadDestination = SyncRemoteDownloadDestination;

pub(super) struct RemoteDownloadRequest<'a> {
    pub(super) content_device_id: &'a str,
    pub(super) sync_key: &'a str,
    pub(super) group: &'a GroupSecrets,
    pub(super) manifests: &'a [BlobManifest],
    pub(super) destination: RemoteDownloadDestination,
    pub(super) route: super::super::progress::TransferRoute,
}

#[derive(Clone, Copy)]
pub(super) struct RemoteBlobTransferContext<'a> {
    pub(super) connection: &'a Connection,
    pub(super) group: &'a GroupSecrets,
    pub(super) key: &'a [u8; 32],
    pub(super) item_sync_key: Option<&'a str>,
    pub(super) completed_bytes: u64,
    pub(super) handle: &'a super::super::progress::TransferHandle,
    pub(super) transferred: &'a AtomicU64,
}

#[derive(Debug)]
pub(super) struct LanAttemptTimeout;

impl std::fmt::Display for LanAttemptTimeout {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("LAN attempt timed out")
    }
}

impl std::error::Error for LanAttemptTimeout {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct EndpointRuntimeConfig {
    pub(super) lan_enabled: bool,
    pub(super) cloud_enabled: bool,
    pub(super) cloud_relay_mode: CloudRelayMode,
    pub(super) server_endpoint_id: String,
    pub(super) server_direct_addresses: Vec<String>,
    pub(super) server_relay_urls: Vec<String>,
    pub(super) relay_token_hash: Option<String>,
}

#[derive(Clone, Default)]
pub(super) struct ConnectionRoute {
    pub(super) address: Option<String>,
    pub(super) transport: Option<String>,
}

#[derive(Debug)]
pub(super) struct CloudPkarrResolverBuilder {
    pub(super) target: EndpointId,
}

impl AddressLookupBuilder for CloudPkarrResolverBuilder {
    fn into_address_lookup(
        self,
        endpoint: &Endpoint,
    ) -> std::result::Result<impl AddressLookup, AddressLookupBuilderError> {
        let inner = AddressLookupBuilder::into_address_lookup(PkarrResolver::n0_dns(), endpoint)?;
        Ok(CloudPkarrResolver {
            target: self.target,
            inner,
        })
    }
}

#[derive(Debug)]
pub(super) struct CloudPkarrResolver<T> {
    target: EndpointId,
    inner: T,
}

impl<T: AddressLookup> AddressLookup for CloudPkarrResolver<T> {
    fn resolve(
        &self,
        endpoint_id: EndpointId,
    ) -> Option<BoxStream<std::result::Result<AddressLookupItem, AddressLookupError>>> {
        (endpoint_id == self.target)
            .then(|| self.inner.resolve(endpoint_id))
            .flatten()
    }
}

#[cfg(target_os = "android")]
pub(super) struct AndroidLanDiscoveryGuard {
    host: Arc<dyn SyncHost>,
}

#[cfg(target_os = "android")]
impl AndroidLanDiscoveryGuard {
    pub(super) fn acquire(host: Arc<dyn SyncHost>) -> Self {
        host.set_lan_discovery_enabled(true);
        Self { host }
    }
}

#[cfg(target_os = "android")]
impl Drop for AndroidLanDiscoveryGuard {
    fn drop(&mut self) {
        self.host.set_lan_discovery_enabled(false);
    }
}

/// Tracks an in-flight `GetBlob` serve for a peer catch-up session and guarantees decrement on drop.
pub(super) struct PeerCatchupBlobGuard<'a> {
    pub(super) manager: &'a SyncManager,
    pub(super) device_id: String,
    pub(super) device_name: String,
    pub(super) finished: bool,
}

impl PeerCatchupBlobGuard<'_> {
    /// Marks the served blob complete and updates catch-up counters before the caller emits status.
    pub(super) fn finish(mut self, attachment_completed: bool) {
        self.finished = true;
        self.release(attachment_completed);
    }

    fn release(&self, attachment_completed: bool) {
        let now = Instant::now();
        let mut sessions = self
            .manager
            .runtime_state
            .serving_catchup_sessions
            .write()
            .expect("serving catchup sessions poisoned");
        if let Some(entry) = sessions.get_mut(&self.device_id) {
            entry.device_name = self.device_name.clone();
            entry.in_flight_blobs = entry.in_flight_blobs.saturating_sub(1);
            if attachment_completed {
                entry.served_attachments = entry.served_attachments.saturating_add(1);
            }
            entry.last_activity = now;
        }
    }
}

impl Drop for PeerCatchupBlobGuard<'_> {
    fn drop(&mut self) {
        if !self.finished {
            self.release(false);
            self.manager.emit_updated();
        }
    }
}

/// Builds the one-time invitation route; unlike LAN synchronization it may use a configured Relay.
pub(super) fn pairing_endpoint_addr(code: &PairingCode) -> Result<EndpointAddr> {
    let endpoint_id: EndpointId = code
        .inviter
        .endpoint_id
        .trim()
        .parse()
        .context("配对码中的设备身份无效")?;
    let mut addresses = Vec::new();
    for direct in &code.inviter.direct_addresses {
        let address: SocketAddr = direct.parse().context("配对码中的直连地址无效")?;
        if address.is_ipv4() {
            addresses.push(TransportAddr::Ip(address));
        }
    }
    for relay in &code.inviter.relay_urls {
        addresses.push(TransportAddr::Relay(
            relay.parse().context("配对码中的 Relay 地址无效")?,
        ));
    }
    if addresses.is_empty() {
        bail!("配对码中的设备当前没有可用连接地址");
    }
    Ok(EndpointAddr::from_parts(endpoint_id, addresses))
}

pub(super) fn endpoint_runtime_config(
    settings: &SyncSettings,
    relay_token: Option<&str>,
) -> EndpointRuntimeConfig {
    EndpointRuntimeConfig {
        lan_enabled: settings.lan_enabled,
        cloud_enabled: settings.cloud_enabled,
        cloud_relay_mode: settings.cloud_relay_mode,
        server_endpoint_id: settings.server_endpoint_id.trim().to_owned(),
        server_direct_addresses: settings
            .server_direct_addresses
            .iter()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
            .collect(),
        server_relay_urls: settings
            .server_relay_urls
            .iter()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
            .collect(),
        relay_token_hash: relay_token
            .map(|value| blake3::hash(value.as_bytes()).to_hex().to_string()),
    }
}

pub(super) fn cloud_relay_mode(settings: &SyncSettings, token: Option<&str>) -> Result<RelayMode> {
    if !settings.cloud_enabled || settings.cloud_relay_mode == CloudRelayMode::Off {
        return Ok(RelayMode::Disabled);
    }
    if settings.cloud_relay_mode == CloudRelayMode::Public {
        return Ok(RelayMode::Default);
    }

    let relay_urls = settings
        .server_relay_urls
        .iter()
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
        .map(|value| value.parse::<RelayUrl>().context("invalid Iroh relay URL"))
        .collect::<Result<Vec<_>>>()?;
    if relay_urls.is_empty() {
        bail!("自定义 Relay 模式至少需要一个 Relay 地址");
    }
    let relay_map = RelayMap::from_iter(relay_urls);
    let relay_map = token
        .filter(|value| !value.is_empty())
        .map(|value| relay_map.clone().with_auth_token(value))
        .unwrap_or(relay_map);
    Ok(RelayMode::Custom(relay_map))
}
