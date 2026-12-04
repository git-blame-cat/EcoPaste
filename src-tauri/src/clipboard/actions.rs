//! 剪贴板读取、写回系统剪贴板与模拟粘贴编排。

use serde::Serialize;
use sqlx::SqlitePool;
use tauri::{AppHandle, Emitter, Manager};

use super::item_actions::{prepare_clipboard_item_content, reject_incomplete_local_file};
use super::{
    build_item_with_settings, detect_frontmost, materialize_source, persist_and_notify,
    AppIconStore, AppsRegistry, ClipboardFingerprintState, ClipboardReader, ImageStore,
    CLIPBOARD_UPDATED_EVENT,
};
use crate::core::{AppError, Result};
use crate::db::items::{find_item_by_id, increment_item_use_count};
use crate::db::models::{ClipboardItem, ClipboardKind};
use crate::db::DatabaseState;
use crate::settings::SettingsStore;
use crate::window;
#[cfg(not(target_os = "android"))]
use crate::window::CLIPBOARD_WINDOW_LABEL;

/// `read_clipboard` 的返回：入库后的记录 + 是否命中去重（前端据此决定提示/滚动行为）。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadClipboardResult {
    pub item: ClipboardItem,
    pub deduplicated: bool,
    /// 剪贴板为空 / 无可识别内容时为 `false`，此时 `item` 为 `None`。
    pub captured: bool,
}

/// 手动读取当前剪贴板并入库（「重新读取」）。
pub(crate) async fn read_clipboard_now(
    app: &AppHandle,
    db: &DatabaseState,
    store: &ImageStore,
    app_icon_store: &AppIconStore,
    registry: &AppsRegistry,
) -> Result<Option<ReadClipboardResult>> {
    // 先在同步段抓前台应用 + 读取剪贴板。
    let _files_guard = super::shared_files::lock().await;
    let (item_opt, source) = {
        let source = detect_frontmost(app_icon_store, registry);
        let reader = ClipboardReader::new()?;
        let settings = app.state::<SettingsStore>().snapshot();
        #[cfg(not(target_os = "android"))]
        let payload = reader.read_with_capture(&settings.clipboard.capture)?;
        #[cfg(target_os = "android")]
        let payload = reader.read_with_app(app, &settings.clipboard.capture)?;
        let item = match payload {
            Some(payload) => build_item_with_settings(
                store,
                &payload,
                &settings.clipboard.capture,
                &settings.clipboard.sensitive,
                settings.clipboard.content.copy_plain,
            )?,
            None => None,
        };
        (item, source)
        // reader 在此 drop，!Send 句柄不跨下方 await。
    };

    let Some(mut item) = item_opt else {
        return Ok(None);
    };

    let source_app = source.map(|src| materialize_source(app_icon_store, Some(registry), src));
    if let Some(src) = &source_app {
        item.source_app_id = Some(src.id.clone());
    }

    let pool = db.pool().await;
    let result = persist_and_notify(app, &pool, &item, source_app.as_ref(), None).await?;
    Ok(Some(ReadClipboardResult {
        item,
        deduplicated: result.deduplicated,
        captured: true,
    }))
}

/// 把指定历史记录写回系统剪贴板（不触发模拟粘贴）。
pub(crate) async fn write_item_to_clipboard(
    app: &AppHandle,
    db: &DatabaseState,
    store: &ImageStore,
    fingerprints: &ClipboardFingerprintState,
    id: &str,
    plain: bool,
) -> Result<()> {
    let pool = db.pool().await;
    let mut item = find_item_by_id(&pool, id)
        .await?
        .ok_or_else(|| AppError::Clipboard(format!("clipboard item not found: {id}")))?;
    reject_incomplete_local_file(app, &item)?;
    prepare_clipboard_item_content(app, &pool, &mut item).await?;

    let settings = app.state::<SettingsStore>().snapshot();
    #[cfg(not(target_os = "android"))]
    let write_plain =
        should_write_plain_for_copy(plain, item.kind, settings.clipboard.content.copy_plain);
    #[cfg(target_os = "android")]
    let _ = plain;
    let hide_after_copy = settings.clipboard.content.copy_then_hide_window;

    #[cfg(not(target_os = "android"))]
    super::write_to_clipboard(store, fingerprints, &item, write_plain)?;
    #[cfg(target_os = "android")]
    {
        let _ = store;
        super::write_to_clipboard_app(app, fingerprints, &item)?;
    }
    mark_item_reused_if_enabled(app, &pool, id, item.kind).await?;

    if hide_after_copy {
        hide_clipboard_window_after_copy(app);
    }

    Ok(())
}

