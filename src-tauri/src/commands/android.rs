//! Android 平台原生能力命令：权限检测、系统设置跳转、悬浮手势启停、最小化与自动粘贴。

use serde::{Deserialize, Serialize};

use crate::core::Result;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AndroidPermissionsStatus {
    pub overlay_granted: bool,
    pub notification_granted: bool,
    pub battery_ignored: bool,
    pub storage_granted: bool,
    pub root_status: String,
    pub overlay_service_running: bool,
    pub clipboard_monitor_running: bool,
    pub gesture_monitor_running: bool,
    pub foreground_capture_running: bool,
    pub mode: String,
    pub mode_selected: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AndroidRootResult {
    pub success: bool,
    pub root_status: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AndroidModeResult {
    pub success: bool,
    pub mode: String,
    pub message: String,
}

/// Result returned by the Android native file bridge without user-facing text.
#[derive(Debug, Clone, Deserialize)]
pub struct AndroidFileActionResult {
    pub status: String,
    pub message: String,
}

#[cfg(target_os = "android")]
pub use crate::android_bridge::{
    apply_android_settings, cancel_android_remote_download_sink,
    discard_android_remote_download_document, finish_android_remote_download_sink,
    is_android_remote_download_document_available, log_android_file_action,
    open_android_clipboard_file_path, open_android_clipboard_uri, open_android_package_installer,
    open_android_remote_download_sink, open_android_remote_download_source,
    perform_android_auto_paste, pick_android_remote_download_target,
    save_android_clipboard_file_path, set_app_handle, AndroidRemoteDownloadTarget,
};

#[cfg(target_os = "android")]
pub(crate) use crate::android_bridge::{
    android_device_fallback_name, android_device_model, android_device_name,
    notify_overlay_clipboard_changed, notify_overlay_sync_status_changed, notify_startup_ready,
    set_lan_discovery_enabled, write_android_clipboard_text,
};

#[cfg(not(target_os = "android"))]
mod stubs {
    use crate::core::Result;

    use super::AndroidFileActionResult;

    /// Opens one Rust-validated file through Android's system app chooser or APK installer.
    pub fn open_android_clipboard_file_path(
        path: &std::path::Path,
    ) -> Result<AndroidFileActionResult> {
        let _ = path;
        Ok(AndroidFileActionResult {
            status: "unavailable".to_owned(),
            message: String::new(),
        })
    }

    /// Opens one externally downloaded SAF document URI through Android's system handler or APK installer.
    pub fn open_android_clipboard_uri(
        uri: &str,
        fallback_name: &str,
    ) -> Result<AndroidFileActionResult> {
        let _ = (uri, fallback_name);
        Ok(AndroidFileActionResult {
            status: "unavailable".to_owned(),
            message: String::new(),
        })
    }

    /// Exports one Rust-validated file through Android's system document picker.
    pub fn save_android_clipboard_file_path(
        path: &std::path::Path,
    ) -> Result<AndroidFileActionResult> {
        let _ = path;
        Ok(AndroidFileActionResult {
            status: "unavailable".to_owned(),
            message: String::new(),
        })
    }

    /// Writes one diagnostic stage to a stable Android logcat tag.
    pub fn log_android_file_action(stage: &str, message: impl AsRef<str>) {
        let _ = (stage, message);
    }

    pub fn apply_android_settings(settings: &crate::settings::AndroidSettings) -> Result<()> {
        let _ = settings;
        Ok(())
    }

    /// 原生模拟自动粘贴
    #[allow(dead_code)]
    pub fn perform_android_auto_paste() -> Result<bool> {
        Ok(false)
    }
}

#[cfg(not(target_os = "android"))]
pub use stubs::*;

/// 获取 Android 端各项权限与服务运行状态
#[tauri::command]
pub async fn get_android_permissions_status() -> Result<AndroidPermissionsStatus> {
    #[cfg(target_os = "android")]
    {
        tauri::async_runtime::spawn_blocking(crate::android_bridge::get_permissions_status)
            .await
            .map_err(|error| anyhow::anyhow!("Android permission check task failed: {error}"))?
    }
    #[cfg(not(target_os = "android"))]
    {
        Ok(AndroidPermissionsStatus {
            overlay_granted: true,
            notification_granted: true,
            battery_ignored: true,
            storage_granted: true,
            root_status: "unavailable".to_string(),
            overlay_service_running: false,
            clipboard_monitor_running: false,
            gesture_monitor_running: false,
            foreground_capture_running: false,
            mode: "basic".to_string(),
            mode_selected: true,
        })
    }
}

/// 请求跳转系统权限设置或授权
#[tauri::command]
pub async fn request_android_permission(kind: String) -> Result<()> {
    #[cfg(target_os = "android")]
    {
        crate::android_bridge::request_permission(&kind)
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = kind;
        Ok(())
    }
}

/// 最小化退回后台
#[tauri::command]
pub async fn minimize_android_app() -> Result<()> {
    #[cfg(target_os = "android")]
    {
        crate::android_bridge::minimize_app()
    }
    #[cfg(not(target_os = "android"))]
    {
        Ok(())
    }
}

/// 仅在用户明确操作时发起 Root 授权。
#[tauri::command]
pub async fn authorize_android_root() -> Result<AndroidRootResult> {
    #[cfg(target_os = "android")]
    {
        tauri::async_runtime::spawn_blocking(crate::android_bridge::authorize_root)
            .await
            .map_err(|error| anyhow::anyhow!("Android Root authorization task failed: {error}"))?
    }
    #[cfg(not(target_os = "android"))]
    {
        Ok(AndroidRootResult {
            success: false,
            root_status: "unavailable".to_string(),
            message: "Root is only available on Android".to_string(),
        })
    }
}

/// 切换 Android 完整/基础运行模式。
#[tauri::command]
pub async fn set_android_mode(mode: String) -> Result<AndroidModeResult> {
    #[cfg(target_os = "android")]
    {
        crate::android_bridge::set_mode(&mode)
    }
    #[cfg(not(target_os = "android"))]
    {
        Ok(AndroidModeResult {
            success: true,
            mode,
            message: String::new(),
        })
    }
}
