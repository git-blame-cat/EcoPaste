//! Pure directory resolution and storage manifest helpers without `tauri` or `cfg!(dev)`.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Context;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::core::Result;

/// SQLite 主库与 WAL / SHM sidecar 所在目录名，挂在数据根下。
const DB_DIR: &str = "db";
/// 资源文件（图片、应用图标）的公共父目录名，挂在数据根下。
const RESOURCES_DIR: &str = "resources";
/// 用户配置目录名，挂在数据根下。
const CONFIG_DIR: &str = "config";
/// 本机运行状态目录名，挂在数据根下。
const STATE_DIR: &str = "state";
/// 固定留在 `<app_local_data>/<env>` 的 bootstrap manifest 文件名。
const STORAGE_MANIFEST_FILENAME: &str = "storage.json";
/// 写入真实数据根的 identity manifest 文件名，用于识别 EcoPaste 数据目录。
const STORAGE_IDENTITY_FILENAME: &str = ".ecopaste-storage.json";
/// 用户选择父目录后创建的数据子目录名。
const CUSTOM_DATA_DIR_NAME: &str = "EcoPasteData";
/// 存储 manifest 格式版本。
const STORAGE_MANIFEST_VERSION: u16 = 1;

/// 开发环境数据子目录名（`tauri dev`）。
const DEV_ENV_DIR: &str = "dev";
/// 生产环境数据子目录名（`tauri build`）。
const PROD_ENV_DIR: &str = "prod";

