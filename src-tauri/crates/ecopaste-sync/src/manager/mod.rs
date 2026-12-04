mod blob_transfer;
mod cloud_sync;
mod diagnostics;
mod event_model;
mod inbound;
mod lan_discovery;
mod lifecycle;
mod outbound;
mod outbound_delivery;
mod pairing_service;
mod protocol_handlers;
mod protocol_io;
mod remote_download;
mod runtime;
mod runtime_connection;
mod runtime_state;
mod runtime_workers;
mod source_assets;
mod transport;
mod types;

use self::blob_transfer::*;
use self::diagnostics::*;
use self::event_model::*;
use self::lifecycle::*;
use self::protocol_handlers::{JoinService, PeerService};
use self::protocol_io::*;
use self::runtime_state::RuntimeCoordinator;
use self::runtime_workers::*;
use self::transport::*;
use self::types::*;
use super::activity::SyncActivityGuard;

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        Arc, Mutex as StdMutex, RwLock, Weak,
    },
    time::{Duration, Instant},
};

use anyhow::{bail, Context, Result};
use chrono::{TimeZone, Utc};
use ecopaste_sync_protocol::transfer::{self as multipart, PartPeer, TransferLimits, Transfers};
use ecopaste_sync_protocol::{
    limit_sync_request, read_frame, write_frame, DeviceAnnouncement, ErrorCode, FrameError,
    PeerAnnouncement, RemovedDevice, Request, Response, ALPN, MAX_FRAME_BYTES, MAX_ITEMS_PER_BATCH,
    PROTOCOL_VERSION,
};
use iroh::{
    address_lookup::{
        AddrFilter, AddressLookup, AddressLookupBuilder, AddressLookupBuilderError,
        Error as AddressLookupError, Item as AddressLookupItem, PkarrResolver, UserData,
    },
    endpoint::{presets, ConnectOptions, Connection, QuicTransportConfig, RecvStream, SendStream},
    protocol::{AcceptError, ProtocolHandler, Router},
    Endpoint, EndpointAddr, EndpointId, RelayMap, RelayMode, RelayUrl, TransportAddr, Watcher,
};
use iroh_mdns_address_lookup::{DiscoveryEvent, MdnsAddressLookup};
use n0_future::{boxed::BoxStream, StreamExt};
use rand::RngCore;
use sqlx::SqlitePool;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::{
        mpsc, oneshot, watch, Mutex, Notify, OwnedSemaphorePermit, RwLock as AsyncRwLock, Semaphore,
    },
};
use uuid::Uuid;

use ecopaste_core::{
    core::storage_policy::{
        history_target_bytes, retention_cutoff, CleanupStats, CleanupTrigger, MAX_APP_ICON_BYTES,
    },
    db::{
        self,
        models::{ClipboardApp, ClipboardItem, ClipboardKind, ClipboardSubKind, Platform},
    },
    settings::{CloudRelayMode, Language, SyncSettings},
};

use super::{
    crypto,
    delivery::{
        DeliveryCancel, DeliveryCoordinator, OutgoingStagingLease, PreparationCommitGuard,
        PreparationProgress, PreparationTarget, TaskStagingCleanup, UploadTransferStart,
    },
    delivery_plan::{permits_automatic_file_upload, should_defer_remote_file_download},
    host::{
        SyncClipboardObservation, SyncFileEntryFingerprint, SyncHost, SyncRemoteDownloadDestination,
    },
    identity::{
        is_lan_ip, peer_endpoint_addr, server_endpoint_addr, server_is_configured, GroupSecrets,
        IdentityStore, PairingCode,
    },
    model::{
        BlobManifest, BlobRole, CloudDeviceDirectory, CloudDeviceStatus, CloudHubStatus,
        CloudRecord, CloudRecordPage, FieldVersion, IncomingJoinRequest, NearbyJoinAttempt,
        NearbyJoinState, NearbySyncDevice, NearbySyncSpace, OutgoingBlobSource, SourceAppRef,
        SourceIconRef, StoredBlob, StoredContentObject, SyncChannelState, SyncChannelStatus,
        SyncContentAvailability, SyncInboundCatchupProgress, SyncInboundCatchupSources,
        SyncItemStatus, SyncLocalContentState, SyncPairingPreview, SyncPeer, SyncPeerCatchupStatus,
        SyncStatus, SyncTarget, SyncedClipboardItem, SyncedItemSnapshot,
    },
    pairing::{
        comparison_code, discovery_space_id, DiscoveryMetadata, JoinAcknowledgement,
        JoinCompletion, JoinRequest, JoinResponse, PairingBootstrap, JOIN_ALPN,
        JOIN_PROTOCOL_VERSION, JOIN_TIMEOUT_SECS, PAIRING_INVITATION_TTL_SECS,
    },
    repository,
};

