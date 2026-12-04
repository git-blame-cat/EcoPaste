//! 设置持久化。
//!
//! - 落盘位置：`<app_data_dir>/config/settings.json`（dev/prod 由 `core::paths` 的环境子目录隔离）。
//! - 写入流程：先写到 `settings.json.tmp`，再原子替换主文件，避免中途断电留下半截 JSON。
//! - 缺字段兼容：`Settings` 各结构体都 `#[serde(default)]`，新版本新增字段不影响旧文件。

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use anyhow::Context;
use tokio::sync::watch;

use crate::core::paths_base::AppPaths;
use crate::core::{AppError, Result};

use super::model::{
    Language, Settings, WINDOW_OPEN_GROUP_PREFIX, WINDOW_OPEN_SELECTION_ALL,
    WINDOW_OPEN_SELECTION_PRESERVE,
};

const FILENAME: &str = "settings.json";
const MAX_JSON_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

pub struct SettingsStore {
    path: RwLock<PathBuf>,
    current: RwLock<Settings>,
    default_locale: Option<String>,
    change_revision: watch::Sender<u64>,
}

impl SettingsStore {
    /// Creates a settings store backed by `paths.config_dir()` using `default_locale` for first-run defaults.
    pub fn new_for_paths(paths: &AppPaths, default_locale: Option<&str>) -> Result<Self> {
        let dir = paths.config_dir()?;
        Self::new_in_dir(&dir, default_locale)
    }

    /// Creates a settings store backed by `dir/settings.json` using `default_locale` for first-run defaults.
    pub fn new_in_dir(dir: &Path, default_locale: Option<&str>) -> Result<Self> {
        fs::create_dir_all(dir).with_context(|| format!("failed to create dir at {dir:?}"))?;

        let path = dir.join(FILENAME);
        let default_locale = default_locale.map(str::to_owned);

        let current = match load_from_disk(&path) {
            Some(settings) => settings,
            None => {
                // 真·首次启动：用系统 locale 推导默认语言并落盘，之后所有读取都走常规分支。
                let settings = default_settings_with_system_locale(default_locale.as_deref());
                if let Err(err) = write_atomic(&path, &settings) {
                    log::warn!("persist first-run settings failed: {err}");
                }
                settings
            }
        };
        log::info!("settings store ready at {path:?}");
        let (change_revision, _) = watch::channel(0);

        Ok(Self {
            path: RwLock::new(path),
            current: RwLock::new(current),
            default_locale,
            change_revision,
        })
    }

    pub fn snapshot(&self) -> Settings {
        self.current.read().expect("settings poisoned").clone()
    }

    /// Subscribes to committed settings changes without polling the settings file or snapshot.
    pub fn subscribe_changes(&self) -> watch::Receiver<u64> {
        self.change_revision.subscribe()
    }

    /// 恢复默认设置并落盘，返回新的完整快照。
    pub fn reset(&self) -> Result<Settings> {
        let next = default_settings_with_system_locale(self.default_locale.as_deref());

        let path = self.path();
        write_atomic(&path, &next)?;
        *self.current.write().expect("settings poisoned") = next.clone();
        self.notify_changed();
        Ok(next)
    }

    /// 用 JSON patch 深度合并到当前设置，落盘后返回新快照。
    /// patch 必须是 object；非 object 视为「整个替换」语义不友好，直接报错。
    pub fn update(&self, patch: serde_json::Value) -> Result<Settings> {
        if !patch.is_object() {
            return Err(AppError::Other(anyhow::anyhow!(
                "settings patch must be a JSON object"
            )));
        }

        let mut guard = self.current.write().expect("settings poisoned");

        let mut merged = serde_json::to_value(&*guard)
            .context("failed to serialize current settings for merge")?;
        deep_merge(&mut merged, patch);

        let next: Settings = serde_json::from_value(merged)
            .map_err(|err| AppError::Other(anyhow::anyhow!("invalid settings patch: {err}")))?;

        validate_settings(&next)?;

        let path = self.path();
        write_atomic(&path, &next)?;
        *guard = next.clone();
        drop(guard);
        self.notify_changed();
        Ok(next)
    }

