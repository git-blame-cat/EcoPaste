//! 剪贴板历史条目的删除、清理、备注、分组、保存图片与外链/文件打开编排。

use std::sync::Arc;

use chrono::Local;
use serde::Serialize;
use sqlx::SqlitePool;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_dialog::DialogExt;

use super::{validate_image_file_name, ImageStore, CLIPBOARD_UPDATED_EVENT};
use crate::core::{AppError, Result};
use crate::db::items::{clear_items, find_item_by_id};
use crate::db::models::{ClipboardItem, ClipboardKind};
use crate::db::DatabaseState;
use crate::settings::SettingsStore;
use crate::window;

/// 备注更新结果：归一化后的备注串（去前后空白；纯空白返回 `None`）+ 是否触发 auto-favorite。
/// 前端用 `note` 直接回填本地镜像，避免「输入 `   ` 时前端镜像非空但 DB 为 NULL」的漂移。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateNoteResult {
    pub note: Option<String>,
    pub auto_favorited: bool,
}

/// 保存文件对话框会短暂转移焦点；期间暂停剪贴板窗口失焦/外部点击自动隐藏。
struct ClipboardAutoHideSuspendGuard;

impl ClipboardAutoHideSuspendGuard {
    fn new() -> Self {
        window::set_clipboard_window_auto_hide_suspended(true);
        Self
    }
}

impl Drop for ClipboardAutoHideSuspendGuard {
    fn drop(&mut self) {
        window::set_clipboard_window_auto_hide_suspended(false);
    }
}

/// 将图片历史记录另存为本地 PNG 文件。
pub(crate) async fn save_image_to_file(
    app: &AppHandle,
    db: &DatabaseState,
    store: &ImageStore,
    id: &str,
) -> Result<Option<String>> {
    let pool = db.pool().await;
    let item = find_item_by_id(&pool, id)
        .await?
        .ok_or_else(|| AppError::Clipboard(format!("clipboard item not found: {id}")))?;

    if item.kind != ClipboardKind::Image {
        return Err(AppError::Clipboard(
            "selected item is not an image".to_owned(),
        ));
    }

    validate_image_file_name(&item.content)?;

    let source = store.origin_path(&item.content);
    if !source.is_file() {
        return Err(AppError::Clipboard("image file does not exist".to_owned()));
    }

    let _auto_hide_guard = ClipboardAutoHideSuspendGuard::new();
    let mut dialog = app
        .dialog()
        .file()
        .add_filter("PNG", &["png"])
        .set_can_create_directories(true)
        .set_file_name(default_saved_image_file_name(&item))
        .set_title(crate::i18n::commands::label(
            crate::i18n::current_language(app),
            crate::i18n::commands::Key::SaveImage,
        ));

    match app.path().download_dir() {
        Ok(download_dir) => {
            dialog = dialog.set_directory(download_dir);
        }
        Err(err) => {
            log::warn!("resolve download directory for image save failed: {err}");
        }
    }

    let Some(target_path) = dialog.blocking_save_file() else {
        return Ok(None);
    };

    let target = target_path
        .into_path()
        .map_err(|err| AppError::Clipboard(format!("save path is invalid: {err}")))?;
    let source_for_copy = source.clone();
    let target_for_copy = target.clone();

    tauri::async_runtime::spawn_blocking(move || std::fs::copy(source_for_copy, target_for_copy))
        .await
        .map_err(|err| AppError::Clipboard(format!("save image task join failed: {err}")))?
        .map_err(|err| AppError::Clipboard(format!("save image failed: {err}")))?;

    target
        .to_str()
        .map(str::to_owned)
        .map(Some)
        .ok_or_else(|| AppError::Clipboard("save path is not valid utf-8".to_owned()))
}

/// 生成图片另存为对话框默认文件名。
fn default_saved_image_file_name(item: &ClipboardItem) -> String {
    let local = item.created_at.with_timezone(&Local);
    format!("EcoPaste-image-{}.png", local.format("%Y%m%d-%H%M%S"))
}

