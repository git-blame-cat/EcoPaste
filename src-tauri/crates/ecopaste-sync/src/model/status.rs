use ecopaste_sync_protocol::PeerAnnouncement;
use serde::{Deserialize, Serialize};

use ecopaste_core::settings::CloudRelayMode;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncBackfillProgress {
    pub completed: u64,
    pub total: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncInboundCatchupSources {
    pub cloud: bool,
    pub peers: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncInboundCatchupProgress {
    pub metadata_completed: u64,
    pub metadata_total: u64,
    pub metadata_sources: SyncInboundCatchupSources,
    pub attachment_completed: u64,
    pub attachment_total: u64,
    pub attachment_sources: SyncInboundCatchupSources,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncPeerCatchupStatus {
    pub device_id: String,
    pub device_name: String,
    pub served_items: u64,
    pub remaining_items: u64,
    pub served_attachments: u64,
    pub active_transfers: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncStatus {
    pub enabled: bool,
    pub lan_enabled: bool,
    pub cloud_enabled: bool,
    pub cloud_relay_mode: CloudRelayMode,
    pub cloud_relay_auth_configured: bool,
    pub paired: bool,
    pub device_id: String,
    pub device_name: String,
    pub group_id: Option<String>,
    pub endpoint_id: String,
    pub cloud_endpoint_id: String,
    pub cloud_direct_addresses: Vec<String>,
    pub cloud_relay_urls: Vec<String>,
    pub pending_events: u64,
    pub pending_manual_items: u64,
    pub peer_count: u64,
    pub last_success_at: Option<String>,
    pub lan: SyncChannelStatus,
    pub cloud: SyncChannelStatus,
    pub cloud_watch: SyncChannelStatus,
    pub cloud_connected_address: Option<String>,
    pub cloud_transport: Option<String>,
    pub cloud_server_version: Option<String>,
    pub backfill: Option<SyncBackfillProgress>,
    pub inbound_catchup: Option<SyncInboundCatchupProgress>,
    pub serving_catchups: Vec<SyncPeerCatchupStatus>,
    pub peers: Vec<SyncPeerStatus>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SyncChannelState {
    Disabled,
    Idle,
    Connecting,
    Online,
    Degraded,
    Error,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncChannelStatus {
    pub state: SyncChannelState,
    pub last_attempt_at: Option<String>,
    pub last_success_at: Option<String>,
    pub last_error: Option<String>,
    pub next_retry_at: Option<String>,
}

impl SyncChannelStatus {
    pub fn new(state: SyncChannelState) -> Self {
        Self {
            state,
            last_attempt_at: None,
            last_success_at: None,
            last_error: None,
            next_retry_at: None,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncPeerStatus {
    pub device_id: String,
    pub device_name: String,
    pub platform: String,
    pub endpoint_id: String,
    pub direct_addresses: Vec<String>,
    pub relay_urls: Vec<String>,
    pub state: SyncChannelState,
    pub connected_address: Option<String>,
    pub transport: Option<String>,
    pub last_seen_at: Option<String>,
    pub last_attempt_at: Option<String>,
    pub last_success_at: Option<String>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SyncTarget {
    Lan,
    Cloud,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SyncItemOrigin {
    Local,
    Remote,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SyncContentAvailability {
    None,
    MetadataOnly,
    Partial,
    Complete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SyncLocalContentState {
    Managed,
    External,
    ExternalMissing,
    Missing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SyncItemActivity {
    Idle,
    Queued,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SyncItemAction {
    None,
    Upload,
    Download,
    Retry,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncItemChannelStatus {
    pub availability: SyncContentAvailability,
    pub activity: SyncItemActivity,
    pub action: SyncItemAction,
    pub delivered_targets: u64,
    pub content_targets: u64,
    pub total_targets: u64,
    pub last_error: Option<String>,
}

impl SyncItemChannelStatus {
    pub fn idle() -> Self {
        Self {
            availability: SyncContentAvailability::None,
            activity: SyncItemActivity::Idle,
            action: SyncItemAction::None,
            delivered_targets: 0,
            content_targets: 0,
            total_targets: 0,
            last_error: None,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncItemStatus {
    pub item_id: String,
    pub origin: SyncItemOrigin,
    pub local_state: SyncLocalContentState,
    pub lan: SyncItemChannelStatus,
    pub cloud: SyncItemChannelStatus,
}

impl SyncItemStatus {
    pub fn idle(item_id: String) -> Self {
        let idle = SyncItemChannelStatus::idle();
        Self {
            item_id,
            origin: SyncItemOrigin::Local,
            local_state: SyncLocalContentState::Managed,
            lan: idle.clone(),
            cloud: idle,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudRecord {
    pub cursor: u64,
    pub event_id: String,
    pub device_name: String,
    pub kind: String,
    pub preview: String,
    pub image_path: Option<String>,
    pub file_count: u32,
    pub total_size: u64,
    pub created_at: String,
    pub is_sensitive: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudRecordPage {
    pub records: Vec<CloudRecord>,
    pub next_before_cursor: Option<u64>,
    pub total: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudDeviceStatus {
    pub device_id: String,
    pub device_name: String,
    pub platform: String,
    pub app_version: String,
    pub online: bool,
    pub current: bool,
    pub last_seen_at: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudHubStatus {
    pub used_bytes: u64,
    pub max_bytes: u64,
    pub event_count: u64,
    pub blob_count: u64,
    pub oldest_event_at: Option<String>,
    pub retention_days: u32,
    pub max_events: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudDeviceDirectory {
    pub devices: Vec<CloudDeviceStatus>,
    pub hub_status: Option<CloudHubStatus>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncPairingPreview {
    pub inviter_device_name: String,
    pub same_group: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NearbySyncDevice {
    pub device_name: String,
    pub platform: String,
    pub endpoint_id: String,
    pub direct_addresses: Vec<String>,
    pub relay_urls: Vec<String>,
    pub last_seen_at: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NearbySyncSpace {
    pub space_id: String,
    pub same_group: bool,
    pub devices: Vec<NearbySyncDevice>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum NearbyJoinState {
    Pending,
    Approved,
    Rejected,
    Expired,
    Error,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NearbyJoinAttempt {
    pub request_id: String,
    pub target_device_name: String,
    pub comparison_code: String,
    pub state: NearbyJoinState,
    pub expires_at: String,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IncomingJoinRequest {
    pub request_id: String,
    pub device_id: String,
    pub device_name: String,
    pub platform: String,
    pub endpoint_id: String,
    pub comparison_code: String,
    pub previously_removed: bool,
    pub expires_at: String,
}

#[derive(Debug, Clone)]
pub struct SyncPeer {
    pub announcement: PeerAnnouncement,
}
