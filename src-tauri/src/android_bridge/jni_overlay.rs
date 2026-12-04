//! Android 原生悬浮面板 JNI 入口：历史列表加载、云端记录、同步状态、重连、粘贴与面板高度持久化。

use std::collections::HashMap;
use std::sync::Arc;

use serde::Serialize;
use tauri::{Emitter, Manager};

use crate::core::Result;

use super::require_app_handle;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AndroidOverlayClipboardItem {
    id: String,
    kind: &'static str,
    tag: &'static str,
    preview: String,
    detail: String,
    size: Option<i64>,
    image_path: Option<String>,
    source_app_name: String,
    source_app_icon_path: Option<String>,
    source_app_accent_start: Option<String>,
    source_app_accent_end: Option<String>,
    display_created_at: String,
    is_favorite: bool,
    is_pinned: bool,
    sync: crate::sync::SyncItemStatus,
}

/// Android 上滑卡片使用完整的顶层类型序列区分文件、文件夹和混合项目。
fn android_files_detail(content: &str, file_types: Option<&str>) -> String {
    let count = content.lines().filter(|line| !line.is_empty()).count();
    let types = file_types
        .map(|value| value.split(',').collect::<Vec<_>>())
        .unwrap_or_default();
    let has_complete_types = count > 0
        && types.len() == count
        && types
            .iter()
            .all(|file_type| matches!(*file_type, "d" | "f"));
    let unit = if has_complete_types && types.iter().all(|file_type| *file_type == "d") {
        "个文件夹"
    } else if has_complete_types && types.iter().all(|file_type| *file_type == "f") {
        "个文件"
    } else {
        "个项目"
    };

    format!("{count} {unit}")
}

/// Android 上滑卡片优先展示列表查询计算的完整纯文本字符数；旧返回缺少该字段时
/// 才按摘要计数，避免超过摘要上限的文本固定显示为 256 个字符。
fn android_text_detail(text_char_count: Option<i64>, preview: &str) -> String {
    let count = text_char_count.unwrap_or_else(|| preview.chars().count() as i64);

    format!("{count} 个字符")
}

/// 返回上滑图片卡片可安全读取的本地原图路径；异常文件名和缺失文件降级为无预览。
fn overlay_image_path(store: &crate::clipboard::ImageStore, file_name: &str) -> Option<String> {
    let invalid = file_name.is_empty()
        || file_name.contains('/')
        || file_name.contains('\\')
        || file_name.contains("..")
        || !file_name.ends_with(".png");
    if invalid {
        return None;
    }

    let path = store.origin_path(file_name);
    path.is_file()
        .then(|| path.to_str().map(str::to_owned))
        .flatten()
}