/// 写回剪贴板 + 隐藏剪贴板窗口 + 触发系统级粘贴。
pub(crate) async fn paste_clipboard_item(
    app: &AppHandle,
    db: &DatabaseState,
    store: &ImageStore,
    fingerprints: &ClipboardFingerprintState,
    id: &str,
    plain: bool,
) -> Result<()> {
    #[cfg(target_os = "macos")]
    let paste_target_pid = window::macos::clipboard_paste_target_pid()?;

    #[cfg(target_os = "macos")]
    ensure_macos_paste_permission(app).await?;

    let pool = db.pool().await;
    let mut item = find_item_by_id(&pool, id)
        .await?
        .ok_or_else(|| AppError::Clipboard(format!("clipboard item not found: {id}")))?;
    reject_incomplete_local_file(app, &item)?;
    prepare_clipboard_item_content(app, &pool, &mut item).await?;

    #[cfg(not(target_os = "android"))]
    let settings = app.state::<SettingsStore>().snapshot();
    #[cfg(not(target_os = "android"))]
    let write_plain = should_write_plain_for_paste(
        plain,
        item.kind,
        settings.clipboard.content.paste_plain,
        settings.clipboard.content.paste_files_as_path,
    );
    #[cfg(target_os = "android")]
    let _ = plain;

    #[cfg(not(target_os = "android"))]
    super::write_to_clipboard(store, fingerprints, &item, write_plain)?;
    #[cfg(target_os = "android")]
    {
        let _ = store;
        super::write_to_clipboard_app(app, fingerprints, &item)?;
    }
    mark_item_reused_if_enabled(app, &pool, id, item.kind).await?;

    #[cfg(target_os = "android")]
    {
        let _ = crate::commands::android::minimize_android_app().await;
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    }
    #[cfg(not(target_os = "android"))]
    {
        let clipboard_window_pinned = window::is_clipboard_window_pinned();

        if clipboard_window_pinned {
            // 固定时窗口保持可见：macOS 上 panel 仍是 key window 会吞掉 ⌘V，需先 resign key
            // 让键焦点回到前台 App 的窗口；Windows 剪贴板窗口 focusable=false，无需处理。
            #[cfg(target_os = "macos")]
            if let Err(err) = window::macos::resign_clipboard_panel_key(app) {
                log::warn!("resign clipboard panel key before paste failed: {err:?}");
            }
        } else if let Err(err) = window::hide_window(app, CLIPBOARD_WINDOW_LABEL) {
            log::warn!("hide clipboard window before paste failed: {err:?}");
        }

        #[cfg(target_os = "macos")]
        window::macos::wait_for_clipboard_panel_main_thread(app).await?;

        #[cfg(target_os = "macos")]
        if let Err(err) = window::macos::restore_clipboard_paste_target(app, paste_target_pid).await
        {
            log::warn!("restore clipboard paste target failed: {err:?}");
            if !clipboard_window_pinned {
                match window::show_window(app, CLIPBOARD_WINDOW_LABEL) {
                    Ok(()) => {
                        if let Err(show_err) =
                            window::macos::wait_for_clipboard_panel_main_thread(app).await
                        {
                            log::warn!(
                                "wait for clipboard panel after paste failure failed: {show_err:?}"
                            );
                        }
                    }
                    Err(show_err) => {
                        log::warn!(
                            "show clipboard window after paste target restore failed: {show_err:?}"
                        );
                    }
                }
            }
            return Err(AppError::Clipboard(
                crate::i18n::commands::label(
                    crate::i18n::current_language(app),
                    crate::i18n::commands::Key::PasteTargetUnavailable,
                )
                .to_owned(),
            ));
        }

        // hide / resign 都是 run_on_main_thread 异步派发；不等一拍，simulate_paste 的 ⌘V
        // 会赶在 panel 真正 order_out / 让出 key 前命中 panel 自己（webview 吞掉）。
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }

    crate::keystroke::simulate_paste()?;

    // 固定窗口下粘贴完把 key 拿回来，让用户继续用键盘 / 列表操作；
    // 再等一拍让 ⌘V 事件被目标 App 消费完，避免 make_key 抢回焦点把按键吞回 panel。
    if window::is_clipboard_window_pinned() {
        #[cfg(target_os = "macos")]
        {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            if let Err(err) = window::macos::make_clipboard_panel_key(app) {
                log::warn!("restore clipboard panel key after paste failed: {err:?}");
            }
        }
    }

    Ok(())
}

