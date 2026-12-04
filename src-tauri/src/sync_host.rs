//! Tauri `AppHandle` implementation of [`SyncHost`] and application-side sync entry points.

use std::path::{Path, PathBuf};
use std::sync::Arc;

#[cfg(not(target_os = "android"))]
use anyhow::Context;
use anyhow::Result;
use sqlx::SqlitePool;
use tauri::{AppHandle, Emitter, Manager};
#[cfg(not(target_os = "android"))]
use tauri_plugin_dialog::DialogExt;

use crate::clipboard::{
    AppIconStore, ClipboardFingerprint, ClipboardFingerprintState, ClipboardObservation,
    FileEntryFingerprint, ImageStore, StoredAppIcon,
};
use crate::core::paths_base::AppPaths;
use crate::core::storage_policy::{CleanupStats, CleanupTrigger};
use crate::core::Result as AppResult;
use crate::db::models::{ClipboardItem, ClipboardKind};
use crate::db::DatabaseState;
use crate::settings::{Settings, SettingsStore};
use crate::sync::{
    HostFuture, SyncAppIconMetadata, SyncClipboardObservation, SyncFileEntryFingerprint, SyncHost,
    SyncManager, SyncPlatformDeviceIdentity, SyncRemoteDownloadDestination, SyncRemoteDownloadSink,
    SyncRemoteDownloadTarget, SyncSharedFilesGuard,
};

/// Tauri application host backing [`SyncManager`].
pub struct AppSyncHost {
    app: AppHandle,
}

impl AppSyncHost {
    /// Creates a host adapter bound to `app`.
    pub fn new(app: AppHandle) -> Self {
        Self { app }
    }
}

fn map_app_icon_metadata(icon: StoredAppIcon) -> SyncAppIconMetadata {
    SyncAppIconMetadata {
        file_name: icon.file_name,
        icon_hash: icon.icon_hash,
        original_size: icon.original_size,
        accent_start: icon.accent_start,
        accent_end: icon.accent_end,
    }
}

fn to_file_entries(entries: &[SyncFileEntryFingerprint]) -> Vec<FileEntryFingerprint> {
    entries
        .iter()
        .map(|entry| FileEntryFingerprint {
            name: entry.name.clone(),
            is_directory: entry.is_directory,
            content_hash: entry.content_hash.clone(),
        })
        .collect()
}

impl SyncHost for AppSyncHost {
    fn app_paths(&self) -> Result<AppPaths> {
        crate::core::paths::app_paths(&self.app).map_err(anyhow::Error::from)
    }