fn load_overlay_items_json(keyword: Option<String>, limit: i64) -> Result<String> {
    use crate::db::models::{ClipboardItemQuery, ClipboardKind};

    let app = require_app_handle()?;

    tauri::async_runtime::block_on(async move {
        let db = app.state::<crate::db::DatabaseState>();
        let pool = db.pool().await;
        let query = ClipboardItemQuery {
            keyword: keyword.filter(|value| !value.trim().is_empty()),
            limit: limit.clamp(1, 50),
            ..Default::default()
        };
        let (mut items, _) = crate::db::items::query_items_page(&pool, &query).await?;
        let resources = crate::core::paths::resources_dir(&app)?;
        for item in &mut items {
            crate::clipboard::shared_files::resolve_item_content(&resources, item)?;
        }
        let item_ids = items.iter().map(|item| item.id.clone()).collect::<Vec<_>>();
        let mut sync_statuses =
            if let Some(manager) = app.try_state::<Arc<crate::sync::SyncManager>>() {
                manager
                    .item_statuses(&item_ids)
                    .await?
                    .into_iter()
                    .map(|status| (status.item_id.clone(), status))
                    .collect::<HashMap<_, _>>()
            } else {
                HashMap::new()
            };
        let redact_sensitive = app
            .state::<crate::settings::SettingsStore>()
            .snapshot()
            .clipboard
            .sensitive
            .redact_secrets;
        let image_store = app.state::<crate::clipboard::ImageStore>();
        let app_icon_store = app.state::<crate::clipboard::AppIconStore>();
        let items = items
            .into_iter()
            .map(|item| {
                let sync = sync_statuses
                    .remove(&item.id)
                    .unwrap_or_else(|| crate::sync::SyncItemStatus::idle(item.id.clone()));
                let kind = match item.kind {
                    ClipboardKind::Text => "text",
                    ClipboardKind::Image => "image",
                    ClipboardKind::Files => "files",
                };
                let tag = match (item.kind, item.sub_kind) {
                    (ClipboardKind::Image, _) => "图片",
                    (ClipboardKind::Files, _) => "文件",
                    (ClipboardKind::Text, Some(crate::db::models::ClipboardSubKind::Url)) => "链接",
                    (ClipboardKind::Text, Some(crate::db::models::ClipboardSubKind::Email)) => {
                        "邮件"
                    }
                    (ClipboardKind::Text, Some(crate::db::models::ClipboardSubKind::Color)) => {
                        "颜色"
                    }
                    (ClipboardKind::Text, Some(crate::db::models::ClipboardSubKind::Path)) => {
                        "路径"
                    }
                    (ClipboardKind::Text, Some(crate::db::models::ClipboardSubKind::Html)) => {
                        "富文本"
                    }
                    (ClipboardKind::Text, Some(crate::db::models::ClipboardSubKind::Rtf)) => {
                        "富文本"
                    }
                    (ClipboardKind::Text, None) => "文本",
                };
                let preview = if redact_sensitive && item.is_sensitive {
                    "敏感内容已隐藏".to_owned()
                } else {
                    match item.kind {
                        ClipboardKind::Text => item
                            .note
                            .clone()
                            .or(item.summary.clone())
                            .filter(|value| !value.trim().is_empty())
                            .unwrap_or_else(|| "空文本".to_owned()),
                        ClipboardKind::Image => match (item.width, item.height) {
                            (Some(width), Some(height)) => format!("图片 · {width} × {height}"),
                            _ => "图片".to_owned(),
                        },
                        ClipboardKind::Files => {
                            let count =
                                item.content.lines().filter(|line| !line.is_empty()).count();
                            if count > 1 {
                                android_files_detail(&item.content, item.file_types.as_deref())
                            } else {
                                item.content
                                    .lines()
                                    .find(|line| !line.is_empty())
                                    .and_then(|path| std::path::Path::new(path).file_name())
                                    .and_then(|name| name.to_str())
                                    .unwrap_or("文件")
                                    .to_owned()
                            }
                        }
                    }
                };
                let display_created_at = item
                    .created_at
                    .with_timezone(&chrono::Local)
                    .format("%m-%d %H:%M")
                    .to_string();
                let source_app_name = item
                    .source_app_name
                    .filter(|name| !name.trim().is_empty())
                    .unwrap_or_else(|| "EcoPaste".to_owned());
                let source_app_icon_path = item
                    .source_app_icon_file
                    .as_deref()
                    .and_then(|name| app_icon_store.icon_path(name).to_str().map(str::to_owned));
                let detail = match item.kind {
                    ClipboardKind::Image => match (item.width, item.height) {
                        (Some(width), Some(height)) => format!("{width} × {height}"),
                        _ => "图片".to_owned(),
                    },
                    ClipboardKind::Files => {
                        android_files_detail(&item.content, item.file_types.as_deref())
                    }
                    ClipboardKind::Text => android_text_detail(item.text_char_count, &preview),
                };
                let image_path = if item.kind == ClipboardKind::Image
                    && !(redact_sensitive && item.is_sensitive)
                {
                    overlay_image_path(&image_store, &item.content)
                } else {
                    None
                };

                AndroidOverlayClipboardItem {
                    id: item.id,
                    kind,
                    tag,
                    preview,
                    detail,
                    size: item.size,
                    image_path,
                    source_app_name,
                    source_app_icon_path,
                    source_app_accent_start: item.source_app_accent_start,
                    source_app_accent_end: item.source_app_accent_end,
                    display_created_at,
                    is_favorite: item.is_favorite,
                    is_pinned: item.is_pinned,
                    sync,
                }
            })
            .collect::<Vec<_>>();

        serde_json::to_string(&items).map_err(|error| anyhow::anyhow!(error).into())
    })
}