/// macOS 会静默丢弃未获辅助功能授权的 CGEvent；预检并触发系统授权提示，避免假成功。
#[cfg(target_os = "macos")]
async fn ensure_macos_paste_permission(app: &AppHandle) -> Result<()> {
    if tauri_plugin_macos_permissions::check_accessibility_permission().await {
        return Ok(());
    }

    tauri_plugin_macos_permissions::request_accessibility_permission().await;
    let message = crate::i18n::commands::label(
        crate::i18n::current_language(app),
        crate::i18n::commands::Key::PasteAccessibilityRequired,
    );

    Err(AppError::Clipboard(message.to_owned()))
}

/// 计算复制写回是否强制走纯文本；默认复制纯文本只作用于文本记录。
#[cfg(not(target_os = "android"))]
fn should_write_plain_for_copy(force_plain: bool, kind: ClipboardKind, copy_plain: bool) -> bool {
    force_plain || kind == ClipboardKind::Text && copy_plain
}

/// 计算粘贴写回是否强制走纯文本；文本去格式与文件路径粘贴分别由各自设置控制。
#[cfg(not(target_os = "android"))]
fn should_write_plain_for_paste(
    force_plain: bool,
    kind: ClipboardKind,
    paste_plain: bool,
    paste_files_as_path: bool,
) -> bool {
    force_plain
        || kind == ClipboardKind::Text && paste_plain
        || kind == ClipboardKind::Files && paste_files_as_path
}

/// 按设置决定是否把复制 / 粘贴历史记录计为一次复用。
async fn mark_item_reused_if_enabled(
    app: &AppHandle,
    pool: &SqlitePool,
    id: &str,
    kind: ClipboardKind,
) -> Result<()> {
    let settings = app.state::<SettingsStore>().snapshot();
    if !settings.clipboard.content.update_on_reuse {
        return Ok(());
    }

    increment_item_use_count(pool, id).await?;
    if let Err(err) = app.emit(
        CLIPBOARD_UPDATED_EVENT,
        serde_json::json!({
            "id": id,
            "kind": kind,
            "deduplicated": true,
        }),
    ) {
        log::warn!("emit {CLIPBOARD_UPDATED_EVENT} after item reuse failed: {err}");
    }

    Ok(())
}

/// 从历史复制后按设置隐藏剪贴板窗口；固定状态下尊重用户显式 pin。
fn hide_clipboard_window_after_copy(app: &AppHandle) {
    #[cfg(target_os = "android")]
    {
        let _ = app;
        std::mem::drop(tauri::async_runtime::spawn(async {
            let _ = crate::commands::android::minimize_android_app().await;
        }));
    }
    #[cfg(not(target_os = "android"))]
    {
        if window::is_clipboard_window_pinned() {
            return;
        }

        if let Err(err) = window::hide_window(app, CLIPBOARD_WINDOW_LABEL) {
            log::warn!("hide clipboard window after copy failed: {err:?}");
        }
    }
}
