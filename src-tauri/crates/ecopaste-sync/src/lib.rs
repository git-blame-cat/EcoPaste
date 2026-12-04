mod activity;
mod crypto;
mod delivery;
mod delivery_plan;
pub mod host;
mod identity;
mod item_status;
mod manager;
mod model;
mod pairing;
mod progress;
pub mod repository;
mod upload;

use std::sync::Arc;

#[cfg(target_os = "android")]
pub use delivery_plan::android_share_cloud_blob_policy;
pub use host::{
    HostFuture, SyncAppIconMetadata, SyncClipboardObservation, SyncFileEntryFingerprint, SyncHost,
    SyncPlatformDeviceIdentity, SyncRemoteDownloadDestination, SyncRemoteDownloadSink,
    SyncRemoteDownloadTarget, SyncSharedFilesGuard,
};
pub use identity::PairingCode;
pub use manager::{SyncManager, SyncStorageSuspension};
pub use manager::{LEGACY_SYNC_BLOB_DIR, SYNC_STAGING_DIR};
pub use model::{
    CloudDeviceDirectory, CloudRecordPage, IncomingJoinRequest, NearbyJoinAttempt, NearbySyncSpace,
    SyncItemStatus, SyncLocalContentState, SyncPairingPreview, SyncStatus, SyncTarget,
};
pub use progress::{TransferRoute, TransferTask};
#[cfg(target_os = "android")]
pub use repository::{
    lock_transfer_item as lock_active_transfer, unlock_transfer_item as unlock_active_transfer,
};

/// Creates the synchronization manager and spawns its background runtime workers.
pub fn start_manager(host: Arc<dyn SyncHost>) -> ecopaste_core::core::Result<Arc<SyncManager>> {
    manager::start_manager(host)
}