fn load_overlay_cloud_records_json(before_cursor: Option<u64>, limit: u16) -> Result<String> {
    let app = require_app_handle()?;
    let manager = app
        .try_state::<Arc<crate::sync::SyncManager>>()
        .ok_or_else(|| anyhow::anyhow!("sync manager is not ready"))?
        .inner()
        .clone();
    Ok(tauri::async_runtime::block_on(async move {
        let page = manager
            .cloud_records(before_cursor, limit.clamp(1, 30))
            .await?;
        serde_json::to_string(&page).map_err(anyhow::Error::from)
    })?)
}

fn load_overlay_sync_status_json() -> Result<String> {
    let app = require_app_handle()?;
    tauri::async_runtime::block_on(async move {
        let manager = app.state::<Arc<crate::sync::SyncManager>>();
        serde_json::to_string(&manager.status().await?)
            .map_err(|error| anyhow::anyhow!(error).into())
    })
}

fn sync_overlay_item_json(id: String, target: crate::sync::SyncTarget) -> Result<String> {
    let app = require_app_handle()?;
    tauri::async_runtime::block_on(async move {
        let pool = app.state::<crate::db::DatabaseState>().pool().await;
        let item = crate::db::items::find_item_by_id(&pool, &id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("剪贴板记录不存在"))?;
        let manager = app.state::<Arc<crate::sync::SyncManager>>();
        let status = manager.inner().clone().sync_item_now(item, target).await?;
        serde_json::to_string(&status).map_err(|error| anyhow::anyhow!(error).into())
    })
}

fn reconnect_overlay_peer(device_id: Option<String>) -> Result<()> {
    let app = require_app_handle()?;
    tauri::async_runtime::block_on(async move {
        let manager = app.state::<Arc<crate::sync::SyncManager>>();
        manager.inner().clone().reconnect_peer(device_id).await?;
        Ok(())
    })
}

fn reconnect_overlay_cloud() -> Result<()> {
    let app = require_app_handle()?;
    let manager = app.state::<Arc<crate::sync::SyncManager>>();
    manager.reconnect_cloud()?;
    Ok(())
}

fn paste_overlay_item(id: String) -> Result<()> {
    use crate::clipboard::ClipboardFingerprintState;
    use crate::core::AppError;
    use crate::db::items::{find_item_by_id, increment_item_use_count};

    let app = require_app_handle()?;

    tauri::async_runtime::block_on(async {
        let db = app.state::<crate::db::DatabaseState>();
        let pool = db.pool().await;
        let mut item = find_item_by_id(&pool, &id)
            .await?
            .ok_or_else(|| AppError::Clipboard(format!("clipboard item not found: {id}")))?;
        crate::clipboard::reject_incomplete_local_file(&app, &item)?;
        let resources = crate::core::paths::resources_dir(&app)?;
        crate::clipboard::shared_files::resolve_item_content(&resources, &mut item)?;
        let fingerprints = app.state::<Arc<ClipboardFingerprintState>>();
        crate::clipboard::write_to_clipboard_app(&app, fingerprints.inner().as_ref(), &item)?;

        let settings = app.state::<crate::settings::SettingsStore>().snapshot();
        if settings.clipboard.content.update_on_reuse {
            increment_item_use_count(&pool, &id).await?;
            if let Err(error) = app.emit(
                crate::core::events::CLIPBOARD_UPDATED,
                serde_json::json!({
                    "id": id,
                    "kind": item.kind,
                    "deduplicated": true,
                }),
            ) {
                log::warn!("emit clipboard update after Android overlay paste failed: {error}");
            }
        }

        Ok::<_, AppError>(())
    })?;

    crate::keystroke::simulate_paste()
}