/// Counts regular files under a data directory, omitting links and files removed mid-scan.
pub fn dir_size(root: &Path) -> Result<u64> {
    let mut total = 0;
    for entry in walkdir::WalkDir::new(root).follow_root_links(false) {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error)
                if error
                    .io_error()
                    .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
            {
                continue
            }
            Err(error) => return Err(anyhow::Error::from(error).into()),
        };
        if entry.file_type().is_file() {
            match entry.metadata() {
                Ok(metadata) => total += metadata.len(),
                Err(error)
                    if error
                        .io_error()
                        .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
                {
                    continue
                }
                Err(error) => return Err(anyhow::Error::from(error).into()),
            }
        }
    }
    Ok(total)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageLocation {
    pub current_path: String,
    pub default_path: String,
    pub is_custom: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StorageManifest {
    version: u16,
    environment: String,
    data_dir: PathBuf,
    updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StorageIdentity {
    version: u16,
    environment: String,
    created_at: DateTime<Utc>,
}

/// Pure application path resolver parameterized by local data root and dev/prod mode.
#[derive(Debug, Clone)]
pub struct AppPaths {
    base_local_data_dir: PathBuf,
    cache_dir: Option<PathBuf>,
    is_dev: bool,
}

impl AppPaths {
    /// Creates a pure path resolver anchored at `base_local_data_dir` for `is_dev`.
    pub fn new(base_local_data_dir: PathBuf, is_dev: bool) -> Self {
        Self {
            base_local_data_dir,
            cache_dir: None,
            is_dev,
        }
    }

    /// Attaches an explicit application cache directory for ephemeral sync previews.
    pub fn with_cache_dir(mut self, cache_dir: PathBuf) -> Self {
        self.cache_dir = Some(cache_dir);
        self
    }

    /// Returns the environment subdirectory name (`dev` or `prod`).
    pub const fn env_dir(&self) -> &'static str {
        env_dir_name(self.is_dev)
    }

    /// `<app_local_data>/<env>`：固定启动锚点。
    pub fn bootstrap_dir(&self) -> PathBuf {
        self.base_local_data_dir.join(self.env_dir())
    }

    /// 默认数据根。未启用自定义数据目录时，真实数据仍落在 `<app_local_data>/<env>`。
    pub fn default_data_dir(&self) -> PathBuf {
        self.bootstrap_dir()
    }

    /// 用户选择父目录后创建 EcoPaste 自有数据子目录。
    #[allow(dead_code)]
    pub fn custom_data_dir(&self, parent: &Path) -> PathBuf {
        custom_data_dir(parent, self.is_dev)
    }

    /// 返回当前真实数据根、默认数据根，以及是否处于自定义目录。
    pub fn storage_location(&self) -> Result<StorageLocation> {
        let current = self.app_data_dir()?;
        let default = self.default_data_dir();
        Ok(StorageLocation {
            is_custom: current != default,
            current_path: current.to_string_lossy().into_owned(),
            default_path: default.to_string_lossy().into_owned(),
        })
    }

    /// `<data_root>`：当前环境所有持久化位置的根；真实根由 bootstrap manifest 决定。
    pub fn app_data_dir(&self) -> Result<PathBuf> {
        let bootstrap = self.bootstrap_dir();
        let default = self.default_data_dir();
        let manifest_path = storage_manifest_path(&bootstrap);
        let env = self.env_dir();

        fs::create_dir_all(&bootstrap)
            .with_context(|| format!("failed to create bootstrap dir at {bootstrap:?}"))?;

        let manifest = match read_storage_manifest(&manifest_path) {
            Ok(Some(manifest)) => manifest,
            Ok(None) => {
                let manifest = storage_manifest(default.clone(), env);
                write_storage_manifest(&manifest_path, &manifest)?;
                manifest
            }
            Err(err) => {
                log::warn!("storage manifest unreadable, using default data dir: {err}");
                let manifest = storage_manifest(default.clone(), env);
                write_storage_manifest(&manifest_path, &manifest)?;
                manifest
            }
        };

        if manifest.environment != env || manifest.version != STORAGE_MANIFEST_VERSION {
            log::warn!("storage manifest metadata mismatch, using default data dir");
            let manifest = storage_manifest(default.clone(), env);
            write_storage_manifest(&manifest_path, &manifest)?;
            return Ok(default);
        }

        if !manifest.data_dir.exists() {
            log::warn!(
                "storage data dir {:?} is missing, falling back to default data dir",
                manifest.data_dir
            );
            let manifest = storage_manifest(default.clone(), env);
            write_storage_manifest(&manifest_path, &manifest)?;
            return Ok(default);
        }

        if manifest.data_dir != default {
            match has_valid_storage_identity(&manifest.data_dir, env) {
                Ok(true) => {}
                Ok(false) => {
                    log::warn!(
                        "storage data dir {:?} identity mismatch, falling back to default data dir",
                        manifest.data_dir
                    );
                    let manifest = storage_manifest(default.clone(), env);
                    write_storage_manifest(&manifest_path, &manifest)?;
                    return Ok(default);
                }
                Err(err) => {
                    log::warn!(
                        "storage data dir {:?} identity unreadable, falling back to default data dir: {err}",
                        manifest.data_dir
                    );
                    let manifest = storage_manifest(default.clone(), env);
                    write_storage_manifest(&manifest_path, &manifest)?;
                    return Ok(default);
                }
            }
        }

        Ok(manifest.data_dir)
    }

    /// 将当前真实数据根切换到指定目录。调用方负责在写入前完成数据迁移。
    pub fn set_app_data_dir(&self, data_dir: PathBuf) -> Result<()> {
        let bootstrap = self.bootstrap_dir();
        fs::create_dir_all(&bootstrap)
            .with_context(|| format!("failed to create bootstrap dir at {bootstrap:?}"))?;

        write_storage_identity_for_env(&data_dir, self.is_dev)?;
        write_storage_manifest(
            &storage_manifest_path(&bootstrap),
            &storage_manifest(data_dir, self.env_dir()),
        )
    }

    /// `<app_data_dir>/db`：SQLite 主库与 sidecar 的目录。
    pub fn db_dir(&self) -> Result<PathBuf> {
        Ok(self.app_data_dir()?.join(DB_DIR))
    }

    /// `<app_data_dir>/resources`：图片、应用图标等资源文件的公共父目录。
    pub fn resources_dir(&self) -> Result<PathBuf> {
        Ok(self.app_data_dir()?.join(RESOURCES_DIR))
    }

    /// `<app_data_dir>/config`：用户偏好配置目录。
    pub fn config_dir(&self) -> Result<PathBuf> {
        Ok(self.app_data_dir()?.join(CONFIG_DIR))
    }

    /// `<app_data_dir>/state`：窗口位置等本机运行状态目录。
    pub fn state_dir(&self) -> Result<PathBuf> {
        Ok(self.app_data_dir()?.join(STATE_DIR))
    }

    /// Returns the configured application cache directory.
    pub fn cache_dir(&self) -> Result<PathBuf> {
        self.cache_dir
            .clone()
            .context("failed to resolve app cache dir")
            .map_err(Into::into)
    }
}

/// Returns `dev` or `prod` according to `is_dev`.
pub const fn env_dir_name(is_dev: bool) -> &'static str {
    if is_dev {
        DEV_ENV_DIR
    } else {
        PROD_ENV_DIR
    }
}