    /// Reads and validates a settings file without modifying current state on disk or in memory.
    pub fn validate_file(path: &Path) -> Result<Settings> {
        let content =
            fs::read_to_string(path).with_context(|| format!("failed to read {path:?}"))?;
        let next: Settings = serde_json::from_str(&content)
            .map_err(|err| AppError::Other(anyhow::anyhow!("invalid settings file: {err}")))?;

        validate_settings(&next)?;
        Ok(next)
    }

    /// 用完整设置文件替换当前设置；覆盖导入专用。
    pub fn replace_from_file(&self, path: &Path) -> Result<Settings> {
        let next = Self::validate_file(path)?;

        let path = self.path();
        write_atomic(&path, &next)?;
        *self.current.write().expect("settings poisoned") = next.clone();
        self.notify_changed();
        Ok(next)
    }

    /// 数据目录热切换后重新绑定设置文件，并把新路径里的设置加载进内存。
    pub fn rebase_for_paths(&self, paths: &AppPaths) -> Result<Settings> {
        let dir = paths.config_dir()?;
        self.rebase_in_dir(&dir)
    }

    /// Rebinds settings storage to `dir/settings.json` and reloads its contents.
    pub fn rebase_in_dir(&self, dir: &Path) -> Result<Settings> {
        fs::create_dir_all(dir).with_context(|| format!("failed to create dir at {dir:?}"))?;
        let path = dir.join(FILENAME);
        let current = match load_from_disk(&path) {
            Some(settings) => settings,
            None => {
                let settings = default_settings_with_system_locale(self.default_locale.as_deref());
                write_atomic(&path, &settings)?;
                settings
            }
        };

        *self.path.write().expect("settings path poisoned") = path;
        *self.current.write().expect("settings poisoned") = current.clone();
        self.notify_changed();
        Ok(current)
    }

    fn notify_changed(&self) {
        self.change_revision.send_modify(|revision| {
            *revision = revision.wrapping_add(1);
        });
    }

    fn path(&self) -> PathBuf {
        self.path.read().expect("settings path poisoned").clone()
    }
}

/// 生成默认设置，并沿用首次启动的系统语言推导规则。
fn default_settings_with_system_locale(system_locale: Option<&str>) -> Settings {
    let mut settings = Settings::default();
    if let Some(tag) = system_locale {
        settings.appearance.language = Language::from_system_locale(tag);
        log::info!(
            "default settings language from locale {tag}: {:?}",
            settings.appearance.language
        );
    }
    settings
}

/// 返回 `None` 表示主文件不存在（首次启动），调用方据此走「初始化默认」分支；
/// 读取过程中遇到 IO/解析错误会打 warn，并返回 `Settings::default()` 包装在 `Some` 里——
/// 这条路径表示「文件存在但坏了」，不要当成首次启动覆盖系统 locale。
fn load_from_disk(path: &Path) -> Option<Settings> {
    if !path.exists() {
        return None;
    }

    match fs::read_to_string(path).and_then(|content| {
        serde_json::from_str::<Settings>(&content)
            .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))
    }) {
        Ok(settings) => Some(settings),
        Err(err) => {
            log::warn!("settings file {path:?} unreadable, using defaults: {err}");
            Some(Settings::default())
        }
    }
}

/// 写入策略：把新内容写到 tmp 后 rename 成主文件；rename 在同一文件系统下是原子的。
fn write_atomic(path: &Path, settings: &Settings) -> Result<()> {
    let json = serde_json::to_string_pretty(settings).context("failed to serialize settings")?;

    let tmp = path.with_extension("json.tmp");
    {
        let mut file = fs::File::create(&tmp)
            .with_context(|| format!("failed to create tmp settings at {tmp:?}"))?;
        file.write_all(json.as_bytes())
            .with_context(|| format!("failed to write tmp settings at {tmp:?}"))?;
        file.sync_all().ok();
    }
    fs::rename(&tmp, path)
        .with_context(|| format!("failed to promote tmp settings to {path:?}"))?;
    Ok(())
}