fn persist_overlay_panel_height_percent(height_percent: i32) -> Result<()> {
    if !(30..=90).contains(&height_percent) {
        return Err(
            anyhow::anyhow!("Android gesture popup height must be between 30% and 90%").into(),
        );
    }

    let app =
        super::app_handle().ok_or_else(|| anyhow::anyhow!("Android app runtime is not ready"))?;
    let next = app
        .state::<crate::settings::SettingsStore>()
        .update(serde_json::json!({
            "android": {
                "gesture": {
                    "popupHeightPercent": height_percent,
                },
            },
        }))?;
    crate::commands::emit_settings_updated(app, &next);
    Ok(())
}

#[no_mangle]
pub unsafe extern "C" fn Java_com_ayangweb_eco_1paste_EcoPasteBridge_loadOverlayItemsJson(
    raw_env: *mut jni::sys::JNIEnv,
    _class: jni::sys::jclass,
    keyword: jni::sys::jstring,
    limit: jni::sys::jint,
) -> jni::sys::jstring {
    let Ok(mut env) = jni::JNIEnv::from_raw(raw_env) else {
        return std::ptr::null_mut();
    };
    let keyword = if keyword.is_null() {
        None
    } else {
        let keyword = jni::objects::JString::from_raw(keyword);
        env.get_string(&keyword).map(String::from).ok()
    };
    let json = match std::panic::catch_unwind(|| load_overlay_items_json(keyword, i64::from(limit)))
    {
        Ok(Ok(json)) => json,
        Ok(Err(error)) => {
            log::error!("load Android overlay items failed: {error}");
            "[]".to_owned()
        }
        Err(_) => {
            log::error!("load Android overlay items panicked");
            "[]".to_owned()
        }
    };

    env.new_string(json)
        .map(jni::objects::JString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub unsafe extern "C" fn Java_com_ayangweb_eco_1paste_EcoPasteBridge_loadOverlaySyncStatusJson(
    raw_env: *mut jni::sys::JNIEnv,
    _class: jni::sys::jclass,
) -> jni::sys::jstring {
    let Ok(env) = jni::JNIEnv::from_raw(raw_env) else {
        return std::ptr::null_mut();
    };
    let json = load_overlay_sync_status_json().unwrap_or_else(|error| {
        log::error!("load Android overlay sync status failed: {error}");
        "{}".to_owned()
    });
    env.new_string(json)
        .map(jni::objects::JString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub unsafe extern "C" fn Java_com_ayangweb_eco_1paste_EcoPasteBridge_loadOverlayCloudRecordsJson(
    raw_env: *mut jni::sys::JNIEnv,
    _class: jni::sys::jclass,
    before_cursor: jni::sys::jlong,
    limit: jni::sys::jint,
) -> jni::sys::jstring {
    let Ok(env) = jni::JNIEnv::from_raw(raw_env) else {
        return std::ptr::null_mut();
    };
    let before_cursor = (before_cursor >= 0).then_some(before_cursor as u64);
    let json = load_overlay_cloud_records_json(before_cursor, u16::try_from(limit).unwrap_or(30))
        .unwrap_or_else(|error| {
            log::error!("load Android overlay cloud records failed: {error}");
            serde_json::json!({ "error": error.to_string() }).to_string()
        });
    env.new_string(json)
        .map(jni::objects::JString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub unsafe extern "C" fn Java_com_ayangweb_eco_1paste_EcoPasteBridge_syncOverlayItemJson(
    raw_env: *mut jni::sys::JNIEnv,
    _class: jni::sys::jclass,
    id: jni::sys::jstring,
    target: jni::sys::jstring,
) -> jni::sys::jstring {
    let Ok(mut env) = jni::JNIEnv::from_raw(raw_env) else {
        return std::ptr::null_mut();
    };
    let id = jni::objects::JString::from_raw(id);
    let target = jni::objects::JString::from_raw(target);
    let result = env
        .get_string(&id)
        .map(String::from)
        .and_then(|id| {
            env.get_string(&target)
                .map(String::from)
                .map(|target| (id, target))
        })
        .map_err(|error| anyhow::anyhow!("read Android sync item request failed: {error}"))
        .and_then(|(id, target)| {
            let target = match target.as_str() {
                "lan" => crate::sync::SyncTarget::Lan,
                "cloud" => crate::sync::SyncTarget::Cloud,
                _ => return Err(anyhow::anyhow!("invalid sync target")),
            };
            sync_overlay_item_json(id, target)
                .map_err(|error| anyhow::anyhow!("sync Android overlay item failed: {error}"))
        });
    let json = result.unwrap_or_else(|error| {
        log::error!("sync Android overlay item failed: {error}");
        serde_json::json!({ "error": error.to_string() }).to_string()
    });
    env.new_string(json)
        .map(jni::objects::JString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub unsafe extern "C" fn Java_com_ayangweb_eco_1paste_EcoPasteBridge_reconnectOverlayPeer(
    raw_env: *mut jni::sys::JNIEnv,
    _class: jni::sys::jclass,
    device_id: jni::sys::jstring,
) -> jni::sys::jboolean {
    let Ok(mut env) = jni::JNIEnv::from_raw(raw_env) else {
        return 0;
    };
    let device_id = jni::objects::JString::from_raw(device_id);
    let device_id = env
        .get_string(&device_id)
        .map(String::from)
        .ok()
        .filter(|value| !value.trim().is_empty());
    match reconnect_overlay_peer(device_id) {
        Ok(()) => 1,
        Err(error) => {
            log::warn!("Android overlay reconnect failed: {error}");
            0
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn Java_com_ayangweb_eco_1paste_EcoPasteBridge_reconnectOverlayCloud(
    _raw_env: *mut jni::sys::JNIEnv,
    _class: jni::sys::jclass,
) -> jni::sys::jboolean {
    match reconnect_overlay_cloud() {
        Ok(()) => 1,
        Err(error) => {
            log::warn!("Android overlay cloud reconnect failed: {error}");
            0
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn Java_com_ayangweb_eco_1paste_EcoPasteBridge_pasteOverlayItem(
    raw_env: *mut jni::sys::JNIEnv,
    _class: jni::sys::jclass,
    id: jni::sys::jstring,
) -> jni::sys::jboolean {
    let Ok(mut env) = jni::JNIEnv::from_raw(raw_env) else {
        return 0;
    };
    let id = jni::objects::JString::from_raw(id);
    let result = env
        .get_string(&id)
        .map(String::from)
        .map_err(|error| anyhow::anyhow!("read Android overlay item id failed: {error}"))
        .and_then(|id| {
            paste_overlay_item(id)
                .map_err(|error| anyhow::anyhow!("paste Android overlay item failed: {error}"))
        });
    match result {
        Ok(()) => 1,
        Err(error) => {
            log::error!("paste Android overlay item failed: {error}");
            0
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn Java_com_ayangweb_eco_1paste_EcoPasteBridge_persistOverlayPanelHeightPercent(
    _raw_env: *mut jni::sys::JNIEnv,
    _class: jni::sys::jclass,
    height_percent: jni::sys::jint,
) -> jni::sys::jboolean {
    match std::panic::catch_unwind(|| persist_overlay_panel_height_percent(height_percent)) {
        Ok(Ok(())) => 1,
        Ok(Err(error)) => {
            log::error!("persist Android overlay panel height failed: {error}");
            0
        }
        Err(_) => {
            log::error!("persist Android overlay panel height panicked");
            0
        }
    }
}
