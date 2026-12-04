mod download;
mod manifest;

pub use download::{cancel_download, download, install};
pub use manifest::{check, schedule_auto_check};

#[cfg(target_os = "android")]
use std::path::PathBuf;
use std::sync::Mutex;

#[cfg(not(target_os = "android"))]
use anyhow::Context;
use chrono::Utc;
#[cfg(target_os = "android")]
use tauri::Emitter;
use tauri::{AppHandle, Manager};
#[cfg(not(target_os = "android"))]
use tauri_plugin_updater::Update as TauriUpdate;

use crate::core::{AppError, Result};
use crate::settings::SettingsStore;

#[cfg(target_os = "android")]
const UPDATE_STATUS_EVENT: &str = crate::core::events::UPDATE_STATUS;
#[cfg(target_os = "android")]
pub(super) const ANDROID_UPDATE_FILE_PREFIX: &str = "ecopaste-update-";

#[cfg(not(target_os = "android"))]
pub struct UpdateState {
    current: Mutex<Option<PendingUpdate>>,
}

#[cfg(not(target_os = "android"))]
pub(super) struct PendingUpdate {
    pub(super) update: TauriUpdate,
    pub(super) metadata: UpdateMetadata,
    pub(super) bytes: Option<Vec<u8>>,
}

#[cfg(target_os = "android")]
pub struct UpdateState {
    current: Mutex<Option<PendingUpdate>>,
}

#[cfg(target_os = "android")]
pub(super) struct PendingUpdate {
    pub(super) metadata: UpdateMetadata,
    pub(super) apk_path: Option<PathBuf>,
    pub(super) downloading: bool,
    pub(super) sha256: String,
    pub(super) cancel_tx: Option<tokio::sync::watch::Sender<bool>>,
}

#[cfg(target_os = "android")]
impl UpdateState {
    fn new() -> Self {
        Self {
            current: Mutex::new(None),
        }
    }

    fn snapshot(&self, current_version: String) -> AppUpdateStatus {
        let update = self.with_current(|current| {
            current.as_ref().map(|pending| {
                let mut metadata = pending.metadata.clone();
                metadata.downloaded = pending.apk_path.as_ref().is_some_and(|path| path.is_file());
                metadata
            })
        });

        AppUpdateStatus {
            current_version,
            update,
        }
    }

    pub(super) fn set_update(&self, update: Option<PendingUpdate>) {
        self.with_current(|current| {
            if let (Some(existing), Some(next)) = (current.as_ref(), update.as_ref()) {
                if existing.metadata.version == next.metadata.version
                    && existing.metadata.download_url == next.metadata.download_url
                {
                    return;
                }
            }

            *current = update;
        });
    }

    pub(super) fn begin_download(
        &self,
        version: &str,
    ) -> Result<(String, String, tokio::sync::watch::Receiver<bool>)> {
        self.with_current(|current| {
            let pending = current
                .as_mut()
                .ok_or_else(|| AppError::Other(anyhow::anyhow!("no update is ready")))?;
            if pending.metadata.version != version {
                return Err(AppError::Other(anyhow::anyhow!(
                    "the selected update is no longer current"
                )));
            }
            if pending.downloading {
                return Err(AppError::Other(anyhow::anyhow!(
                    "the selected update is already downloading"
                )));
            }
            let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
            pending.downloading = true;
            pending.cancel_tx = Some(cancel_tx);
            Ok((
                pending.metadata.download_url.clone(),
                pending.sha256.clone(),
                cancel_rx,
            ))
        })
    }

    pub(super) fn cancel_download(&self, version: Option<&str>) {
        self.with_current(|current| {
            let Some(pending) = current.as_mut() else {
                return;
            };
            if version.is_some_and(|target| pending.metadata.version != target) {
                return;
            }
            if let Some(cancel_tx) = pending.cancel_tx.take() {
                let _ = cancel_tx.send(true);
            }
        });
    }