/// 校验设置之间的跨字段约束，避免非法配置写入磁盘。
fn validate_settings(settings: &Settings) -> Result<()> {
    let history = &settings.clipboard.history;
    if history.max_storage_bytes > MAX_JSON_SAFE_INTEGER {
        return Err(AppError::Other(anyhow::anyhow!(
            "local storage limit exceeds the supported range"
        )));
    }
    if history.storage_check_min_interval_minutes == 0
        || history.storage_fallback_interval_minutes < history.storage_check_min_interval_minutes
    {
        return Err(AppError::Other(anyhow::anyhow!(
            "local storage fallback interval must not be shorter than the minimum check interval"
        )));
    }
    ecopaste_sync_protocol::QuotaPolicy::new(
        history.storage_cleanup_trigger_percent,
        history.storage_cleanup_target_percent,
    )
    .map_err(|error| AppError::Other(error.into()))?;
    validate_window_open_group(&settings.clipboard.window.select_group_on_open)?;
    validate_android_gesture(&settings.android.gesture)?;
    validate_sync(&settings.sync)?;

    let open_clipboard = normalize_shortcut_value(&settings.shortcuts.open_clipboard);
    let open_preference = normalize_shortcut_value(&settings.shortcuts.open_preference);

    if open_clipboard.is_empty() || open_preference.is_empty() {
        return Ok(());
    }

    if open_clipboard == open_preference {
        return Err(AppError::Other(anyhow::anyhow!(
            "global shortcuts must be unique"
        )));
    }

    Ok(())
}

fn validate_sync(sync: &super::model::SyncSettings) -> Result<()> {
    if sync.server_direct_addresses.len() > 16 || sync.server_relay_urls.len() > 8 {
        return Err(AppError::Other(anyhow::anyhow!(
            "sync server has too many addresses"
        )));
    }
    if sync
        .server_direct_addresses
        .iter()
        .chain(sync.server_relay_urls.iter())
        .any(|value| value.contains(['\n', '\r']) || value.len() > 512)
    {
        return Err(AppError::Other(anyhow::anyhow!(
            "sync server address is invalid"
        )));
    }
    if sync.cloud_relay_mode == super::model::CloudRelayMode::Custom
        && sync
            .server_relay_urls
            .iter()
            .all(|value| value.trim().is_empty())
    {
        return Err(AppError::Other(anyhow::anyhow!(
            "custom cloud relay mode requires at least one relay URL"
        )));
    }
    Ok(())
}

fn validate_android_gesture(gesture: &super::model::AndroidGesture) -> Result<()> {
    let widths = [gesture.left_width_dp, gesture.right_width_dp];
    let heights = [gesture.left_height_dp, gesture.right_height_dp];

    if widths.iter().any(|value| !(0..=180).contains(value)) {
        return Err(AppError::Other(anyhow::anyhow!(
            "Android gesture width must be between 0dp and 180dp"
        )));
    }

    if heights.iter().any(|value| !(0..=96).contains(value)) {
        return Err(AppError::Other(anyhow::anyhow!(
            "Android gesture height must be between 0dp and 96dp"
        )));
    }

    if !(30..=90).contains(&gesture.popup_height_percent) {
        return Err(AppError::Other(anyhow::anyhow!(
            "Android gesture popup height must be between 30% and 90%"
        )));
    }

    Ok(())
}

/// 校验打开剪贴板窗口时选中分组的字符串编码，避免非法设置值落盘。
fn validate_window_open_group(value: &str) -> Result<()> {
    if value == WINDOW_OPEN_SELECTION_PRESERVE || value == WINDOW_OPEN_SELECTION_ALL {
        return Ok(());
    }

    let Some(group_id) = value.strip_prefix(WINDOW_OPEN_GROUP_PREFIX) else {
        return Err(AppError::Other(anyhow::anyhow!(
            "open group selection is invalid"
        )));
    };

    if group_id.trim().is_empty() {
        return Err(AppError::Other(anyhow::anyhow!(
            "open group selection is invalid"
        )));
    }

    Ok(())
}

/// 归一化快捷键字面量，供跨字段校验忽略大小写和多余空白。
fn normalize_shortcut_value(value: &str) -> String {
    value
        .split('+')
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>()
        .join("+")
}

fn deep_merge(base: &mut serde_json::Value, patch: serde_json::Value) {
    match (base, patch) {
        (serde_json::Value::Object(base_map), serde_json::Value::Object(patch_map)) => {
            for (k, v) in patch_map {
                match base_map.get_mut(&k) {
                    Some(existing) if existing.is_object() && v.is_object() => {
                        deep_merge(existing, v);
                    }
                    _ => {
                        base_map.insert(k, v);
                    }
                }
            }
        }
        (slot, patch) => {
            *slot = patch;
        }
    }
}
