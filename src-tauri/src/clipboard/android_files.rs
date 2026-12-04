//! Android 剪贴板图片与文件记录的打开与系统文档导出编排。

use std::path::PathBuf;

use sqlx::SqlitePool;
use tauri::AppHandle;

use super::item_actions::{reject_incomplete_local_file, resolve_managed_file_content};
use super::{validate_image_file_name, ImageStore};
use crate::core::{AppError, Result};
use crate::db::items::find_item_by_id;
use crate::db::models::{ClipboardItem, ClipboardKind};
use crate::db::DatabaseState;

/// Opens an Android image or file record (including externally downloaded SAF URIs) via system handler or APK installer.
pub(crate) async fn open_android_clipboard_file(
    app: &AppHandle,
    db: &DatabaseState,
    store: &ImageStore,
    id: &str,
    index: usize,
) -> Result<()> {
    log_android_file_action("rust.open.request", format!("id={id} index={index}"));
    let result = resolve_and_open_android_clipboard_file(app, db, store, id, index).await?;
    log_android_file_action(
        "rust.open.result",
        format!("status={} message={}", result.status, result.message),
    );
    match result.status.as_str() {
        "success" => Ok(()),
        "missing" => Err(android_file_error(
            app,
            crate::i18n::commands::Key::AndroidFileMissing,
        )),
        "unavailable" => Err(android_file_error(
            app,
            crate::i18n::commands::Key::AndroidFileOpenUnavailable,
        )),
        _ => {
            log::warn!("Android file opener failed: {}", result.message);
            Err(android_file_error(
                app,
                crate::i18n::commands::Key::AndroidFileOpenFailed,
            ))
        }
    }
}

async fn resolve_and_open_android_clipboard_file(
    app: &AppHandle,
    db: &DatabaseState,
    image_store: &ImageStore,
    id: &str,
    index: usize,
) -> Result<crate::commands::android::AndroidFileActionResult> {
    let pool = db.pool().await;
    let item = find_android_clipboard_item(app, &pool, "open", id).await?;
    if item.kind == ClipboardKind::Files && item.remote_file_state.is_some() {
        let sessions = crate::sync::repository::external_download_sessions(
            &pool,
            std::slice::from_ref(&item.id),
        )
        .await?;
        let Some(target) = sessions
            .into_iter()
            .next()
            .and_then(|session| session.targets.into_iter().nth(index))
        else {
            return Err(android_file_error(
                app,
                crate::i18n::commands::Key::AndroidFileMissing,
            ));
        };
        if target.is_directory {
            return Err(android_file_error(
                app,
                crate::i18n::commands::Key::AndroidDirectoryUnsupported,
            ));
        }
        let fallback_name = item
            .content
            .lines()
            .filter(|value| !value.is_empty())
            .nth(index)
            .unwrap_or("");
        return match target.destination_kind.as_str() {
            "uri" => {
                let destination = target.destination;
                let fallback = fallback_name.to_owned();
                tokio::task::spawn_blocking(move || {
                    crate::commands::android::open_android_clipboard_uri(&destination, &fallback)
                })
                .await
                .map_err(|error| {
                    AppError::Clipboard(format!("open Android URI task failed: {error}"))
                })?
            }
            "path" => {
                let path = PathBuf::from(&target.destination);
                if path.is_dir() {
                    return Err(android_file_error(
                        app,
                        crate::i18n::commands::Key::AndroidDirectoryUnsupported,
                    ));
                }
                if !path.is_file() {
                    return Err(android_file_error(
                        app,
                        crate::i18n::commands::Key::AndroidFileMissing,
                    ));
                }
                tokio::task::spawn_blocking(move || {
                    crate::commands::android::open_android_clipboard_file_path(&path)
                })
                .await
                .map_err(|error| {
                    AppError::Clipboard(format!("open Android file task failed: {error}"))
                })?
            }
            _ => Err(android_file_error(
                app,
                crate::i18n::commands::Key::AndroidFileOpenFailed,
            )),
        };
    }

    let path = android_clipboard_file_path_for_item(app, image_store, "open", item, index)?;
    tokio::task::spawn_blocking(move || {
        crate::commands::android::open_android_clipboard_file_path(&path)
    })
    .await
    .map_err(|error| AppError::Clipboard(format!("open Android file task failed: {error}")))?
}