    pub(super) fn mark_downloaded(
        &self,
        version: &str,
        apk_path: PathBuf,
    ) -> Result<UpdateMetadata> {
        self.with_current(|current| {
            let pending = current
                .as_mut()
                .ok_or_else(|| AppError::Other(anyhow::anyhow!("no update is ready")))?;
            if pending.metadata.version != version {
                return Err(AppError::Other(anyhow::anyhow!(
                    "the selected update is no longer current"
                )));
            }
            pending.apk_path = Some(apk_path);
            pending.downloading = false;
            pending.cancel_tx = None;
            pending.metadata.downloaded = true;
            Ok(pending.metadata.clone())
        })
    }

    pub(super) fn mark_download_failed(&self, version: &str) {
        self.with_current(|current| {
            if let Some(pending) = current.as_mut() {
                if pending.metadata.version == version {
                    pending.downloading = false;
                    pending.cancel_tx = None;
                }
            }
        });
    }

    pub(super) fn downloaded_path(&self, version: &str) -> Result<PathBuf> {
        self.with_current(|current| {
            let pending = current
                .as_ref()
                .ok_or_else(|| AppError::Other(anyhow::anyhow!("no update is ready")))?;
            if pending.metadata.version != version {
                return Err(AppError::Other(anyhow::anyhow!(
                    "the selected update is no longer current"
                )));
            }
            pending
                .apk_path
                .clone()
                .filter(|path| path.is_file())
                .ok_or_else(|| AppError::Other(anyhow::anyhow!("update is not downloaded")))
        })
    }

    pub(super) fn with_current<R>(&self, f: impl FnOnce(&mut Option<PendingUpdate>) -> R) -> R {
        let mut guard = self.current.lock().unwrap_or_else(|poisoned| {
            log::error!("Android update state mutex poisoned, recovering");
            poisoned.into_inner()
        });
        f(&mut guard)
    }
}

#[cfg(target_os = "android")]
pub fn init(app: &AppHandle) {
    app.manage(UpdateState::new());
}

#[cfg(target_os = "android")]
pub async fn status(app: &AppHandle) -> AppUpdateStatus {
    app.state::<UpdateState>()
        .snapshot(app.package_info().version.to_string())
}

#[cfg(target_os = "android")]
pub fn skip(app: &AppHandle, version: String) -> Result<AppUpdateStatus> {
    app.state::<UpdateState>().cancel_download(Some(&version));
    let patch = serde_json::json!({
        "update": {
            "skippedVersion": version,
        },
    });
    let next = app.state::<SettingsStore>().update(patch)?;
    crate::commands::emit_settings_updated(app, &next);
    app.state::<UpdateState>().set_update(None);
    if let Ok(cache_dir) = app.path().app_cache_dir() {
        let cached_apk = cache_dir.join(format!("{ANDROID_UPDATE_FILE_PREFIX}{version}.apk"));
        if cached_apk.is_file() {
            if let Err(error) = std::fs::remove_file(&cached_apk) {
                log::warn!(
                    "remove skipped Android update {} failed: {error}",
                    cached_apk.display()
                );
            }
        }
    }

    Ok(app
        .state::<UpdateState>()
        .snapshot(app.package_info().version.to_string()))
}

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppUpdateStatus {
    pub current_version: String,
    pub update: Option<UpdateMetadata>,
}

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateMetadata {
    pub current_version: String,
    pub version: String,
    pub date: Option<String>,
    pub body: Option<String>,
    pub target: String,
    pub download_url: String,
    pub downloaded: bool,
}

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateDownloadProgress {
    pub downloaded: u64,
    pub total: Option<u64>,
    pub progress: Option<f64>,
}

#[derive(Clone, Copy)]
pub enum CheckMode {
    Manual,
    Auto,
}

#[cfg(not(target_os = "android"))]
impl UpdateState {
    pub fn new() -> Self {
        Self {
            current: Mutex::new(None),
        }
    }