    fn db_pool(&self) -> HostFuture<'_, SqlitePool> {
        Box::pin(async move { self.app.state::<DatabaseState>().pool().await })
    }

    fn settings_snapshot(&self) -> Settings {
        self.app.state::<SettingsStore>().snapshot()
    }

    fn update_settings_and_emit(&self, patch: serde_json::Value) -> Result<Settings> {
        let next = self.app.state::<SettingsStore>().update(patch)?;
        crate::commands::emit_settings_updated(&self.app, &next);
        Ok(next)
    }

    fn emit_event_json(&self, event: &str, payload: serde_json::Value) {
        if let Err(error) = self.app.emit(event, payload) {
            log::warn!("emit {event} failed: {error}");
        }
    }

    fn apply_retention<'a>(
        &'a self,
        manager: &'a Arc<SyncManager>,
        pool: &'a SqlitePool,
        trigger: CleanupTrigger,
    ) -> HostFuture<'a, Result<()>> {
        Box::pin(async move {
            crate::clipboard::cleanup::apply_retention(&self.app, manager, pool, trigger).await
        })
    }

    fn storage_bytes(&self) -> HostFuture<'_, Result<u64>> {
        Box::pin(async move { crate::clipboard::cleanup::storage_bytes(&self.app).await })
    }

    fn lock_shared_files(&self) -> HostFuture<'_, SyncSharedFilesGuard> {
        Box::pin(async move {
            let guard = crate::clipboard::shared_files::lock().await;
            Box::new(guard) as SyncSharedFilesGuard
        })
    }

    fn cleanup_shared_resources_locked<'a>(
        &'a self,
        pool: &'a SqlitePool,
        resources: PathBuf,
    ) -> HostFuture<'a, Result<CleanupStats>> {
        Box::pin(async move {
            crate::clipboard::shared_files::cleanup_resources_locked(pool, resources).await
        })
    }

    fn resolve_shared_path(&self, resources: &Path, value: &str) -> Result<PathBuf> {
        crate::clipboard::shared_files::resolve_path(resources, value)
    }

    fn normalize_owned_shared_content(
        &self,
        resources: &Path,
        content: &str,
    ) -> Result<Option<String>> {
        crate::clipboard::shared_files::normalize_owned_content(resources, content)
    }

    fn resolve_shared_item_content(
        &self,
        resources: &Path,
        item: &mut ClipboardItem,
    ) -> Result<()> {
        crate::clipboard::shared_files::resolve_item_content(resources, item)
    }

    fn calculate_current_file_item_size<'a>(
        &'a self,
        pool: &'a SqlitePool,
        item: &'a ClipboardItem,
        resources: &'a Path,
    ) -> HostFuture<'a, Result<Option<i64>>> {
        Box::pin(async move {
            crate::clipboard::calculate_current_file_item_size(pool, item, resources).await
        })
    }

    fn image_origin_path(&self, file_name: &str) -> PathBuf {
        self.app.state::<ImageStore>().origin_path(file_name)
    }

    fn reclaim_deleted_images<'a>(
        &'a self,
        pool: &'a SqlitePool,
        file_names: &'a [String],
    ) -> HostFuture<'a, Result<()>> {
        Box::pin(async move {
            let store = self.app.state::<ImageStore>();
            crate::clipboard::cache::reclaim_deleted_images(pool, store.inner(), file_names).await
        })
    }

    fn app_icon_file_for_hash(&self, icon_hash: &str) -> Option<String> {
        self.app
            .state::<AppIconStore>()
            .icon_file_for_hash(icon_hash)
    }

    fn app_icon_path(&self, file_name: &str) -> PathBuf {
        self.app.state::<AppIconStore>().icon_path(file_name)
    }

    fn app_icon_synced_metadata(&self, expected_hash: &str) -> Result<SyncAppIconMetadata> {
        self.app
            .state::<AppIconStore>()
            .synced_metadata_for_hash(expected_hash)
            .map(map_app_icon_metadata)
            .map_err(anyhow::Error::from)
    }

    fn store_synced_app_icon_png(
        &self,
        png_bytes: &[u8],
        expected_hash: &str,
    ) -> Result<SyncAppIconMetadata> {
        self.app
            .state::<AppIconStore>()
            .store_synced_png(png_bytes, expected_hash)
            .map(map_app_icon_metadata)
            .map_err(anyhow::Error::from)
    }

    fn refresh_app_icon_metadata(&self, file_name: &str) -> Result<SyncAppIconMetadata> {
        self.app
            .state::<AppIconStore>()
            .refresh_metadata(file_name)
            .map(map_app_icon_metadata)
            .map_err(anyhow::Error::from)
    }

    fn fallback_accent_colors(&self, source_key: &str) -> (String, String) {
        crate::clipboard::fallback_accent_colors(source_key)
    }

    fn clipboard_fingerprint_generation(&self) -> u64 {
        self.app
            .state::<Arc<ClipboardFingerprintState>>()
            .generation()
    }

    fn file_entries_content_identity(
        &self,
        entries: &[SyncFileEntryFingerprint],
    ) -> Option<String> {
        let converted = to_file_entries(entries);
        ClipboardFingerprint::from_file_entries(&converted)
            .map(|fingerprint| fingerprint.as_str().to_owned())
    }

    fn commit_outbound_observation(
        &self,
        observation: &SyncClipboardObservation,
        file_entries: Option<&[SyncFileEntryFingerprint]>,
    ) {
        let Some(observation) = observation.downcast_ref::<ClipboardObservation>() else {
            return;
        };
        let fingerprints = self.app.state::<Arc<ClipboardFingerprintState>>();
        if let Some(entries) = file_entries {
            let converted = to_file_entries(entries);
            if let Some(fingerprint) = ClipboardFingerprint::from_file_entries(&converted) {
                fingerprints.commit_observation(observation, fingerprint);
            }
        }
        #[cfg(not(target_os = "android"))]
        if let Some(fingerprint) = observation.outbound_image() {
            fingerprints.remember_synced_image(fingerprint);
        }
    }

    fn write_synced_item_to_clipboard(
        &self,
        item: &ClipboardItem,
        file_entries: Option<&[SyncFileEntryFingerprint]>,
    ) -> Result<bool> {
        let fingerprints = self.app.state::<Arc<ClipboardFingerprintState>>();
        #[cfg(target_os = "android")]
        {
            let _ = file_entries;
            if item.kind == ClipboardKind::Text {
                crate::clipboard::write_synced_item_to_clipboard_app(&self.app, &fingerprints, item)
                    .map_err(anyhow::Error::from)
            } else {
                Ok(false)
            }
        }
        #[cfg(not(target_os = "android"))]
        {
            let files_fingerprint = file_entries
                .map(to_file_entries)
                .and_then(|entries| ClipboardFingerprint::from_file_entries(&entries));
            crate::clipboard::write_synced_item_to_clipboard(
                &self.app.state::<ImageStore>(),
                &fingerprints,
                item,
                files_fingerprint.as_ref(),
            )
            .map_err(anyhow::Error::from)
        }
    }

    fn pick_remote_download_destination(
        &self,
        single_file_name: Option<String>,
    ) -> HostFuture<'_, Result<Option<SyncRemoteDownloadDestination>>> {
        #[cfg(not(target_os = "android"))]
        {
            use crate::i18n::commands::{label, Key};

            let app = self.app.clone();
            let language = crate::i18n::current_language(&self.app);
            Box::pin(async move {
                tokio::task::spawn_blocking(move || {
                    struct ClipboardAutoHideGuard;

                    impl Drop for ClipboardAutoHideGuard {
                        fn drop(&mut self) {
                            crate::window::set_clipboard_window_auto_hide_suspended(false);
                        }
                    }

                    crate::window::set_clipboard_window_auto_hide_suspended(true);
                    let _auto_hide_guard = ClipboardAutoHideGuard;
                    if let Some(single_name) = single_file_name {
                        let mut dialog = app
                            .dialog()
                            .file()
                            .set_can_create_directories(true)
                            .set_file_name(single_name)
                            .set_title(label(language, Key::RemoteFileSave));
                        if let Ok(download_dir) = app.path().download_dir() {
                            dialog = dialog.set_directory(download_dir);
                        }
                        dialog
                            .blocking_save_file()
                            .map(|path| path.into_path())
                            .transpose()
                            .map(|path| path.map(SyncRemoteDownloadDestination::Single))
                            .with_context(|| label(language, Key::RemoteFileInvalidDestination))
                    } else {
                        let mut dialog = app
                            .dialog()
                            .file()
                            .set_can_create_directories(true)
                            .set_title(label(language, Key::RemoteFileSaveDirectory));
                        if let Ok(download_dir) = app.path().download_dir() {
                            dialog = dialog.set_directory(download_dir);
                        }
                        dialog
                            .blocking_pick_folder()
                            .map(|path| path.into_path())
                            .transpose()
                            .map(|path| path.map(SyncRemoteDownloadDestination::Directory))
                            .with_context(|| label(language, Key::RemoteFileInvalidDirectory))
                    }
                })
                .await
                .context("remote file destination picker task failed")?
            })
        }
        #[cfg(target_os = "android")]
        {
            let _ = single_file_name;
            Box::pin(async move {
                tokio::task::spawn_blocking(move || {
                    crate::commands::android::pick_android_remote_download_target().map(|target| {
                        target.map(|target| {
                            SyncRemoteDownloadDestination::Android(SyncRemoteDownloadTarget {
                                uri: target.uri,
                            })
                        })
                    })
                })
                .await
                .map_err(anyhow::Error::from)?
                .map_err(anyhow::Error::from)
            })
        }
    }

    fn android_device_identity(&self) -> SyncPlatformDeviceIdentity {
        #[cfg(target_os = "android")]
        {
            SyncPlatformDeviceIdentity {
                device_name: crate::commands::android::android_device_name(),
                device_model: crate::commands::android::android_device_model(),
                legacy_fallback_name: crate::commands::android::android_device_fallback_name(),
            }
        }
        #[cfg(not(target_os = "android"))]
        {
            SyncPlatformDeviceIdentity::default()
        }
    }

    fn set_lan_discovery_enabled(&self, enabled: bool) {
        #[cfg(target_os = "android")]
        crate::commands::android::set_lan_discovery_enabled(enabled);
        #[cfg(not(target_os = "android"))]
        let _ = enabled;
    }

    fn notify_overlay_clipboard_changed(&self) {
        #[cfg(target_os = "android")]
        crate::commands::android::notify_overlay_clipboard_changed();
    }

    fn notify_overlay_sync_status_changed(&self) {
        #[cfg(target_os = "android")]
        crate::commands::android::notify_overlay_sync_status_changed();
    }

    fn is_android_remote_download_document_available(
        &self,
        uri: &str,
        expected_size: u64,
        is_directory: bool,
    ) -> Result<bool> {
        #[cfg(target_os = "android")]
        {
            crate::commands::android::is_android_remote_download_document_available(
                uri,
                expected_size,
                is_directory,
            )
            .map_err(anyhow::Error::from)
        }
        #[cfg(not(target_os = "android"))]
        {
            let _ = (uri, expected_size, is_directory);
            Ok(false)
        }
    }

    fn open_android_remote_download_source(&self, uri: &str) -> Result<std::fs::File> {
        #[cfg(target_os = "android")]
        {
            crate::commands::android::open_android_remote_download_source(uri)
                .map_err(anyhow::Error::from)
        }
        #[cfg(not(target_os = "android"))]
        {
            let _ = uri;
            anyhow::bail!("Android SAF source is unavailable on this platform")
        }
    }

    fn open_android_remote_download_sink(
        &self,
        target: &SyncRemoteDownloadTarget,
        file_name: &str,
        mime_type: &str,
        is_directory_archive: bool,
    ) -> Result<SyncRemoteDownloadSink> {
        #[cfg(target_os = "android")]
        {
            let android_target = crate::commands::android::AndroidRemoteDownloadTarget {
                status: String::new(),
                uri: target.uri.clone(),
                message: String::new(),
            };
            let sink = crate::commands::android::open_android_remote_download_sink(
                &android_target,
                file_name,
                mime_type,
                is_directory_archive,
            )?;
            Ok(SyncRemoteDownloadSink {
                fd: sink.fd,
                token: sink.token,
            })
        }
        #[cfg(not(target_os = "android"))]
        {
            let _ = (target, file_name, mime_type, is_directory_archive);
            anyhow::bail!("Android SAF sink is unavailable on this platform")
        }
    }

    fn cancel_android_remote_download_sink(&self, token: &str) -> Result<()> {
        #[cfg(target_os = "android")]
        {
            crate::commands::android::cancel_android_remote_download_sink(token)
                .map_err(anyhow::Error::from)
        }
        #[cfg(not(target_os = "android"))]
        {
            let _ = token;
            Ok(())
        }
    }

    fn finish_android_remote_download_sink(&self, token: &str, success: bool) -> Result<String> {
        #[cfg(target_os = "android")]
        {
            crate::commands::android::finish_android_remote_download_sink(token, success)
                .map_err(anyhow::Error::from)
        }
        #[cfg(not(target_os = "android"))]
        {
            let _ = (token, success);
            anyhow::bail!("Android SAF sink is unavailable on this platform")
        }
    }

    fn discard_android_remote_download_document(&self, uri: &str) -> Result<()> {
        #[cfg(target_os = "android")]
        {
            crate::commands::android::discard_android_remote_download_document(uri)
                .map_err(anyhow::Error::from)
        }
        #[cfg(not(target_os = "android"))]
        {
            let _ = uri;
            Ok(())
        }
    }
}

