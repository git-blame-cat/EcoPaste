//! 列表与单条剪贴板记录查询、展示元数据组装与可用动作计算。

use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::Instant;

use chrono::{Datelike, Local};
use serde::Serialize;
use sqlx::SqlitePool;
use tauri::{AppHandle, Manager};

use super::item_actions::resolve_managed_file_content;
use super::preview::{is_image_path, resolve_file_icon_path};
use super::{
    sanitize_css_color, validate_image_file_name, AppIconStore, FileIconStore, ImageStore,
};
use crate::core::Result;
use crate::db::items::find_item_for_list_by_id;
use crate::db::models::{
    ClipboardAction, ClipboardItem, ClipboardItemQuery, ClipboardKind, ClipboardSubKind, FileEntry,
};
use crate::db::DatabaseState;
use crate::settings::SettingsStore;
use crate::sync::{SyncItemStatus, SyncManager};

/// 列表查询的一页结果：顶页项 + 当前过滤下的总数 + 是否还有下一页 + 初始同步徽标快照。
/// 一次 IPC 同时返回卡片与首帧同步状态，消除前端先渲染灰态再二次拉取状态的闪烁窗口。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipboardItemPage {
    pub list: Vec<ClipboardItem>,
    pub total: i64,
    pub has_more: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sync_statuses: Vec<SyncItemStatus>,
}

/// 单条查询结果：展开 [`ClipboardItem`] 并附带当前同步徽标状态。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipboardItemResponse {
    #[serde(flatten)]
    pub item: ClipboardItem,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sync_status: Option<SyncItemStatus>,
}

async fn load_initial_sync_statuses(
    app: &AppHandle,
    sync_enabled: bool,
    item_ids: &[String],
) -> Vec<SyncItemStatus> {
    if !sync_enabled || item_ids.is_empty() {
        return Vec::new();
    }
    let Some(manager) = app.try_state::<Arc<SyncManager>>() else {
        return Vec::new();
    };
    match manager.item_statuses(item_ids).await {
        Ok(statuses) => statuses,
        Err(error) => {
            log::warn!("load initial clipboard item sync statuses failed: {error:#}");
            Vec::new()
        }
    }
}

/// 列表查询编排：查询当前页、补齐展示元数据与首帧同步状态。
pub(crate) async fn list_clipboard_items_page(
    app: &AppHandle,
    db: &DatabaseState,
    image_store: &ImageStore,
    app_icon_store: &AppIconStore,
    file_icon_store: &FileIconStore,
    query: Option<ClipboardItemQuery>,
) -> Result<ClipboardItemPage> {
    static FIRST_PAGE_LOGGED: AtomicBool = AtomicBool::new(false);
    let started_at = Instant::now();
    let pool = db.pool().await;
    let q = query.unwrap_or_default();
    let (mut items, total) = crate::db::items::query_items_page(&pool, &q).await?;
    let query_ms = started_at.elapsed().as_millis();
    let now = Local::now();
    let settings = app.state::<SettingsStore>().snapshot();
    let file_entry_limit = settings.clipboard.display.file_entry_limit();
    let redact_sensitive = settings.clipboard.sensitive.redact_secrets;
    let item_ids = items.iter().map(|item| item.id.clone()).collect::<Vec<_>>();
    let sync_statuses = load_initial_sync_statuses(app, settings.sync.enabled, &item_ids).await;
    let external_ids: std::collections::HashSet<&str> = sync_statuses
        .iter()
        .filter(|status| status.local_state == crate::sync::SyncLocalContentState::External)
        .map(|status| status.item_id.as_str())
        .collect();
    let local_device_id = app
        .try_state::<Arc<SyncManager>>()
        .map(|manager| manager.local_source_device().0);
    for item in &mut items {
        item.source_device_is_local = local_device_id
            .as_ref()
            .is_some_and(|id| item.source_device_id.as_deref() == Some(id.as_str()));
        resolve_managed_file_content(app, item)?;
        attach_source_app_icon_path(app_icon_store, item);
        attach_file_entries(&pool, file_icon_store, item, file_entry_limit).await?;
        attach_image_thumbnail_path(image_store, item).await?;
        attach_color_preview(item);
        attach_display_created_at(item, &now);
        redact_sensitive_list_item(item, redact_sensitive);
        item.available_actions =
            compute_available_actions(item, external_ids.contains(item.id.as_str()));
    }
    let has_more = q.offset + (items.len() as i64) < total;
    if !FIRST_PAGE_LOGGED.swap(true, Ordering::Relaxed) {
        let total_ms = started_at.elapsed().as_millis();
        log::info!(
            "startup timing: stage=first-history-page rows={} total={} queryMs={query_ms} enrichMs={} totalMs={total_ms}",
            items.len(),
            total,
            total_ms.saturating_sub(query_ms)
        );
    }
    Ok(ClipboardItemPage {
        list: items,
        total,
        has_more,
        sync_statuses,
    })
}