const CLOUD_TARGET: &str = "cloud";
const JOIN_REQUESTED_EVENT: &str = ecopaste_core::core::events::SYNC_JOIN_REQUESTED;
const JOIN_ATTEMPT_UPDATED_EVENT: &str = ecopaste_core::core::events::SYNC_JOIN_ATTEMPT_UPDATED;
const NEARBY_DISCOVERY_TIMEOUT: Duration = Duration::from_secs(8);
const JOIN_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(8);
const JOIN_COMMIT_TIMEOUT: Duration = Duration::from_secs(20);
const LAN_EVENT_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const LAN_PATH_SELECTION_TIMEOUT: Duration = Duration::from_secs(2);
const LAN_CONTROL_REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const CLOUD_CONTROL_REQUEST_TIMEOUT: Duration = Duration::from_secs(4);
const CLOUD_CONTROL_REQUEST_IDLE_TIMEOUT: Duration = Duration::from_secs(10);
const CLOUD_RECORD_REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const CLOUD_WATCH_RESPONSE_TIMEOUT: Duration = Duration::from_secs(90);
const MAX_SYNC_BATCHES_PER_CONNECTION: usize = 8;
const MAX_CONCURRENT_BLOB_TRANSFERS: usize = 3;
const FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(10);
const BLOB_IDLE_TIMEOUT: Duration = Duration::from_secs(60);
const CLOUD_UPLOAD_IDLE_TIMEOUT: Duration = Duration::from_secs(6);
const CLOUD_UPLOAD_PROBE_TIMEOUT: Duration = Duration::from_secs(1);
const CLOUD_DATA_IDLE_REUSE_TTL: Duration = Duration::from_secs(30);
const CLOUD_RECORD_CACHE_DIR: &str = "cloud-records";
pub const SYNC_STAGING_DIR: &str = "sync-staging";
pub const LEGACY_SYNC_BLOB_DIR: &str = "sync-blobs";
const MAX_SOURCE_ICON_UPLOADS_PER_BATCH: u16 = 64;
const LOCAL_SYNC_GC_BATCH_SIZE: u32 = 500;
const CLOUD_PATH_KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(2);
const LAN_PATH_KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(10);
const CLOUD_STREAM_RECEIVE_WINDOW_BYTES: u32 = 2 * 1024 * 1024;
const CLOUD_SEND_WINDOW_BYTES: u64 = 4 * 1024 * 1024;
const LAN_STREAM_RECEIVE_WINDOW_BYTES: u32 = 8 * 1024 * 1024;
const LAN_SEND_WINDOW_BYTES: u64 = 16 * 1024 * 1024;
const RETRY_SECONDS: [u64; 6] = [2, 5, 15, 30, 60, 300];

pub use types::SyncStorageSuspension;

pub struct SyncManager {
    host: Arc<dyn SyncHost>,
    self_weak: Weak<SyncManager>,
    identity: Arc<IdentityStore>,
    runtime_state: RuntimeCoordinator,
    maintenance_lock: Mutex<()>,
    apply_lock: Mutex<()>,
    delivery: DeliveryCoordinator,
    pending_observations: StdMutex<HashMap<(String, String), SyncClipboardObservation>>,
    blob_download_locks: Mutex<HashMap<PathBuf, Weak<Mutex<()>>>>,
    incoming_join_requests: Mutex<HashMap<String, PendingIncomingJoinRequest>>,
    outgoing_join_attempts: RwLock<HashMap<String, NearbyJoinAttempt>>,
    pairing_invitations: Mutex<HashMap<String, PairingInvitation>>,
    join_rate_limits: RwLock<HashMap<String, Instant>>,
    pairing_sessions: AtomicUsize,
}

/// Initializes the synchronization manager with `host` and launches its background runtime.
pub fn start_manager(host: Arc<dyn SyncHost>) -> ecopaste_core::core::Result<Arc<SyncManager>> {
    let config_dir = host.app_paths()?.config_dir()?;
    let platform_identity = host.android_device_identity();
    let identity = Arc::new(IdentityStore::load_or_create(
        &config_dir,
        &platform_identity,
    )?);
    let mut presence_nonce = [0_u8; 8];
    rand::rngs::OsRng.fill_bytes(&mut presence_nonce);
    let manager = Arc::new_cyclic(|self_weak| SyncManager {
        host: host.clone(),
        self_weak: self_weak.clone(),
        identity,
        runtime_state: RuntimeCoordinator::new(u64::from_le_bytes(presence_nonce)),
        maintenance_lock: Mutex::new(()),
        apply_lock: Mutex::new(()),
        delivery: DeliveryCoordinator::new(host),
        pending_observations: StdMutex::new(HashMap::new()),
        blob_download_locks: Mutex::new(HashMap::new()),
        incoming_join_requests: Mutex::new(HashMap::new()),
        outgoing_join_attempts: RwLock::new(HashMap::new()),
        pairing_invitations: Mutex::new(HashMap::new()),
        join_rate_limits: RwLock::new(HashMap::new()),
        pairing_sessions: AtomicUsize::new(0),
    });
    tokio::spawn(start_runtime(manager.clone()));
    Ok(manager)
}