/// 删除单条记录并回收其图片与托管文件资源。
pub(crate) async fn delete_clipboard_item(
    app: &AppHandle,
    db: &DatabaseState,
    store: &ImageStore,
    id: &str,
) -> Result<()> {
    let _resource_guard = super::shared_files::lock().await;
    let resources = crate::core::paths::resources_dir(app)?;
    let pool = db.pool().await;
    if let Some(outcome) = crate::db::items::delete_item(&pool, id).await? {
        let image_files = outcome.image_file_name.into_iter().collect::<Vec<_>>();
        if let Err(error) = super::cache::reclaim_deleted_images(&pool, store, &image_files).await {
            log::warn!("reclaim deleted image resources failed: {error:#}");
        }
        if let Err(error) = super::shared_files::cleanup_resources_locked(&pool, resources).await {
            log::warn!("reclaim deleted file resources failed: {error:#}");
        }
        crate::sync_host::notify_local_item_deleted(app, id);
    }
    Ok(())
}

/// 清空全部历史记录并回收图片与托管文件资源。
pub(crate) async fn clear_clipboard_items(
    app: &AppHandle,
    db: &DatabaseState,
    store: &ImageStore,
    delete_favorites: bool,
    delete_pinned: bool,
) -> Result<u64> {
    let _resource_guard = super::shared_files::lock().await;
    let resources = crate::core::paths::resources_dir(app)?;
    let pool = db.pool().await;
    let outcome = clear_items(&pool, delete_favorites, delete_pinned).await?;

    if let Err(error) =
        super::cache::reclaim_deleted_images(&pool, store, &outcome.image_files).await
    {
        log::warn!("reclaim cleared image resources failed: {error:#}");
    }
    if let Err(error) = super::shared_files::cleanup_resources_locked(&pool, resources).await {
        log::warn!("reclaim cleared file resources failed: {error:#}");
    }

    if let Err(err) = app.emit(
        CLIPBOARD_UPDATED_EVENT,
        serde_json::json!({
            "cleanup": outcome.removed,
        }),
    ) {
        log::warn!("emit {CLIPBOARD_UPDATED_EVENT} after clear failed: {err}");
    }
    crate::sync_host::notify_local_items_cleared(app);

    Ok(outcome.removed)
}

/// 写入备注并在需要时触发 auto-favorite。
pub(crate) async fn update_clipboard_item_note(
    app: &AppHandle,
    db: &DatabaseState,
    id: &str,
    note: Option<&str>,
) -> Result<UpdateNoteResult> {
    let pool = db.pool().await;
    let normalized = note.and_then(|s| {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        }
    });
    crate::db::items::update_item_note(&pool, id, normalized).await?;

    let mut auto_favorited = false;
    if normalized.is_some() {
        let auto_favorite = app
            .try_state::<SettingsStore>()
            .map(|s| s.snapshot().clipboard.content.auto_favorite)
            .unwrap_or(false);
        if auto_favorite
            && crate::db::items::mark_item_favorite(&pool, id)
                .await?
                .is_some()
        {
            auto_favorited = true;
        }
    }

    crate::sync_host::notify_local_state_changed(app);

    Ok(UpdateNoteResult {
        note: normalized.map(str::to_owned),
        auto_favorited,
    })
}

/// 更新条目所属分组。
pub(crate) async fn update_clipboard_item_group(
    db: &DatabaseState,
    id: &str,
    group_id: &str,
) -> Result<()> {
    let pool = db.pool().await;
    let exists = crate::db::groups::list_groups(&pool)
        .await?
        .iter()
        .any(|group| group.id == group_id);
    if !exists {
        return Err(AppError::Clipboard("分组不存在".to_owned()));
    }

    crate::db::items::update_item_group(&pool, id, Some(group_id)).await
}

