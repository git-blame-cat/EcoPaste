//! app data 目录解析的 Tauri `AppHandle` 入口，实际目录语义委托给 [`super::paths_base`]。

use std::path::{Path, PathBuf};

use anyhow::Context;
use tauri::{AppHandle, Manager};

use crate::core::Result;

pub use super::paths_base::{dir_size, AppPaths, StorageLocation};

/// 从 `AppHandle` 构建与当前构建模式匹配的纯路径解析器。
pub fn app_paths(app: &AppHandle) -> Result<AppPaths> {
    let dir = app
        .path()
        .app_local_data_dir()
        .context("failed to resolve app local data dir")?;
    let mut paths = AppPaths::new(dir, cfg!(dev));
    if let Ok(cache) = app.path().app_cache_dir() {
        paths = paths.with_cache_dir(cache);
    }
    Ok(paths)
}

/// `<app_local_data>/<env>`：固定启动锚点。自定义数据目录启用后，这里仍保留
/// `storage.json` 用于解析真实数据根。
#[allow(dead_code)]
pub fn bootstrap_dir(app: &AppHandle) -> Result<PathBuf> {
    Ok(app_paths(app)?.bootstrap_dir())
}

/// 默认数据根。未启用自定义数据目录时，真实数据仍落在 `<app_local_data>/<env>`。
pub fn default_data_dir(app: &AppHandle) -> Result<PathBuf> {
    Ok(app_paths(app)?.default_data_dir())
}

/// 用户选择父目录后创建 EcoPaste 自有数据子目录。
pub fn custom_data_dir(parent: &Path) -> PathBuf {
    super::paths_base::custom_data_dir(parent, cfg!(dev))
}

/// 返回当前真实数据根、默认数据根，以及是否处于自定义目录。
pub fn storage_location(app: &AppHandle) -> Result<StorageLocation> {
    app_paths(app)?.storage_location()
}

/// `<data_root>`：当前环境所有持久化位置的根；其下按语义拆分为 db、resources、
/// config 与 state。真实根由 bootstrap manifest 决定。
pub fn app_data_dir(app: &AppHandle) -> Result<PathBuf> {
    app_paths(app)?.app_data_dir()
}

/// 将当前真实数据根切换到指定目录。调用方负责在写入前完成数据迁移。
pub fn set_app_data_dir(app: &AppHandle, data_dir: PathBuf) -> Result<()> {
    app_paths(app)?.set_app_data_dir(data_dir)
}

/// 写入真实数据根 identity manifest，供迁移目标目录校验。
pub fn write_storage_identity(data_dir: &Path) -> Result<()> {
    super::paths_base::write_storage_identity_for_env(data_dir, cfg!(dev))
}

/// 校验目标目录是否可作为 EcoPaste 数据根：空目录允许使用，已有 identity 时必须匹配。
pub fn validate_storage_target(data_dir: &Path) -> Result<()> {
    super::paths_base::validate_storage_target_for_env(data_dir, cfg!(dev))
}

/// `<app_data_dir>/db`：SQLite 主库与 sidecar 的目录。
#[allow(dead_code)]
pub fn db_dir(app: &AppHandle) -> Result<PathBuf> {
    app_paths(app)?.db_dir()
}

/// `<app_data_dir>/resources`：图片、应用图标等资源文件的公共父目录。
pub fn resources_dir(app: &AppHandle) -> Result<PathBuf> {
    app_paths(app)?.resources_dir()
}

/// `<app_data_dir>/config`：用户偏好配置目录。
pub fn config_dir(app: &AppHandle) -> Result<PathBuf> {
    app_paths(app)?.config_dir()
}

/// `<app_data_dir>/state`：窗口位置等本机运行状态目录。
pub fn state_dir(app: &AppHandle) -> Result<PathBuf> {
    app_paths(app)?.state_dir()
}
