//! Android system shares enter the same history, refresh and sync pipeline as clipboard captures.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use serde::Deserialize;
use tauri::{Emitter, Manager};

use super::android_share_media::{
    importable_as_image, materialize_file_import, plan_file_import, prepare_items,
    prepare_shared_images,
};
use super::ImageStore;
use crate::db::models::{ClipboardApp, ClipboardItem};

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct ShareDelivery {
    source_app: Option<ShareSourceApp>,
    pub(super) texts: Vec<String>,
    pub(super) html: Option<String>,
    pub(super) files: Vec<SharedFile>,
    pub(super) failed: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ShareSourceApp {
    package_name: String,
    app_name: String,
    icon_png: Vec<u8>,
}

#[derive(Deserialize)]
pub(super) struct SharedFile {
    #[serde(default)]
    pub(super) path: PathBuf,
    #[serde(default)]
    pub(super) fd: Option<i32>,
    pub(super) name: String,
    pub(super) mime: String,
    #[serde(default)]
    pub(super) size: Option<u64>,
}

#[derive(Default)]
pub(crate) struct ShareOutcome {
    pub saved: usize,
    pub skipped: usize,
    pub failed: usize,
}

/// Chooses the cloud attachment upload policy for an oversized Android share.
fn shared_cloud_blob_policy(
    item: &ClipboardItem,
    auto_upload_max_mb: u32,
    lan_connected: bool,
) -> Option<crate::db::sync_items::CloudBlobPolicy> {
    crate::sync::android_share_cloud_blob_policy(
        item.kind == crate::db::models::ClipboardKind::Files,
        item.size.and_then(|size| u64::try_from(size).ok()),
        auto_upload_max_mb,
        lan_connected,
    )
}

fn initial_transfer_route(
    initial_policy: Option<crate::db::sync_items::CloudBlobPolicy>,
    lan_connected: bool,
) -> crate::sync::TransferRoute {
    match initial_policy {
        Some(crate::db::sync_items::CloudBlobPolicy::Defer) => crate::sync::TransferRoute::Lan,
        Some(crate::db::sync_items::CloudBlobPolicy::Requested) => {
            crate::sync::TransferRoute::Cloud
        }
        Some(
            crate::db::sync_items::CloudBlobPolicy::Auto
            | crate::db::sync_items::CloudBlobPolicy::Canceled
            | crate::db::sync_items::CloudBlobPolicy::Blocked,
        )
        | None => {
            if lan_connected {
                crate::sync::TransferRoute::Lan
            } else {
                crate::sync::TransferRoute::Cloud
            }
        }
    }
}

async fn remove_import_placeholder(
    app: &tauri::AppHandle,
    pool: &sqlx::SqlitePool,
    item_id: &str,
    directory: &Path,
) {
    if let Err(error) = sqlx::query("DELETE FROM clipboard_items WHERE id = ?")
        .bind(item_id)
        .execute(pool)
        .await
    {
        log::warn!("remove failed Android share placeholder failed: {error:#}");
    }
    if let Err(error) = fs::remove_dir_all(directory) {
        if error.kind() != std::io::ErrorKind::NotFound {
            log::warn!("remove failed Android share files failed: {error}");
        }
    }
    super::watcher::notify_clipboard_updated(
        app,
        item_id,
        crate::db::models::ClipboardKind::Files,
        false,
    );
}

/// Commits each record independently so an unreadable attachment cannot discard the other content.
pub(crate) async fn receive(
    app: &tauri::AppHandle,
    delivery: ShareDelivery,
) -> Result<ShareOutcome> {
    let guard = super::shared_files::lock().await;
    let store = app.state::<ImageStore>().inner().clone();
    let staging_root = app.path().app_cache_dir()?.join("ecopaste-share");
    let owned_root = crate::core::paths::resources_dir(app)?.join(super::shared_files::DIRECTORY);
    let ShareDelivery {
        source_app,
        texts,
        html,
        files,
        failed,
    } = delivery;
    let source_app = source_app
        .filter(|source| !source.package_name.is_empty())
        .map(|source| {
            super::watcher::materialize_source(
                &app.state::<super::AppIconStore>(),
                Some(&app.state::<super::AppsRegistry>()),
                super::source::FrontmostApp {
                    id: source.package_name,
                    name: source.app_name,
                    platform: crate::db::models::Platform::Android,
                    icon_png: (!source.icon_png.is_empty()).then_some(source.icon_png),
                },
            )
        });
    let (image_files, direct_files): (Vec<_>, Vec<_>) =
        files.into_iter().partition(importable_as_image);
    let owned_root_for_task = owned_root.clone();
    let staging_root_for_task = staging_root.clone();
    let store_for_task = store.clone();
    let (mut items, mut outcome) = tauri::async_runtime::spawn_blocking(move || {
        let (mut items, mut outcome) = prepare_items(
            ShareDelivery {
                source_app: None,
                texts,
                html,
                files: Vec::new(),
                failed,
            },
            &store_for_task,
            &staging_root_for_task,
            &owned_root_for_task,
        );
        let (image_items, image_outcome) = prepare_shared_images(
            image_files,
            &store_for_task,
            &staging_root_for_task,
            &owned_root_for_task,
        );
        items.extend(image_items);
        outcome.skipped += image_outcome.skipped;
        outcome.failed += image_outcome.failed;
        (items, outcome)
    })
    .await?;

    let pool = app.state::<crate::db::DatabaseState>().pool().await;
    let sync_settings = app
        .state::<crate::settings::SettingsStore>()
        .snapshot()
        .sync;
    let lan_connected = app
        .try_state::<Arc<crate::sync::SyncManager>>()
        .is_some_and(|manager| manager.has_connected_lan_peer());

    for mut item in items.drain(..) {
        item.source_app_id = source_app.as_ref().map(|source| source.id.clone());
        let cloud_blob_policy =
            shared_cloud_blob_policy(&item, sync_settings.auto_upload_max_mb, lan_connected);
        match super::watcher::persist_and_notify_with_sync(
            app,
            &pool,
            &item,
            source_app.as_ref(),
            None,
            Some(crate::db::sync_items::ContentSyncOptions {
                manual_share: true,
                cloud_blob_policy,
                ..Default::default()
            }),
        )
        .await
        {
            Ok(_) => outcome.saved += 1,
            Err(error) => {
                outcome.failed += 1;
                log::error!("persist Android shared record failed: {error}");
            }
        }
    }

    if !direct_files.is_empty() {
        receive_direct_files(
            app,
            &pool,
            &store,
            &owned_root,
            direct_files,
            source_app.as_ref(),
            sync_settings.auto_upload_max_mb,
            lan_connected,
            guard,
            &mut outcome,
        )
        .await?;
    } else {
        drop(guard);
    }

    if outcome.failed > 0 {
        let _cleanup_guard = super::shared_files::lock().await;
        if let Err(error) = super::shared_files::cleanup_locked(&pool, owned_root).await {
            log::warn!("reclaim failed share attachments failed: {error:#}");
        }
    }
    Ok(outcome)
}

#[allow(clippy::too_many_arguments)]
async fn receive_direct_files(
    app: &tauri::AppHandle,
    pool: &sqlx::SqlitePool,
    store: &ImageStore,
    owned_root: &Path,
    direct_files: Vec<SharedFile>,
    source_app: Option<&ClipboardApp>,
    auto_upload_max_mb: u32,
    lan_connected: bool,
    guard: tokio::sync::MutexGuard<'_, ()>,
    outcome: &mut ShareOutcome,
) -> Result<()> {
    let pending = plan_file_import(direct_files, store, owned_root)?;
    let mut item = pending.item;
    item.source_app_id = source_app.map(|source| source.id.clone());
    let initial_policy = shared_cloud_blob_policy(&item, auto_upload_max_mb, lan_connected);
    let manager = app
        .try_state::<Arc<crate::sync::SyncManager>>()
        .map(|manager| manager.inner().clone());
    let initial_route = initial_transfer_route(initial_policy, lan_connected);
    let task_id = manager.as_ref().map(|manager| {
        manager.start_shared_file_import(&item.id, pending.declared_bytes, initial_route)
    });

    let result = match super::watcher::persist_and_notify_with_sync(
        app, pool, &item, source_app, None, None,
    )
    .await
    {
        Ok(result) => result,
        Err(error) => {
            drop(guard);
            if let Some((manager, task_id)) = manager.as_ref().zip(task_id.as_deref()) {
                manager.fail_shared_file_import(task_id, 0, error.to_string());
            }
            outcome.failed += 1;
            let _ = fs::remove_dir_all(&pending.directory);
            log::error!("persist Android shared file placeholder failed: {error:#}");
            return Ok(());
        }
    };

    let transfer_lock_id = task_id
        .clone()
        .unwrap_or_else(|| format!("android-share:{}", result.id));
    if let Err(error) = crate::sync::lock_active_transfer(pool, &transfer_lock_id, &result.id).await
    {
        log::warn!("lock Android shared file import item failed: {error:#}");
    }
    drop(guard);

    let import_files = pending.files;
    let import_directory = pending.directory;
    let step_result = complete_direct_file_import(
        app,
        pool,
        &result.id,
        import_files,
        &import_directory,
        manager.as_ref(),
        task_id.as_deref(),
        outcome,
    )
    .await;
    let _ = crate::sync::unlock_active_transfer(pool, &transfer_lock_id).await;
    if let Err(error) = step_result {
        if let Some((manager, task_id)) = manager.as_ref().zip(task_id.as_deref()) {
            manager.fail_shared_file_import(task_id, 0, error.to_string());
        }
        remove_import_placeholder(app, pool, &result.id, &import_directory).await;
        return Err(error);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn complete_direct_file_import(
    app: &tauri::AppHandle,
    pool: &sqlx::SqlitePool,
    item_id: &str,
    import_files: Vec<(SharedFile, PathBuf)>,
    import_directory: &Path,
    manager: Option<&Arc<crate::sync::SyncManager>>,
    task_id: Option<&str>,
    outcome: &mut ShareOutcome,
) -> Result<()> {
    let Some(mut item) = crate::db::items::find_item_by_id(pool, item_id).await? else {
        remove_import_placeholder(app, pool, item_id, import_directory).await;
        if let Some((manager, task_id)) = manager.zip(task_id) {
            manager.fail_shared_file_import(
                task_id,
                0,
                "imported shared file record is missing".to_owned(),
            );
        }
        outcome.skipped += 1;
        return Ok(());
    };

    let manager_for_task = manager.cloned();
    let task_id_for_task = task_id.map(str::to_owned);
    let import_result = tauri::async_runtime::spawn_blocking(move || {
        materialize_file_import(
            import_files,
            manager_for_task.as_ref(),
            task_id_for_task.as_deref(),
        )
    })
    .await?;

    let total_bytes = match import_result {
        Ok(total_bytes) => total_bytes,
        Err(error) => {
            let canceled = manager
                .zip(task_id)
                .is_some_and(|(manager, task_id)| manager.shared_file_import_canceled(task_id));
            if !canceled {
                if let Some((manager, task_id)) = manager.zip(task_id) {
                    manager.fail_shared_file_import(task_id, 0, error.to_string());
                }
                outcome.failed += 1;
                log::warn!("import Android shared files failed: {error:#}");
            } else {
                outcome.skipped += 1;
            }
            remove_import_placeholder(app, pool, &item.id, import_directory).await;
            return Ok(());
        }
    };

    item.size = Some(i64::try_from(total_bytes).unwrap_or(i64::MAX));
    let updated_rows = sqlx::query("UPDATE clipboard_items SET size = ? WHERE id = ?")
        .bind(item.size)
        .bind(&item.id)
        .execute(pool)
        .await
        .context("update imported shared file size")?
        .rows_affected();
    if updated_rows == 0 {
        remove_import_placeholder(app, pool, &item.id, import_directory).await;
        if let Some((manager, task_id)) = manager.zip(task_id) {
            manager.fail_shared_file_import(
                task_id,
                total_bytes,
                "imported shared file record is missing".to_owned(),
            );
        }
        outcome.skipped += 1;
        return Ok(());
    }

    if let Err(error) = app.emit(
        super::watcher::CLIPBOARD_UPDATED_EVENT,
        serde_json::json!({
            "id": item.id,
            "kind": item.kind,
            "deduplicated": true,
        }),
    ) {
        log::warn!("emit imported shared file size update failed: {error}");
    }
    crate::commands::android::notify_overlay_clipboard_changed();

    let canceled = manager
        .zip(task_id)
        .is_some_and(|(manager, task_id)| manager.shared_file_import_canceled(task_id));
    if canceled {
        remove_import_placeholder(app, pool, &item.id, import_directory).await;
        outcome.skipped += 1;
        return Ok(());
    }

    let cloud_blob_policy = shared_cloud_blob_policy(
        &item,
        app.state::<crate::settings::SettingsStore>()
            .snapshot()
            .sync
            .auto_upload_max_mb,
        manager.is_some_and(|manager| manager.has_connected_lan_peer()),
    );
    match crate::db::sync_items::stage_existing_content(
        pool,
        &item,
        crate::db::sync_items::ContentSyncOptions {
            manual_share: true,
            cloud_blob_policy,
            ..Default::default()
        },
    )
    .await
    {
        Ok(operation_order) => {
            let canceled = manager
                .zip(task_id)
                .is_some_and(|(manager, task_id)| manager.shared_file_import_canceled(task_id));
            if canceled {
                crate::db::sync_items::cancel_content_prep(pool, operation_order).await?;
                outcome.saved += 1;
            } else {
                if let Some((manager, task_id)) = manager.zip(task_id) {
                    manager.finish_shared_file_import(task_id, total_bytes);
                }
                crate::sync_host::notify_local_item_ready(app);
                outcome.saved += 1;
            }
        }
        Err(error) => {
            if let Some((manager, task_id)) = manager.zip(task_id) {
                manager.fail_shared_file_import(task_id, total_bytes, error.to_string());
            }
            remove_import_placeholder(app, pool, &item.id, import_directory).await;
            outcome.failed += 1;
        }
    }
    Ok(())
}