/// 单条列表项查询编排：用于事件驱动增量刷新。
pub(crate) async fn get_clipboard_item_response(
    app: &AppHandle,
    db: &DatabaseState,
    image_store: &ImageStore,
    app_icon_store: &AppIconStore,
    file_icon_store: &FileIconStore,
    id: &str,
) -> Result<Option<ClipboardItemResponse>> {
    let pool = db.pool().await;
    let Some(mut item) = find_item_for_list_by_id(&pool, id).await? else {
        return Ok(None);
    };
    let local_device_id = app
        .try_state::<Arc<SyncManager>>()
        .map(|manager| manager.local_source_device().0);
    item.source_device_is_local = local_device_id
        .as_ref()
        .is_some_and(|device_id| item.source_device_id.as_deref() == Some(device_id.as_str()));
    resolve_managed_file_content(app, &mut item)?;
    let settings = app.state::<SettingsStore>().snapshot();
    let file_entry_limit = settings.clipboard.display.file_entry_limit();
    let redact_sensitive = settings.clipboard.sensitive.redact_secrets;
    attach_source_app_icon_path(app_icon_store, &mut item);
    attach_file_entries(&pool, file_icon_store, &mut item, file_entry_limit).await?;
    attach_image_thumbnail_path(image_store, &mut item).await?;
    attach_color_preview(&mut item);
    attach_display_created_at(&mut item, &Local::now());
    redact_sensitive_list_item(&mut item, redact_sensitive);
    let sync_status =
        load_initial_sync_statuses(app, settings.sync.enabled, std::slice::from_ref(&item.id))
            .await
            .into_iter()
            .next();
    let downloaded_externally = sync_status
        .as_ref()
        .is_some_and(|status| status.local_state == crate::sync::SyncLocalContentState::External);
    item.available_actions = compute_available_actions(&item, downloaded_externally);
    Ok(Some(ClipboardItemResponse { item, sync_status }))
}

/// 为 image 条目补齐缩略图绝对路径，前端可直接渲染。
/// 历史脏数据（非 `<hash>.png`）或缩略图生成失败时降级为 `None`，不影响列表返回。
async fn attach_image_thumbnail_path(store: &ImageStore, item: &mut ClipboardItem) -> Result<()> {
    if item.files_preview_kind == Some(crate::db::models::FilesPreviewKind::ImagePreview) {
        if let Some(entry) = item
            .file_entries
            .as_deref()
            .and_then(|entries| entries.first())
        {
            if let Ok(path) = store.file_thumbnail_for_list(std::path::Path::new(&entry.path)) {
                item.image_thumbnail_path = path.to_str().map(str::to_owned);
            }
        }
        return Ok(());
    }
    if item.kind != ClipboardKind::Image {
        return Ok(());
    }

    if validate_image_file_name(&item.content).is_err() {
        item.image_thumbnail_path = None;
        return Ok(());
    }

    let file_name = item.content.clone();
    let thumb_path = store.thumbnail_path(&file_name);
    let thumb_exists = thumb_path.exists();

    let immediate_path = if thumb_exists {
        thumb_path
    } else {
        store.origin_path(&file_name)
    };

    item.image_thumbnail_path = immediate_path.to_str().map(str::to_owned);

    // 缩略图不存在时后台异步预热，避免把大图缩放阻塞在列表/单条查询的返回路径上。
    if !thumb_exists {
        let store = store.clone();
        tauri::async_runtime::spawn(async move {
            if let Err(err) = store.ensure_thumbnail(&file_name).await {
                log::warn!("ensure image thumbnail failed for {:?}: {err}", file_name);
            }
        });
    }

    Ok(())
}

