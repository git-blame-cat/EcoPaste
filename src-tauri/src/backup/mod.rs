//! EcoPaste 历史备份包导出与接收壳识别。
//!
//! `.ecopastebak` 有两种格式：明文模式是标准 ZIP；加密模式是 EcoPaste 自有容器。

mod archive;
mod export;
mod import;
mod types;

pub use archive::inspect_backup_file;
pub use export::export_history_backup;
pub use import::import_history_backup;
pub use types::{
    BackupContainerMode, BackupReceiveSource, BackupReceivedPayload, ExportHistoryBackupOptions,
    ExportHistoryBackupResult, ImportHistoryBackupInput, ImportHistoryBackupOptions,
    ImportHistoryBackupResult, BACKUP_EXTENSION, BACKUP_RECEIVED_EVENT,
};

use std::path::{Path, PathBuf};
#[cfg(target_os = "macos")]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};

use anyhow::Context;
use sqlx::SqlitePool;
use tauri::{AppHandle, Emitter, Manager};

use types::app_error;

use crate::core::Result;

pub(super) static BACKUP_IO_PERMITS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

/// 偏好窗口被销毁时暂存的待处理备份接收事件。
///
/// `emit_received_backup` 在 preference 不存在（已空闲销毁）时无法 push 事件——重建是异步的，
/// 前端 listener 尚未挂载。改为存入此 slot，由前端重建后通过 `take_pending_backup` 主动拉取，
/// 两条路径（存活 push / 销毁 pull）互斥，避免事件丢失。
static PENDING_BACKUP: LazyLock<Mutex<Option<BackupReceivedPayload>>> =
    LazyLock::new(|| Mutex::new(None));

/// 应用是否已进入可安全建窗的就绪态（由 `RunEvent::Ready` 置位）。
///
/// macOS 冷启动用文件关联打开 app 时，系统会在事件循环刚起步、`setup` 尚未跑完时，
/// 经 ObjC `application:openURLs:` **同步**投递 `RunEvent::Opened`。此刻去建偏好窗口会
/// panic，而该回调跨 `extern "C"` 边界不可 unwind，直接 abort（应用闪退）。
/// 故未就绪时只把文件路径压入 [`PENDING_OPEN_FILES`]，待 `Ready` 后由
/// [`mark_app_ready`] 统一补投。
#[cfg(target_os = "macos")]
static APP_READY: AtomicBool = AtomicBool::new(false);

/// 就绪前到达的待处理打开文件路径队列（仅冷启动文件关联场景会用到）。
#[cfg(target_os = "macos")]
static PENDING_OPEN_FILES: LazyLock<Mutex<Vec<PathBuf>>> = LazyLock::new(|| Mutex::new(Vec::new()));

/// 将系统打开文件或拖入文件统一转成偏好页接收事件。
///
/// preference 已改为空闲可销毁窗口：若窗口仍存活，照常 show + push 事件；
/// 若已销毁，先把 payload 存入 [`PENDING_BACKUP`]，再 show 触发重建——
/// 前端重建后经 `take_pending_backup` 主动拉取，规避「重建异步、push 丢失」竞态。
pub fn emit_received_backup(
    app: &AppHandle,
    path: PathBuf,
    source: BackupReceiveSource,
) -> Result<()> {
    let mode = inspect_backup_file(&path)?;

    let payload = BackupReceivedPayload {
        path: path.to_string_lossy().into_owned(),
        source,
        mode,
    };

    let exists = app
        .get_webview_window(crate::window::PREFERENCE_WINDOW_LABEL)
        .is_some();

    if !exists {
        set_pending_backup(payload.clone());
    }

    crate::window::show_window(app, crate::window::PREFERENCE_WINDOW_LABEL)?;

    if exists {
        app.emit(BACKUP_RECEIVED_EVENT, payload)
            .context("failed to emit backup received event")?;
    }

    Ok(())
}

/// 存入待处理备份接收事件，覆盖旧值（仅保留最近一次）。
fn set_pending_backup(payload: BackupReceivedPayload) {
    let mut guard = PENDING_BACKUP.lock().unwrap_or_else(|poisoned| {
        log::error!("pending backup mutex poisoned on set, recovering");
        poisoned.into_inner()
    });
    *guard = Some(payload);
}

