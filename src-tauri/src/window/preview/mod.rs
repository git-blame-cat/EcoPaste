//! 系统级剪贴板预览窗口骨架。
//!
//! 预览窗口是透明的 full-screen overlay：Rust 负责按需建窗、复用窗口、
//! 收集坐标上下文并广播，前端在该窗口内渲染预览内容与连接曲线。
//! 窗口接入生命周期管理（`DestroyWhenIdle`）：隐藏空闲后销毁 WebView 释放内存，
//! 仅在预览请求到达时按需建窗，不随剪贴板窗口显示预热。

#![allow(clippy::unused_unit)]

#[cfg(not(target_os = "android"))]
mod layout;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

#[cfg(target_os = "macos")]
use macos as platform;
#[cfg(target_os = "windows")]
use windows as platform;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewAnchorRect {
    pub left: f64,
    pub top: f64,
    pub width: f64,
    pub height: f64,
    pub pointer_y: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewWorkArea {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewClipboardWindowRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewRect {
    pub left: f64,
    pub top: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PreviewPlacement {
    #[cfg(not(target_os = "android"))]
    Right,
    #[cfg(not(target_os = "android"))]
    Left,
    #[cfg(not(target_os = "android"))]
    Bottom,
    #[cfg(not(target_os = "android"))]
    Top,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewLayout {
    pub overlay_rect: PreviewRect,
    pub source_rect: PreviewRect,
    pub panel_rect: PreviewRect,
    pub placement: PreviewPlacement,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipboardPreviewState {
    pub request_id: u64,
    pub session_id: u64,
    pub item_id: String,
    pub anchor: PreviewAnchorRect,
    pub scale_factor: f64,
    pub work_area: PreviewWorkArea,
    pub clipboard_window: Option<PreviewClipboardWindowRect>,
    pub layout: PreviewLayout,
}

#[cfg(target_os = "android")]
mod imp {
    use tauri::AppHandle;

    use super::{ClipboardPreviewState, PreviewAnchorRect};
    use crate::core::Result;

    pub fn show_clipboard_preview(
        _app: &AppHandle,
        _item_id: String,
        _anchor: PreviewAnchorRect,
    ) -> Result<Option<ClipboardPreviewState>> {
        Ok(None)
    }

    pub fn close_clipboard_preview(_app: &AppHandle) -> Result<()> {
        Ok(())
    }

    pub fn suppress_for_clipboard_hide(_app: &AppHandle) {}

    pub fn resume_after_clipboard_show() {}

    pub fn get_clipboard_preview_state() -> Result<Option<ClipboardPreviewState>> {
        Ok(None)
    }

    pub fn build_clipboard_preview_window(_app: &AppHandle) -> Result<()> {
        Ok(())
    }
}

#[cfg(not(target_os = "android"))]
mod imp {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{LazyLock, Mutex};
    use std::time::Duration;

    use tauri::{
        AppHandle, Emitter, Manager, PhysicalRect, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
    };
    use tokio::task::AbortHandle;

    use super::layout::{
        apply_preview_window_bounds, build_preview_layout, clipboard_window_rect,
        preview_overlay_bounds, resolve_preview_monitor, validate_anchor,
    };
    use super::{platform, ClipboardPreviewState, PreviewAnchorRect, PreviewWorkArea};
    use crate::core::Result;
    use crate::window::{
        get_window, lifecycle, CLIPBOARD_PREVIEW_WINDOW_LABEL, CLIPBOARD_WINDOW_LABEL,
    };

    const PREVIEW_UPDATED_EVENT: &str = crate::core::events::PREVIEW_UPDATED;
    const PREVIEW_HIDE_DELAY_MS: u64 = 180;

    static PREVIEW_REQUEST_ID: AtomicU64 = AtomicU64::new(0);
    static PREVIEW_PRESENTED_REQUEST_ID: AtomicU64 = AtomicU64::new(0);
    static PREVIEW_SESSION_ID: AtomicU64 = AtomicU64::new(0);
    static PREVIEW_SUPPRESSED: AtomicBool = AtomicBool::new(false);
    static PREVIEW_STATE: LazyLock<Mutex<Option<ClipboardPreviewState>>> =
        LazyLock::new(|| Mutex::new(None));
    static PREVIEW_HIDE_TASK: LazyLock<Mutex<Option<PreviewHideTask>>> =
        LazyLock::new(|| Mutex::new(None));

    /// 串行化建窗：多个预览请求（如连续 hover）可能并发走到「检查不存在 → 建窗」，
    /// 都过了存在性检查会触发重复 label 建窗报错。建窗都来自命令/后台线程、主线程从不持锁，
    /// 不会与 builder 内部的主线程派发互锁。
    static PREVIEW_BUILD_LOCK: Mutex<()> = Mutex::new(());

    struct PreviewHideTask {
        request_id: u64,
        abort_handle: Option<AbortHandle>,
    }

    /// 打开或重定向预览窗口，并把最新预览状态广播到预览 webview。
    pub fn show_clipboard_preview(
        app: &AppHandle,
        item_id: String,
        anchor: PreviewAnchorRect,
    ) -> Result<Option<ClipboardPreviewState>> {
        validate_anchor(&anchor)?;

        if PREVIEW_SUPPRESSED.load(Ordering::SeqCst) || !is_clipboard_window_visible(app) {
            close_clipboard_preview_now(app)?;
            return Ok(None);
        }

        let request_id = PREVIEW_REQUEST_ID.fetch_add(1, Ordering::SeqCst) + 1;
        cancel_preview_window_hide();
        let session_id = preview_session_id_for_show();
        let monitor = resolve_preview_monitor(app)?;
        let work_area = preview_overlay_bounds(&monitor);
        let scale_factor = monitor.scale_factor();
        let clipboard_window = clipboard_window_rect(app);
        let layout =
            build_preview_layout(&anchor, scale_factor, &work_area, clipboard_window.as_ref());

        let state = ClipboardPreviewState {
            request_id,
            session_id,
            item_id,
            anchor,
            scale_factor,
            work_area: PreviewWorkArea {
                x: work_area.position.x,
                y: work_area.position.y,
                width: work_area.size.width,
                height: work_area.size.height,
            },
            layout,
            clipboard_window,
        };

        let previous = get_clipboard_preview_state()?;
        let reusable = can_reuse_preview_state(
            previous.as_ref(),
            &state,
            PREVIEW_PRESENTED_REQUEST_ID.load(Ordering::SeqCst),
        );
        let existing = app
            .get_webview_window(CLIPBOARD_PREVIEW_WINDOW_LABEL)
            .filter(|window| reusable && window.is_visible().unwrap_or(false));
        let update_content = existing.is_none();
        let window = match existing {
            Some(window) => window,
            None => ensure_preview_window(app)?,
        };

        if update_content {
            prepare_preview_window_for_show(app, &window, &work_area)?;
        } else {
            apply_preview_window_bounds(&window, &work_area)?;
        }

        set_preview_state(Some(state.clone()));
        if update_content {
            window
                .emit(PREVIEW_UPDATED_EVENT, &state)
                .map_err(|e| anyhow::anyhow!(e))?;
        }
        show_preview_window(app, &window, &work_area)?;
        PREVIEW_PRESENTED_REQUEST_ID.store(request_id, Ordering::SeqCst);

        Ok(Some(state))
    }

    /// 只复用同一会话中连续且已成功展示的相同状态；关闭、失败或并发请求后完整刷新。
    fn can_reuse_preview_state(
        previous: Option<&ClipboardPreviewState>,
        next: &ClipboardPreviewState,
        presented_request_id: u64,
    ) -> bool {
        previous.is_some_and(|previous| {
            previous.request_id == presented_request_id
                && previous.request_id.checked_add(1) == Some(next.request_id)
                && previous.session_id == next.session_id
                && previous.item_id == next.item_id
                && previous.anchor == next.anchor
                && previous.scale_factor == next.scale_factor
                && previous.work_area == next.work_area
                && previous.clipboard_window == next.clipboard_window
                && previous.layout == next.layout
        })
    }

    /// 隐藏预览窗口并清空当前预览状态。
    pub fn close_clipboard_preview(app: &AppHandle) -> Result<()> {
        let request_id = PREVIEW_REQUEST_ID.fetch_add(1, Ordering::SeqCst) + 1;
        cancel_preview_window_hide();
        set_preview_state(None);

        if let Some(window) = app.get_webview_window(CLIPBOARD_PREVIEW_WINDOW_LABEL) {
            window
                .emit(PREVIEW_UPDATED_EVENT, Option::<ClipboardPreviewState>::None)
                .map_err(|e| anyhow::anyhow!(e))?;
            schedule_preview_window_hide(app.clone(), window, request_id);
        }

        Ok(())
    }

    /// 立即隐藏预览窗口并清空状态；用于剪贴板窗口隐藏等不需要退出动画的路径。
    pub fn close_clipboard_preview_now(app: &AppHandle) -> Result<()> {
        PREVIEW_REQUEST_ID.fetch_add(1, Ordering::SeqCst);
        cancel_preview_window_hide();
        set_preview_state(None);

        if let Some(window) = app.get_webview_window(CLIPBOARD_PREVIEW_WINDOW_LABEL) {
            window
                .emit(PREVIEW_UPDATED_EVENT, Option::<ClipboardPreviewState>::None)
                .map_err(|e| anyhow::anyhow!(e))?;
            hide_preview_window(app, &window)?;
        }

        Ok(())
    }

    /// 剪贴板窗口开始隐藏时压制后续过期 show 请求，并立即收起预览窗口。
    pub fn suppress_for_clipboard_hide(app: &AppHandle) {
        PREVIEW_SUPPRESSED.store(true, Ordering::SeqCst);
        if let Err(error) = close_clipboard_preview_now(app) {
            log::error!("suppress preview on clipboard hide failed: {error}");
        }
    }

    /// 剪贴板窗口重新显示后允许新的预览请求进入。
    ///
    /// 不在主窗口显示热路径创建预览 WebView：macOS 会在隐藏 WebView 收到事件时恢复其
    /// WebContent 与图层树，和主窗口首次提交竞争。预览继续由真实预览请求按需创建并复用。
    pub fn resume_after_clipboard_show() {
        PREVIEW_SUPPRESSED.store(false, Ordering::SeqCst);
    }

    /// 返回预览窗口最近一次收到的状态，供预览页首屏补拉。
    pub fn get_clipboard_preview_state() -> Result<Option<ClipboardPreviewState>> {
        let guard = PREVIEW_STATE.lock().unwrap_or_else(|poisoned| {
            log::error!("preview state mutex poisoned on get, recovering");
            poisoned.into_inner()
        });

        Ok(guard.clone())
    }

    /// 按需重建预览窗口。预览窗口不再由 Tauri 配置预创建（改为空闲销毁 + 按需重建），
    /// 所有选项必须在此用 builder 完整复刻原 `tauri.conf.json` 声明，否则重建后行为漂移。
    ///
    /// 建窗后保持 `visible: false`：定位与显示由预览 show 流程统一处理；
    /// macOS 的 NSPanel 转换由 [`ensure_preview_window`] 在每次取窗时兜底执行。
    pub fn build_clipboard_preview_window(app: &AppHandle) -> Result<()> {
        let _guard = PREVIEW_BUILD_LOCK.lock().unwrap_or_else(|poisoned| {
            log::error!("preview build mutex poisoned, recovering");
            poisoned.into_inner()
        });

        if app
            .get_webview_window(CLIPBOARD_PREVIEW_WINDOW_LABEL)
            .is_some()
        {
            return Ok(());
        }

        WebviewWindowBuilder::new(
            app,
            CLIPBOARD_PREVIEW_WINDOW_LABEL,
            WebviewUrl::App("index.html/#/preview".into()),
        )
        .title("EcoPaste Preview")
        .inner_size(1.0, 1.0)
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .always_on_top(true)
        .decorations(false)
        .shadow(false)
        .transparent(true)
        .skip_taskbar(true)
        .focused(false)
        .focusable(false)
        .disable_drag_drop_handler()
        .visible(false)
        .build()
        .map_err(|err| anyhow::anyhow!("build clipboard preview window: {err}"))?;

        Ok(())
    }

    fn set_preview_state(state: Option<ClipboardPreviewState>) {
        let mut guard = PREVIEW_STATE.lock().unwrap_or_else(|poisoned| {
            log::error!("preview state mutex poisoned on set, recovering");
            poisoned.into_inner()
        });
        *guard = state;
    }

    /// 判断剪贴板窗口是否仍处于可见状态，防止过期 hover 请求在剪贴板窗口隐藏后唤起预览。
    fn is_clipboard_window_visible(app: &AppHandle) -> bool {
        app.get_webview_window(CLIPBOARD_WINDOW_LABEL)
            .and_then(|window| window.is_visible().ok())
            .unwrap_or(false)
    }

    /// 延迟隐藏真实窗口，为前端退出动画留出一小段可见时间。
    fn schedule_preview_window_hide(app: AppHandle, window: WebviewWindow, request_id: u64) {
        {
            let mut pending = PREVIEW_HIDE_TASK.lock().unwrap_or_else(|poisoned| {
                log::error!("preview hide task mutex poisoned on reserve, recovering");
                poisoned.into_inner()
            });
            if pending
                .as_ref()
                .is_some_and(|current| current.request_id > request_id)
            {
                return;
            }
            if let Some(previous) = pending.replace(PreviewHideTask {
                abort_handle: None,
                request_id,
            }) {
                if let Some(abort_handle) = previous.abort_handle {
                    abort_handle.abort();
                }
            }
        }

        let task = tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(PREVIEW_HIDE_DELAY_MS)).await;

            if PREVIEW_REQUEST_ID.load(Ordering::SeqCst) == request_id
                && get_clipboard_preview_state().ok().flatten().is_none()
            {
                if let Err(error) = hide_preview_window(&app, &window) {
                    log::error!("hide preview window after exit animation failed: {error}");
                }
            }

            clear_preview_window_hide(request_id);
        });

        let abort_handle = task.inner().abort_handle();
        let mut pending = PREVIEW_HIDE_TASK.lock().unwrap_or_else(|poisoned| {
            log::error!("preview hide task mutex poisoned on attach, recovering");
            poisoned.into_inner()
        });
        match pending.as_mut() {
            Some(current) if current.request_id == request_id => {
                current.abort_handle = Some(abort_handle);
            }
            _ => abort_handle.abort(),
        }
    }

    fn cancel_preview_window_hide() {
        let mut pending = PREVIEW_HIDE_TASK.lock().unwrap_or_else(|poisoned| {
            log::error!("preview hide task mutex poisoned on cancel, recovering");
            poisoned.into_inner()
        });
        if let Some(task) = pending.take() {
            if let Some(abort_handle) = task.abort_handle {
                abort_handle.abort();
            }
        }
    }

    fn clear_preview_window_hide(request_id: u64) {
        let mut pending = PREVIEW_HIDE_TASK.lock().unwrap_or_else(|poisoned| {
            log::error!("preview hide task mutex poisoned on clear, recovering");
            poisoned.into_inner()
        });
        if pending
            .as_ref()
            .is_some_and(|task| task.request_id == request_id)
        {
            pending.take();
        }
    }

    /// 返回本次 show 所属的可见会话 id；隐藏后再次 show 会开启新会话。
    fn preview_session_id_for_show() -> u64 {
        let guard = PREVIEW_STATE.lock().unwrap_or_else(|poisoned| {
            log::error!("preview state mutex poisoned on session, recovering");
            poisoned.into_inner()
        });

        if guard.is_some() {
            return PREVIEW_SESSION_ID.load(Ordering::SeqCst);
        }

        PREVIEW_SESSION_ID.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// 取预览窗口；已被空闲销毁（或尚未创建）时按需重建。
    /// macOS 下每次都兜底确保 NSPanel 转换完成，覆盖重建后的全新窗口。
    fn ensure_preview_window(app: &AppHandle) -> Result<WebviewWindow> {
        if app
            .get_webview_window(CLIPBOARD_PREVIEW_WINDOW_LABEL)
            .is_none()
        {
            build_clipboard_preview_window(app)?;
        }

        let window = get_window(app, CLIPBOARD_PREVIEW_WINDOW_LABEL)?;
        platform::ensure_preview_panel(app, &window)?;

        Ok(window)
    }

    fn prepare_preview_window_for_show(
        app: &AppHandle,
        window: &WebviewWindow,
        work_area: &PhysicalRect<i32, u32>,
    ) -> Result<()> {
        apply_preview_window_bounds(window, work_area)?;
        window
            .set_ignore_cursor_events(true)
            .map_err(|e| anyhow::anyhow!(e))?;
        platform::raise_preview_window(app, window)
    }

    /// 平台 show 收口点；成功后推进生命周期到 `Visible`，使未触发的空闲销毁计时器过期。
    fn show_preview_window(
        app: &AppHandle,
        window: &WebviewWindow,
        work_area: &PhysicalRect<i32, u32>,
    ) -> Result<()> {
        platform::show_preview_window(app, window, work_area)?;
        lifecycle::on_shown(app, CLIPBOARD_PREVIEW_WINDOW_LABEL);

        Ok(())
    }

    /// 平台 hide 收口点；成功后推进生命周期到 `HiddenWarm`，启动空闲销毁计时。
    /// 对已隐藏窗口的重复 hide（如剪贴板窗口隐藏时的压制路径）也会走到这里，
    /// 由生命周期管理器对重复进入 `HiddenWarm` 去重计时。
    fn hide_preview_window(app: &AppHandle, window: &WebviewWindow) -> Result<()> {
        platform::hide_preview_window(app, window)?;
        lifecycle::on_hidden(app, CLIPBOARD_PREVIEW_WINDOW_LABEL, "preview-hide");

        Ok(())
    }
}

pub use imp::*;
