//! 文件类剪贴板条目的异步大小计算与历史回填。

use sqlx::SqlitePool;
use tauri::{AppHandle, Emitter, Manager};

use super::ingest::calculate_current_file_item_size;
use super::watcher::{notify_clipboard_updated, CLIPBOARD_UPDATED_EVENT};
use crate::db::items::{file_items_missing_size, fill_file_item_size};
use crate::db::models::ClipboardItem;

/// 目录递归统计在阻塞线程池执行；完成前记录已可见，但不会用未知大小启动自动同步。
pub(super) fn resolve_file_size_and_enqueue(
    app: &AppHandle,
    pool: &SqlitePool,
    mut item: ClipboardItem,
    staged_for_sync: bool,
) {
    let app = app.clone();
    let pool = pool.clone();
    tauri::async_runtime::spawn(async move {
        let resources = match crate::core::paths::resources_dir(&app) {
            Ok(resources) => resources,
            Err(error) => {
                log::warn!("resolve clipboard resource directory failed: {error:#}");
                return;
            }
        };
        let size = match calculate_current_file_item_size(&pool, &item, &resources).await {
            Ok(Some(size)) => size,
            Ok(None) => {
                if staged_for_sync {
                    let _ = crate::db::sync_items::cancel_content_prep_for_item(
                        &pool,
                        &item.id,
                        &item.source_revision,
                    )
                    .await;
                    crate::sync_host::notify_local_item_ready(&app);
                }
                return;
            }
            Err(error) => {
                log::warn!("calculate clipboard file size failed: {error:#}");
                if staged_for_sync {
                    let _ = crate::db::sync_items::cancel_content_prep_for_item(
                        &pool,
                        &item.id,
                        &item.source_revision,
                    )
                    .await;
                    crate::sync_host::notify_local_item_ready(&app);
                }
                return;
            }
        };
        item.size = Some(size);
        match fill_file_item_size(&pool, &item.id, &item.source_revision, size).await {
            Ok(true) => {
                notify_clipboard_updated(&app, &item.id, item.kind, true);
                if staged_for_sync {
                    crate::sync_host::notify_local_item_ready(&app);
                }
            }
            Ok(false) => {
                if staged_for_sync {
                    crate::sync_host::notify_local_item_ready(&app);
                }
            }
            Err(error) => {
                log::warn!("persist clipboard file size failed: {error:#}");
                if staged_for_sync {
                    let _ = crate::db::sync_items::cancel_content_prep_for_item(
                        &pool,
                        &item.id,
                        &item.source_revision,
                    )
                    .await;
                    crate::sync_host::notify_local_item_ready(&app);
                }
            }
        }
    });
}

/// 顺序回填升级前的文件记录；只更新展示元数据，不产生新的同步事件。
pub(super) fn spawn_file_size_backfill(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let pool = app.state::<crate::db::DatabaseState>().pool().await;
        let items = match file_items_missing_size(&pool).await {
            Ok(items) => items,
            Err(error) => {
                log::warn!("load clipboard file size backfill failed: {error:#}");
                return;
            }
        };
        let candidate_count = items.len();
        let mut updated_count = 0_usize;
        let resources = match crate::core::paths::resources_dir(&app) {
            Ok(resources) => resources,
            Err(error) => {
                log::warn!("resolve clipboard resource directory failed: {error:#}");
                return;
            }
        };
        for item in items {
            let size = match calculate_current_file_item_size(&pool, &item, &resources).await {
                Ok(Some(size)) => size,
                Ok(None) => continue,
                Err(error) => {
                    log::debug!(
                        "skip clipboard file size backfill for {}: {error:#}",
                        item.id
                    );
                    continue;
                }
            };
            match fill_file_item_size(&pool, &item.id, &item.source_revision, size).await {
                Ok(true) => updated_count += 1,
                Ok(false) => {}
                Err(error) => {
                    log::warn!("persist clipboard file size backfill failed: {error:#}");
                }
            }
        }
        if updated_count > 0 {
            if let Err(error) = app.emit(
                CLIPBOARD_UPDATED_EVENT,
                serde_json::json!({
                    "reconciled": true,
                }),
            ) {
                log::warn!("emit clipboard file size backfill update failed: {error}");
            }
            #[cfg(target_os = "android")]
            crate::commands::android::notify_overlay_clipboard_changed();
        }
        log::debug!(
            "clipboard file size backfill completed: candidates={candidate_count} updated={updated_count}"
        );
    });
}