/// 取走并清空待处理备份接收事件，供偏好窗口重建后首屏拉取。
pub fn take_pending_backup() -> Option<BackupReceivedPayload> {
    let mut guard = PENDING_BACKUP.lock().unwrap_or_else(|poisoned| {
        log::error!("pending backup mutex poisoned on take, recovering");
        poisoned.into_inner()
    });
    guard.take()
}

/// 处理一次「系统打开文件」请求，对应用就绪状态鲁棒。
///
/// macOS 冷启动双击文件关联时，系统会在 `setup` 完成前从 ObjC `application:openURLs:`
/// 同步投递 `RunEvent::Opened`。此时建窗会读取尚未 `manage` 的 state 而 panic，且 panic
/// 无法穿过 tao 的 `extern "C"` 回调边界（`panic_cannot_unwind`）→ abort。
///
/// 故未就绪时只把路径压入 [`PENDING_OPEN_FILES`]，待 [`mark_app_ready`] 在 `RunEvent::Ready`
/// 时排空处理；已就绪则立即处理。调用方仍应额外用 `catch_unwind` 兜底，杜绝任何残余 panic 越界。
#[cfg(target_os = "macos")]
pub fn handle_open_file(app: &AppHandle, path: PathBuf, source: BackupReceiveSource) {
    if !is_backup_path(&path) {
        return;
    }

    if !APP_READY.load(Ordering::Acquire) {
        let mut guard = PENDING_OPEN_FILES.lock().unwrap_or_else(|poisoned| {
            log::error!("pending open files mutex poisoned on push, recovering");
            poisoned.into_inner()
        });
        guard.push(path);
        return;
    }

    if let Err(err) = emit_received_backup(app, path, source) {
        log::error!("handle open file failed: {err:?}");
    }
}

/// 标记应用已就绪并排空启动期暂存的待打开文件。
///
/// 在 `RunEvent::Ready` 调用——此时事件循环已运行、所有 state 已 `manage`，建窗安全。
/// 排空前先置位 [`APP_READY`]，使其后到达的 `Opened` 直接走立即处理路径。
#[cfg(target_os = "macos")]
pub fn mark_app_ready(app: &AppHandle) {
    APP_READY.store(true, Ordering::Release);

    let pending: Vec<PathBuf> = {
        let mut guard = PENDING_OPEN_FILES.lock().unwrap_or_else(|poisoned| {
            log::error!("pending open files mutex poisoned on drain, recovering");
            poisoned.into_inner()
        });
        std::mem::take(&mut *guard)
    };

    for path in pending {
        if let Err(err) = emit_received_backup(app, path, BackupReceiveSource::OpenFile) {
            log::error!("drain pending open file failed: {err:?}");
        }
    }
}

/// 从进程参数中查找 `.ecopastebak` 路径，供 Windows 文件关联和第二实例回调使用。
#[cfg(not(target_os = "android"))]
pub fn backup_path_from_args(args: &[String]) -> Option<PathBuf> {
    args.iter()
        .map(PathBuf::from)
        .find(|path| is_backup_path(path))
}

/// 判断路径是否看起来是 EcoPaste 备份包。
pub fn is_backup_path(path: &Path) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case(BACKUP_EXTENSION))
}

pub(super) fn ensure_backup_extension(path: &Path) -> Result<()> {
    if is_backup_path(path) {
        return Ok(());
    }

    app_error(format!("请选择 .{BACKUP_EXTENSION} 备份文件"))
}

pub(super) async fn checkpoint_database(pool: &SqlitePool) -> Result<()> {
    sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
        .execute(pool)
        .await
        .context("failed to checkpoint backup database")?;

    Ok(())
}

pub(super) fn emit_clipboard_imported(app: &AppHandle) {
    if let Err(err) = app.emit(
        crate::core::events::CLIPBOARD_UPDATED,
        serde_json::json!({
            "id": null,
            "deduplicated": false,
            "imported": true,
        }),
    ) {
        log::warn!("emit clipboard import update failed: {err}");
    }
}

pub(super) fn emit_settings_updated(app: &AppHandle, settings: &crate::settings::Settings) {
    if let Err(err) = app.emit(crate::core::events::SETTINGS_UPDATED, settings) {
        log::warn!("emit settings import update failed: {err}");
    }
}