/// 把 `clipboard_apps.icon_file` 解析为磁盘绝对路径写回 [`ClipboardItem::source_app_icon_path`]，
/// utf-8 转换失败时直接置 `None`（前端可降级到首字母占位）。
pub(super) fn attach_source_app_icon_path(store: &AppIconStore, item: &mut ClipboardItem) {
    item.source_app_icon_path = item
        .source_app_icon_file
        .as_deref()
        .and_then(|name| store.icon_path(name).to_str().map(str::to_owned));
}

/// 仅当 `sub_kind = Color` 时，把 `summary`（或 `content` 兜底）规范化为可信 CSS 颜色串
/// 写入 `color_preview`，前端无需再自行校验即可塞 `style.background`。
fn attach_color_preview(item: &mut ClipboardItem) {
    if item.sub_kind != Some(ClipboardSubKind::Color) {
        return;
    }

    let source = item.summary.as_deref().unwrap_or(&item.content);
    item.color_preview = sanitize_css_color(source);
}

/// 按当前设置对敏感文本列表项返回脱敏摘要，避免前端列表暴露完整凭据。
fn redact_sensitive_list_item(item: &mut ClipboardItem, redact_sensitive: bool) {
    if !redact_sensitive || !item.is_sensitive || item.kind != ClipboardKind::Text {
        return;
    }

    if let Some(summary) = item.summary.as_mut() {
        *summary = mask_sensitive_text(summary);
    }
    if !item.content.is_empty() {
        item.content = mask_sensitive_text(&item.content);
    }
    item.color_preview = None;
}

/// 生成敏感文本遮罩：每行保留头尾少量字符，中间以星号替换。
pub(super) fn mask_sensitive_text(text: &str) -> String {
    text.split('\n')
        .map(mask_sensitive_line)
        .collect::<Vec<_>>()
        .join("\n")
}

/// 遮罩单行敏感文本；短文本全量替换，长文本保留前后 4 个字符。
fn mask_sensitive_line(line: &str) -> String {
    const VISIBLE_EDGE_CHARS: usize = 4;
    const MAX_MASK_CHARS: usize = 8;

    let chars: Vec<char> = line.chars().collect();
    let len = chars.len();
    if len == 0 {
        return String::new();
    }
    if len <= VISIBLE_EDGE_CHARS * 2 {
        return "*".repeat(len);
    }

    let head = chars[..VISIBLE_EDGE_CHARS].iter().collect::<String>();
    let tail = chars[len - VISIBLE_EDGE_CHARS..].iter().collect::<String>();
    let mask_len = (len - VISIBLE_EDGE_CHARS * 2).min(MAX_MASK_CHARS);

    [head, "*".repeat(mask_len), tail].concat()
}

/// 把 `created_at`（UTC）按本地时区做三档展示格式化：
/// 今天 → `HH:mm`，今年内 → `MM-DD HH:mm`，跨年 → `YYYY-MM-DD HH:mm`。
/// `now` 由调用方在批处理外取一次，避免列表内逐条 syscall。
fn attach_display_created_at(item: &mut ClipboardItem, now: &chrono::DateTime<Local>) {
    let local = item.created_at.with_timezone(&Local);
    let today = now.date_naive() == local.date_naive();
    let same_year = now.year() == local.year();

    item.display_created_at = if today {
        local.format("%H:%M").to_string()
    } else if same_year {
        local.format("%m-%d %H:%M").to_string()
    } else {
        local.format("%Y-%m-%d %H:%M").to_string()
    };
}

