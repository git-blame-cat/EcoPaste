//! Host abstraction isolating `sync` from Tauri, windowing, and clipboard storage internals.

#![allow(dead_code)]

use std::any::Any;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use anyhow::Result;
use sqlx::SqlitePool;

use ecopaste_core::core::paths_base::AppPaths;
use ecopaste_core::core::storage_policy::{CleanupStats, CleanupTrigger};
use ecopaste_core::db::models::ClipboardItem;
use ecopaste_core::settings::{Language, Settings, SyncSettings};

use super::SyncManager;

/// Borrowed object-safe future returned by [`SyncHost`] async methods.
pub type HostFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Opaque guard keeping the host's shared-files mutex locked across sync and cleanup steps.
pub type SyncSharedFilesGuard = Box<dyn Any + Send>;

/// Opaque local clipboard observation context passed from capture to asynchronous staging.
pub type SyncClipboardObservation = Arc<dyn Any + Send + Sync>;

/// Normalized source-app icon metadata exchanged between the sync engine and host icon store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncAppIconMetadata {
    pub file_name: String,
    pub icon_hash: String,
    pub original_size: u64,
    pub accent_start: String,
    pub accent_end: String,
}

/// Logical file-entry digest component used to compute semantic file clipboard fingerprints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncFileEntryFingerprint {
    pub name: String,
    pub is_directory: bool,
    pub content_hash: String,
}

/// Platform-provided device identification strings used as fallback automatic device names.
#[derive(Debug, Clone, Default)]
pub struct SyncPlatformDeviceIdentity {
    pub device_name: Option<String>,
    pub device_model: Option<String>,
    pub legacy_fallback_name: Option<String>,
}

/// Android SAF tree destination selected by the user for remote file downloads.
#[derive(Clone, Debug)]
pub struct SyncRemoteDownloadTarget {
    pub uri: String,
}

/// Active Android SAF document output sink opened for streaming remote file downloads.
#[derive(Debug)]
pub struct SyncRemoteDownloadSink {
    pub fd: i32,
    pub token: String,
}

/// User-selected destination for downloading remote file clipboard items.
#[derive(Clone, Debug)]
pub enum SyncRemoteDownloadDestination {
    #[cfg(not(target_os = "android"))]
    Single(PathBuf),
    #[cfg(not(target_os = "android"))]
    Directory(PathBuf),
    #[cfg(target_os = "android")]
    Android(SyncRemoteDownloadTarget),
}