    fn snapshot(&self, current_version: String) -> AppUpdateStatus {
        let update = self.with_current(|current| {
            current.as_ref().map(|pending| {
                let mut metadata = pending.metadata.clone();
                metadata.downloaded = pending.bytes.is_some();
                metadata
            })
        });

        AppUpdateStatus {
            current_version,
            update,
        }
    }

    /// 相同版本、下载地址和签名的候选包保留已下载内容。
    pub(super) fn set_update(&self, update: Option<PendingUpdate>) {
        self.with_current(|current| {
            if let (Some(existing), Some(next)) = (current.as_ref(), update.as_ref()) {
                if existing.metadata.version == next.metadata.version
                    && existing.metadata.download_url == next.metadata.download_url
                    && existing.update.signature == next.update.signature
                {
                    return;
                }
            }

            *current = update;
        });
    }

    pub(super) fn mark_downloaded(&self, version: &str, bytes: Vec<u8>) -> Result<UpdateMetadata> {
        self.with_current(|current| {
            let pending = current
                .as_mut()
                .ok_or_else(|| AppError::Other(anyhow::anyhow!("no update is ready")))?;

            if pending.metadata.version != version {
                return Err(AppError::Other(anyhow::anyhow!(
                    "the selected update is no longer current"
                )));
            }

            pending.bytes = Some(bytes);
            pending.metadata.downloaded = true;

            Ok(pending.metadata.clone())
        })
    }

    pub(super) fn install_downloaded(&self, version: &str) -> Result<()> {
        self.with_current(|current| {
            let pending = current
                .as_mut()
                .ok_or_else(|| AppError::Other(anyhow::anyhow!("no update is ready")))?;

            if pending.metadata.version != version {
                return Err(AppError::Other(anyhow::anyhow!(
                    "the selected update is no longer current"
                )));
            }

            let bytes = pending
                .bytes
                .as_ref()
                .ok_or_else(|| AppError::Other(anyhow::anyhow!("update is not downloaded")))?;

            pending
                .update
                .install(bytes)
                .context("failed to install update")?;

            Ok(())
        })
    }

    pub(super) fn with_current<R>(&self, f: impl FnOnce(&mut Option<PendingUpdate>) -> R) -> R {
        let mut guard = self.current.lock().unwrap_or_else(|poisoned| {
            log::error!("update state mutex poisoned, recovering");
            poisoned.into_inner()
        });
        f(&mut guard)
    }
}

#[cfg(not(target_os = "android"))]
pub fn init(app: &AppHandle) {
    app.manage(UpdateState::new());
}

#[cfg(not(target_os = "android"))]
pub async fn status(app: &AppHandle) -> AppUpdateStatus {
    app.state::<UpdateState>()
        .snapshot(app.package_info().version.to_string())
}

#[cfg(not(target_os = "android"))]
pub fn skip(app: &AppHandle, version: String) -> Result<AppUpdateStatus> {
    let patch = serde_json::json!({
        "update": {
            "skippedVersion": version,
        },
    });
    let next = app.state::<SettingsStore>().update(patch)?;
    crate::commands::emit_settings_updated(app, &next);
    app.state::<UpdateState>().set_update(None);

    Ok(app
        .state::<UpdateState>()
        .snapshot(app.package_info().version.to_string()))
}

pub(super) fn persist_last_checked_at(app: &AppHandle) {
    let patch = serde_json::json!({
        "update": {
            "lastCheckedAt": Utc::now().to_rfc3339(),
        },
    });

    match app.state::<SettingsStore>().update(patch) {
        Ok(next) => crate::commands::emit_settings_updated(app, &next),
        Err(err) => log::warn!("persist update check timestamp failed: {err}"),
    }
}

#[cfg(target_os = "android")]
pub(super) async fn emit_status(app: &AppHandle) {
    if let Err(error) = app.emit(UPDATE_STATUS_EVENT, status(app).await) {
        log::warn!("emit Android update status failed: {error}");
    }
}