/// 按 `kind` / `sub_kind` 计算右键菜单可用动作，按建议展示顺序返回。
/// 前端只负责把每个动作映射成 `MenuItemOptions`（文案 + 快捷键），
/// 不再自行判定「能否打开链接 / 是否文件可揭示」等业务规则。
pub(crate) fn compute_available_actions(
    item: &ClipboardItem,
    downloaded_externally: bool,
) -> Vec<ClipboardAction> {
    let mut actions = Vec::with_capacity(10);

    let external_local_files = cfg!(not(target_os = "android"))
        && downloaded_externally
        && item.kind == ClipboardKind::Files;
    if item.remote_file_state.is_some() && !external_local_files {
        actions.push(ClipboardAction::ToggleFavorite);
        actions.push(ClipboardAction::TogglePinned);
        actions.push(ClipboardAction::EditNote);
        actions.push(ClipboardAction::Delete);
        return actions;
    }

    actions.push(ClipboardAction::Paste);

    match item.kind {
        ClipboardKind::Text => actions.push(ClipboardAction::PasteAsPlainText),
        ClipboardKind::Files => actions.push(ClipboardAction::PasteAsPath),
        ClipboardKind::Image => {}
    }

    actions.push(ClipboardAction::Copy);
    if item.kind == ClipboardKind::Image {
        actions.push(ClipboardAction::SaveImage);
    }

    match item.sub_kind {
        Some(ClipboardSubKind::Url) => actions.push(ClipboardAction::OpenLink),
        Some(ClipboardSubKind::Email) => actions.push(ClipboardAction::SendEmail),
        _ => {}
    }

    let can_reveal =
        item.kind == ClipboardKind::Files || item.sub_kind == Some(ClipboardSubKind::Path);
    if can_reveal {
        #[cfg(target_os = "macos")]
        actions.push(ClipboardAction::RevealInFinder);
        #[cfg(target_os = "windows")]
        actions.push(ClipboardAction::RevealInExplorer);
    }

    actions.push(ClipboardAction::ToggleFavorite);
    actions.push(ClipboardAction::TogglePinned);
    actions.push(ClipboardAction::EditNote);
    actions.push(ClipboardAction::Delete);

    actions
}

/// 为 files 条目按设置组装前若干项 [`FileEntry`]：
/// 路径 / 文件名 / 目录标记 / 图片标记 / icon 绝对路径，前端直接渲染。
/// 非 files 条目或无路径时保持 `file_entries = None`。
async fn attach_file_entries(
    pool: &SqlitePool,
    store: &FileIconStore,
    item: &mut ClipboardItem,
    limit: usize,
) -> Result<()> {
    if item.kind != ClipboardKind::Files {
        return Ok(());
    }

    let paths: Vec<&str> = item
        .content
        .split('\n')
        .filter(|p| !p.is_empty())
        .take(limit)
        .collect();
    if paths.is_empty() {
        return Ok(());
    }

    let types: Vec<&str> = item
        .file_types
        .as_deref()
        .unwrap_or("")
        .split(',')
        .collect();

    let mut entries = Vec::with_capacity(paths.len());
    let is_remote = item.remote_file_state.is_some();
    for (index, path) in paths.iter().enumerate() {
        let (icon_path, exists) = if is_remote {
            (None, false)
        } else {
            resolve_file_icon_path(pool, store, path, item.file_types.as_deref(), index, false)
                .await?
        };
        let is_dir = types.get(index).copied() == Some("d");
        let name = std::path::Path::new(path)
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_owned)
            .unwrap_or_else(|| (*path).to_owned());
        let is_image = !is_dir && is_image_path(path);

        entries.push(FileEntry {
            entry_key: format!("{index}:{path}"),
            path: (*path).to_owned(),
            name,
            is_dir,
            is_image,
            exists,
            is_remote,
            icon_path,
        });
    }

    item.file_entries = Some(entries);
    item.files_preview_kind = Some(match item.file_entries.as_deref() {
        Some([only]) if only.is_image && only.exists => {
            crate::db::models::FilesPreviewKind::ImagePreview
        }
        _ => crate::db::models::FilesPreviewKind::List,
    });
    Ok(())
}