/// Exports an Android image or file record through the system document picker.
pub(crate) async fn save_android_clipboard_file(
    app: &AppHandle,
    db: &DatabaseState,
    store: &ImageStore,
    id: &str,
    index: usize,
) -> Result<bool> {
    log_android_file_action("rust.save.request", format!("id={id} index={index}"));
    let path = android_clipboard_file_path(app, db, store, "save", id, index).await?;
    let result = crate::commands::android::save_android_clipboard_file_path(&path)?;
    log_android_file_action(
        "rust.save.result",
        format!("status={} message={}", result.status, result.message),
    );
    match result.status.as_str() {
        "success" => Ok(true),
        "cancelled" => Ok(false),
        "missing" => Err(android_file_error(
            app,
            crate::i18n::commands::Key::AndroidFileMissing,
        )),
        _ => {
            log::warn!("Android file export failed: {}", result.message);
            Err(android_file_error(
                app,
                crate::i18n::commands::Key::AndroidFileSaveFailed,
            ))
        }
    }
}

async fn find_android_clipboard_item(
    app: &AppHandle,
    pool: &SqlitePool,
    action: &str,
    id: &str,
) -> Result<ClipboardItem> {
    let item = match find_item_by_id(pool, id).await {
        Ok(Some(item)) => item,
        Ok(None) => {
            log_android_file_action(&format!("rust.{action}.item_missing"), format!("id={id}"));
            return Err(android_file_error(
                app,
                crate::i18n::commands::Key::AndroidFileMissing,
            ));
        }
        Err(error) => {
            log_android_file_action(
                &format!("rust.{action}.db_failed"),
                format!("id={id} error={error}"),
            );
            return Err(error);
        }
    };
    reject_incomplete_local_file(app, &item)?;
    Ok(item)
}

async fn android_clipboard_file_path(
    app: &AppHandle,
    db: &DatabaseState,
    image_store: &ImageStore,
    action: &str,
    id: &str,
    index: usize,
) -> Result<PathBuf> {
    let pool = db.pool().await;
    let item = find_android_clipboard_item(app, &pool, action, id).await?;
    android_clipboard_file_path_for_item(app, image_store, action, item, index)
}

fn android_clipboard_file_path_for_item(
    app: &AppHandle,
    image_store: &ImageStore,
    action: &str,
    mut item: ClipboardItem,
    index: usize,
) -> Result<PathBuf> {
    let id = item.id.clone();
    resolve_managed_file_content(app, &mut item)?;
    let (path, path_count) = match item.kind {
        ClipboardKind::Image if index == 0 => {
            validate_image_file_name(&item.content)?;
            (image_store.origin_path(&item.content), 1)
        }
        ClipboardKind::Image => (PathBuf::new(), 1),
        ClipboardKind::Files => {
            let paths = item
                .content
                .lines()
                .filter(|value| !value.is_empty())
                .collect::<Vec<_>>();
            let path = paths
                .get(index)
                .map(|path| PathBuf::from(*path))
                .unwrap_or_default();

            (path, paths.len())
        }
        ClipboardKind::Text => {
            log_android_file_action(
                &format!("rust.{action}.kind_unsupported"),
                format!("id={id} kind=text"),
            );
            let key = if action == "open" {
                crate::i18n::commands::Key::AndroidFileOpenFailed
            } else {
                crate::i18n::commands::Key::AndroidFileSaveFailed
            };
            return Err(android_file_error(app, key));
        }
    };
    if path.as_os_str().is_empty() {
        log_android_file_action(
            &format!("rust.{action}.index_missing"),
            format!("id={id} index={index} count={path_count}"),
        );
        return Err(android_file_error(
            app,
            crate::i18n::commands::Key::AndroidFileMissing,
        ));
    }
    log_android_file_action(
        &format!("rust.{action}.path"),
        format!(
            "id={id} index={index} count={path_count} exists={} file={} dir={} path={}",
            path.exists(),
            path.is_file(),
            path.is_dir(),
            path.display()
        ),
    );
    if path.is_dir() {
        return Err(android_file_error(
            app,
            crate::i18n::commands::Key::AndroidDirectoryUnsupported,
        ));
    }
    if !path.is_file() {
        return Err(android_file_error(
            app,
            crate::i18n::commands::Key::AndroidFileMissing,
        ));
    }
    Ok(path)
}

fn log_android_file_action(stage: &str, message: impl AsRef<str>) {
    crate::commands::android::log_android_file_action(stage, message);
}

fn android_file_error(app: &AppHandle, key: crate::i18n::commands::Key) -> AppError {
    AppError::Clipboard(
        crate::i18n::commands::label(crate::i18n::current_language(app), key).to_owned(),
    )
}