/// 用户选择父目录后创建 EcoPaste 自有数据子目录。
pub fn custom_data_dir(parent: &Path, is_dev: bool) -> PathBuf {
    parent.join(CUSTOM_DATA_DIR_NAME).join(env_dir_name(is_dev))
}

/// 写入真实数据根 identity manifest，供迁移目标目录校验。
pub fn write_storage_identity_for_env(data_dir: &Path, is_dev: bool) -> Result<()> {
    fs::create_dir_all(data_dir)
        .with_context(|| format!("failed to create storage dir at {data_dir:?}"))?;
    let identity = StorageIdentity {
        version: STORAGE_MANIFEST_VERSION,
        environment: env_dir_name(is_dev).to_owned(),
        created_at: Utc::now(),
    };
    let path = data_dir.join(STORAGE_IDENTITY_FILENAME);
    let json =
        serde_json::to_string_pretty(&identity).context("failed to serialize storage identity")?;

    fs::write(&path, json).with_context(|| format!("failed to write storage identity {path:?}"))?;
    Ok(())
}

/// 校验目标目录是否可作为 EcoPaste 数据根：空目录允许使用，已有 identity 时必须匹配。
pub fn validate_storage_target_for_env(data_dir: &Path, is_dev: bool) -> Result<()> {
    let env = env_dir_name(is_dev);
    let identity_path = data_dir.join(STORAGE_IDENTITY_FILENAME);
    if identity_path.exists() {
        let content = fs::read_to_string(&identity_path)
            .with_context(|| format!("failed to read storage identity {identity_path:?}"))?;
        let identity: StorageIdentity =
            serde_json::from_str(&content).context("failed to parse storage identity")?;
        if identity.version == STORAGE_MANIFEST_VERSION && identity.environment == env {
            return Ok(());
        }

        return Err(anyhow::anyhow!("目标目录不是当前环境的 EcoPaste 数据目录").into());
    }

    if data_dir.exists()
        && fs::read_dir(data_dir)
            .with_context(|| format!("failed to read storage target {data_dir:?}"))?
            .next()
            .is_some()
    {
        return Err(anyhow::anyhow!("目标 EcoPaste 数据目录已存在且不是有效数据目录").into());
    }

    Ok(())
}

fn storage_manifest_path(bootstrap: &Path) -> PathBuf {
    bootstrap.join(STORAGE_MANIFEST_FILENAME)
}

fn storage_manifest(data_dir: PathBuf, environment: &str) -> StorageManifest {
    StorageManifest {
        version: STORAGE_MANIFEST_VERSION,
        environment: environment.to_owned(),
        data_dir,
        updated_at: Utc::now(),
    }
}

fn read_storage_manifest(path: &Path) -> Result<Option<StorageManifest>> {
    if !path.exists() {
        return Ok(None);
    }

    let content = fs::read_to_string(path).with_context(|| format!("failed to read {path:?}"))?;
    Ok(Some(
        serde_json::from_str(&content).with_context(|| format!("failed to parse {path:?}"))?,
    ))
}

fn write_storage_manifest(path: &Path, manifest: &StorageManifest) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create manifest dir at {parent:?}"))?;
    }

    let json =
        serde_json::to_string_pretty(manifest).context("failed to serialize storage manifest")?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, json).with_context(|| format!("failed to write {tmp:?}"))?;
    fs::rename(&tmp, path).with_context(|| format!("failed to promote {tmp:?} to {path:?}"))?;
    Ok(())
}

fn has_valid_storage_identity(data_dir: &Path, environment: &str) -> Result<bool> {
    let identity_path = data_dir.join(STORAGE_IDENTITY_FILENAME);
    if !identity_path.exists() {
        return Ok(false);
    }

    let content = fs::read_to_string(&identity_path)
        .with_context(|| format!("failed to read storage identity {identity_path:?}"))?;
    let identity: StorageIdentity =
        serde_json::from_str(&content).context("failed to parse storage identity")?;
    Ok(identity.version == STORAGE_MANIFEST_VERSION && identity.environment == environment)
}
