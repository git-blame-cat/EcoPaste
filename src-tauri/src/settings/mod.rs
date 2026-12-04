//! 应用设置：单一真相源放在 `SettingsStore`，前端通过 `get_settings` / `update_settings` 命令访问。
//!
//! 启动顺序：`init` 先建 store 并 manage 进 Tauri State，其它子系统（如全局快捷键）按需读取初始值。

pub use ecopaste_core::settings::*;

use tauri::{AppHandle, Manager};

use crate::core::Result;

/// Initializes `SettingsStore` from the resolved Tauri application config directory.
pub fn init(app: &AppHandle) -> Result<Settings> {
    let paths = crate::core::paths::app_paths(app)?;
    let locale = tauri_plugin_os::locale();
    let store = SettingsStore::new_for_paths(&paths, locale.as_deref())?;
    let initial = store.snapshot();
    app.manage(store);
    Ok(initial)
}

/// Rebinds `SettingsStore` after switching the active Tauri application data directory.
pub fn rebase(app: &AppHandle, store: &SettingsStore) -> Result<Settings> {
    let paths = crate::core::paths::app_paths(app)?;
    store.rebase_for_paths(&paths)
}