/// 打开条目 URL 或发送邮件。
pub(crate) async fn open_clipboard_item_link(
    app: &AppHandle,
    db: &DatabaseState,
    id: &str,
    mailto: bool,
) -> Result<()> {
    use tauri_plugin_opener::OpenerExt;

    let pool = db.pool().await;
    let item = find_item_by_id(&pool, id)
        .await?
        .ok_or_else(|| AppError::Clipboard(format!("clipboard item not found: {id}")))?;

    let value = item.content.trim();
    if value.is_empty() {
        return Ok(());
    }

    let url = if mailto {
        format!("mailto:{value}")
    } else if value.starts_with("www.") {
        format!("https://{value}")
    } else {
        value.to_owned()
    };

    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|err| AppError::Clipboard(err.to_string()))
}

/// 在系统文件管理器中显示条目对应文件。
pub(crate) async fn reveal_clipboard_item(
    app: &AppHandle,
    db: &DatabaseState,
    id: &str,
) -> Result<()> {
    use tauri_plugin_opener::OpenerExt;

    let pool = db.pool().await;
    let mut item = find_item_by_id(&pool, id)
        .await?
        .ok_or_else(|| AppError::Clipboard(format!("clipboard item not found: {id}")))?;
    reject_incomplete_local_file(app, &item)?;
    prepare_clipboard_item_content(app, &pool, &mut item).await?;

    let target = if item.kind == ClipboardKind::Files {
        item.content
            .split('\n')
            .find(|s| !s.is_empty())
            .unwrap_or("")
            .to_owned()
    } else {
        item.content.trim().to_owned()
    };

    if target.is_empty() {
        return Ok(());
    }

    app.opener()
        .reveal_item_in_dir(&target)
        .map_err(|err| AppError::Clipboard(err.to_string()))
}

/// Materializes stable managed references only at OS/UI boundaries.
pub(crate) fn resolve_managed_file_content(
    app: &AppHandle,
    item: &mut ClipboardItem,
) -> Result<()> {
    let resources = crate::core::paths::resources_dir(app)?;
    Ok(super::shared_files::resolve_item_content(&resources, item)?)
}

/// Android share cards become visible before their private files finish atomic import.
/// File actions must not observe the zero-byte destinations reserved for those cards.
pub(crate) fn reject_incomplete_local_file(app: &AppHandle, item: &ClipboardItem) -> Result<()> {
    if item.kind != ClipboardKind::Files
        || !app
            .try_state::<Arc<crate::sync::SyncManager>>()
            .is_some_and(|manager| manager.item_has_active_local_import(&item.id))
    {
        return Ok(());
    }

    Err(AppError::Clipboard(
        crate::i18n::commands::label(
            crate::i18n::current_language(app),
            crate::i18n::commands::Key::FileImportInProgress,
        )
        .to_owned(),
    ))
}

/// Resolves managed file paths or desktop externally-downloaded file paths for OS actions.
pub(crate) async fn prepare_clipboard_item_content(
    app: &AppHandle,
    pool: &SqlitePool,
    item: &mut ClipboardItem,
) -> Result<()> {
    if item.remote_file_state.is_none() {
        return resolve_managed_file_content(app, item);
    }

    #[cfg(not(target_os = "android"))]
    if item.kind == ClipboardKind::Files {
        let sessions = crate::sync::repository::external_download_sessions(
            pool,
            std::slice::from_ref(&item.id),
        )
        .await?;
        if let Some(session) = sessions.into_iter().next() {
            let paths = session
                .targets
                .iter()
                .filter(|target| {
                    target.destination_kind == "path" && !target.destination.is_empty()
                })
                .map(|target| target.destination.as_str())
                .collect::<Vec<_>>();
            if !paths.is_empty()
                && paths.len() == session.targets.len()
                && paths.iter().all(|path| std::path::Path::new(path).exists())
            {
                item.content = paths.join("\n");
                return Ok(());
            }
        }
    }

    #[cfg(target_os = "android")]
    let _ = pool;

    Err(AppError::Clipboard(
        crate::i18n::commands::label(
            crate::i18n::current_language(app),
            crate::i18n::commands::Key::RemoteFileNotDownloaded,
        )
        .to_owned(),
    ))
}