/// Initializes the synchronization runtime and registers [`SyncManager`] in Tauri state.
pub fn init(app: &AppHandle) -> AppResult<()> {
    let host: Arc<dyn SyncHost> = Arc::new(AppSyncHost::new(app.clone()));
    let manager = crate::sync::start_manager(host)?;
    app.manage(manager);
    Ok(())
}

/// Keeps eligible captures in the durable outbox even while synchronization is paused.
pub fn should_stage_local_item(app: &AppHandle, item: &ClipboardItem) -> bool {
    app.try_state::<SettingsStore>().is_some_and(|store| {
        let settings = store.snapshot().sync;
        !item.is_sensitive || settings.sync_sensitive
    })
}

/// Adds a locally captured clipboard item to the encrypted event log when policy permits it.
pub fn enqueue_local_item(
    app: &AppHandle,
    item: ClipboardItem,
    observation: Option<ClipboardObservation>,
) {
    let Some(manager) = app.try_state::<Arc<SyncManager>>() else {
        return;
    };
    let ready = item.kind != ClipboardKind::Files || item.size.is_some();
    let opaque_observation = observation.map(|value| Arc::new(value) as SyncClipboardObservation);
    manager.notify_content_staged(&item, opaque_observation, ready);
}

/// Wakes the durable content materializer after delayed file metadata becomes available.
pub fn notify_local_item_ready(app: &AppHandle) {
    if let Some(manager) = app.try_state::<Arc<SyncManager>>() {
        manager.wake_file_content_outbox();
    }
}

/// Wakes the synchronization worker after a durable local item-state mutation.
pub fn notify_local_state_changed(app: &AppHandle) {
    if let Some(manager) = app.try_state::<Arc<SyncManager>>() {
        manager.wake_local_outbox();
    }
}

/// Cancels active transfers for a deleted item and wakes outbound tombstone sync.
pub fn notify_local_item_deleted(app: &AppHandle, item_id: &str) {
    if let Some(manager) = app.try_state::<Arc<SyncManager>>() {
        manager.cancel_transfers_for_item(item_id);
        manager.wake_local_outbox();
    }
}

/// Cancels all active transfers when history is cleared and wakes outbound tombstone sync.
pub fn notify_local_items_cleared(app: &AppHandle) {
    if let Some(manager) = app.try_state::<Arc<SyncManager>>() {
        manager.cancel_all_transfers();
        manager.wake_local_outbox();
    }
}

/// Wakes the synchronization runtime after sync-related settings change.
pub fn notify_settings_changed(app: &AppHandle) {
    if let Some(manager) = app.try_state::<Arc<SyncManager>>() {
        manager.wake();
    }
}