/// Host capabilities required by the synchronization runtime without depending on Tauri.
pub trait SyncHost: Send + Sync + 'static {
    /// Returns the resolved application directory roots.
    fn app_paths(&self) -> Result<AppPaths>;

    /// Returns the currently active SQLite connection pool.
    fn db_pool(&self) -> HostFuture<'_, SqlitePool>;

    /// Returns a snapshot of current application settings.
    fn settings_snapshot(&self) -> Settings;

    /// Applies a JSON merge patch to settings and notifies frontend listeners.
    fn update_settings_and_emit(&self, patch: serde_json::Value) -> Result<Settings>;

    /// Emits a JSON event payload to host listeners.
    fn emit_event_json(&self, event: &str, payload: serde_json::Value);

    /// Runs local history retention cleanup under sync locks.
    fn apply_retention<'a>(
        &'a self,
        manager: &'a Arc<SyncManager>,
        pool: &'a SqlitePool,
        trigger: CleanupTrigger,
    ) -> HostFuture<'a, Result<()>>;

    /// Measures total local application storage usage in bytes.
    fn storage_bytes(&self) -> HostFuture<'_, Result<u64>>;

    /// Acquires the host's shared-files lock across capture, sync materialization, and cleanup.
    fn lock_shared_files(&self) -> HostFuture<'_, SyncSharedFilesGuard>;

    /// Reclaims unreferenced managed files while the caller holds the shared-files lock.
    fn cleanup_shared_resources_locked<'a>(
        &'a self,
        pool: &'a SqlitePool,
        resources: PathBuf,
    ) -> HostFuture<'a, Result<CleanupStats>>;

    /// Resolves a managed resource reference or external path against `resources`.
    fn resolve_shared_path(&self, resources: &Path, value: &str) -> Result<PathBuf>;

    /// Normalizes newly materialized files under `resources` into logical resource references.
    fn normalize_owned_shared_content(
        &self,
        resources: &Path,
        content: &str,
    ) -> Result<Option<String>>;

    /// Resolves logical file references inside `item` to physical paths for clipboard writeback.
    fn resolve_shared_item_content(&self, resources: &Path, item: &mut ClipboardItem)
        -> Result<()>;

    /// Computes total byte size for a local file clipboard item.
    fn calculate_current_file_item_size<'a>(
        &'a self,
        pool: &'a SqlitePool,
        item: &'a ClipboardItem,
        resources: &'a Path,
    ) -> HostFuture<'a, Result<Option<i64>>>;

    /// Returns the original image path in the host image store for `file_name`.
    fn image_origin_path(&self, file_name: &str) -> PathBuf;

    /// Reclaims deleted clipboard image payloads when no surviving row references them.
    fn reclaim_deleted_images<'a>(
        &'a self,
        pool: &'a SqlitePool,
        file_names: &'a [String],
    ) -> HostFuture<'a, Result<()>>;

    /// Looks up a cached source app icon filename by its BLAKE3 hash.
    fn app_icon_file_for_hash(&self, icon_hash: &str) -> Option<String>;

    /// Returns the filesystem path for an app icon filename.
    fn app_icon_path(&self, file_name: &str) -> PathBuf;

    /// Reads and verifies already-cached synchronized app icon metadata by hash.
    fn app_icon_synced_metadata(&self, expected_hash: &str) -> Result<SyncAppIconMetadata>;

    /// Verifies and stores a newly decrypted synchronized app icon PNG.
    fn store_synced_app_icon_png(
        &self,
        png_bytes: &[u8],
        expected_hash: &str,
    ) -> Result<SyncAppIconMetadata>;

    /// Re-normalizes an existing local app icon file and returns updated metadata.
    fn refresh_app_icon_metadata(&self, file_name: &str) -> Result<SyncAppIconMetadata>;

    /// Generates deterministic fallback accent colors for an anonymous source key.
    fn fallback_accent_colors(&self, source_key: &str) -> (String, String);

    /// Returns the current clipboard fingerprint generation counter.
    fn clipboard_fingerprint_generation(&self) -> u64;

    /// Computes the canonical content identity string for a synchronized file list.
    fn file_entries_content_identity(&self, entries: &[SyncFileEntryFingerprint])
        -> Option<String>;

    /// Commits an observation fingerprint after asynchronous outbound materialization finishes.
    fn commit_outbound_observation(
        &self,
        observation: &SyncClipboardObservation,
        file_entries: Option<&[SyncFileEntryFingerprint]>,
    );

    /// Writes a newly synced item into the OS clipboard when its semantic content changed.
    fn write_synced_item_to_clipboard(
        &self,
        item: &ClipboardItem,
        file_entries: Option<&[SyncFileEntryFingerprint]>,
    ) -> Result<bool>;

    /// Prompts the user to select a destination for downloading remote files.
    fn pick_remote_download_destination(
        &self,
        single_file_name: Option<String>,
    ) -> HostFuture<'_, Result<Option<SyncRemoteDownloadDestination>>>;

    /// Returns platform-provided device name/model hints for automatic naming.
    fn android_device_identity(&self) -> SyncPlatformDeviceIdentity;

    /// Enables or disables Android multicast discovery locking.
    fn set_lan_discovery_enabled(&self, enabled: bool);

    /// Notifies the Android overlay that clipboard items changed.
    fn notify_overlay_clipboard_changed(&self);

    /// Notifies the Android overlay that sync status changed.
    fn notify_overlay_sync_status_changed(&self);

    /// Checks whether an Android SAF document URI is still available with expected size.
    fn is_android_remote_download_document_available(
        &self,
        uri: &str,
        expected_size: u64,
        is_directory: bool,
    ) -> Result<bool>;

    /// Opens an Android SAF document for streaming upload.
    fn open_android_remote_download_source(&self, uri: &str) -> Result<std::fs::File>;

    /// Opens an Android SAF sink for streaming remote file download.
    fn open_android_remote_download_sink(
        &self,
        target: &SyncRemoteDownloadTarget,
        file_name: &str,
        mime_type: &str,
        is_directory_archive: bool,
    ) -> Result<SyncRemoteDownloadSink>;

    /// Requests cancellation of an active Android SAF sink.
    fn cancel_android_remote_download_sink(&self, token: &str) -> Result<()>;

    /// Finalizes or rolls back an Android SAF sink, returning its committed URI.
    fn finish_android_remote_download_sink(&self, token: &str, success: bool) -> Result<String>;

    /// Discards a previously committed Android SAF document during multi-file rollback.
    fn discard_android_remote_download_document(&self, uri: &str) -> Result<()>;
}

impl dyn SyncHost {
    /// Returns current sync settings from the latest snapshot.
    pub fn sync_settings(&self) -> SyncSettings {
        self.settings_snapshot().sync
    }

    /// Returns the currently active UI language.
    pub fn current_language(&self) -> Language {
        self.settings_snapshot().appearance.language
    }

    /// Emits `sync://updated` with a null payload.
    pub fn emit_sync_updated(&self) {
        self.emit_event_json(
            ecopaste_core::core::events::SYNC_UPDATED,
            serde_json::Value::Null,
        );
    }

    /// Emits `clipboard://updated` with a JSON payload.
    pub fn emit_clipboard_updated(&self, payload: serde_json::Value) {
        self.emit_event_json(ecopaste_core::core::events::CLIPBOARD_UPDATED, payload);
    }

    /// Emits `source-app://updated` with a JSON payload.
    pub fn emit_source_app_updated(&self, payload: serde_json::Value) {
        self.emit_event_json(ecopaste_core::core::events::SOURCE_APP_UPDATED, payload);
    }
}
