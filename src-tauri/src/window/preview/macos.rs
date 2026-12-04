//! macOS 剪贴板预览窗口 NSPanel 适配。

#![allow(clippy::unused_unit)]

use tauri::{AppHandle, Manager, PhysicalRect, PhysicalSize, WebviewWindow};
use tauri_nspanel::{tauri_panel, ManagerExt, PanelLevel, WebviewWindowExt};

use super::layout::apply_preview_window_bounds;
use crate::core::Result;
use crate::window::{get_window, CLIPBOARD_PREVIEW_WINDOW_LABEL};

tauri_panel! {
    panel!(PreviewPanel {
        config: {
            is_floating_panel: true,
            can_become_key_window: false,
            can_become_main_window: false
        }
    })
}

pub(super) fn ensure_preview_panel(app: &AppHandle, window: &WebviewWindow) -> Result<()> {
    let handle = app.clone();
    let preview_window = window.clone();
    let (tx, rx) = std::sync::mpsc::channel();

    app.run_on_main_thread(move || {
        let result = setup_macos_preview_panel(&handle, &preview_window);
        let _ = tx.send(result);
    })
    .map_err(|e| anyhow::anyhow!(e))?;

    rx.recv()
        .map_err(|e| anyhow::anyhow!("preview panel setup channel closed: {e}"))?
}

fn setup_macos_preview_panel(app: &AppHandle, window: &WebviewWindow) -> Result<()> {
    let _ = window.set_background_color(Some(tauri_utils::config::Color(0, 0, 0, 0)));
    let panel = match app.get_webview_panel(CLIPBOARD_PREVIEW_WINDOW_LABEL) {
        Ok(panel) => panel,
        Err(_) => window
            .to_panel::<PreviewPanel>()
            .map_err(|e| anyhow::anyhow!("to_panel failed: {e:?}"))?,
    };

    panel.set_level(PanelLevel::Status.value());
    panel.set_ignores_mouse_events(true);

    Ok(())
}

pub(super) fn raise_preview_window(app: &AppHandle, _window: &WebviewWindow) -> Result<()> {
    let handle = app.clone();

    app.run_on_main_thread(move || {
        if let Ok(panel) = handle.get_webview_panel(CLIPBOARD_PREVIEW_WINDOW_LABEL) {
            panel.set_level(PanelLevel::Status.value());
            panel.set_ignores_mouse_events(true);
        }
    })
    .map_err(|e| anyhow::anyhow!(e))?;

    Ok(())
}

pub(super) fn show_preview_window(
    app: &AppHandle,
    _window: &WebviewWindow,
    work_area: &PhysicalRect<i32, u32>,
) -> Result<()> {
    let handle = app.clone();
    let preview_window = get_window(app, CLIPBOARD_PREVIEW_WINDOW_LABEL)?;
    let work_area = *work_area;
    let (tx, rx) = std::sync::mpsc::channel();

    app.run_on_main_thread(move || {
        let result = (|| -> Result<()> {
            apply_preview_window_bounds(&preview_window, &work_area)?;
            let panel = handle
                .get_webview_panel(CLIPBOARD_PREVIEW_WINDOW_LABEL)
                .map_err(|e| anyhow::anyhow!("preview panel not found: {e:?}"))?;
            panel.set_ignores_mouse_events(true);
            panel.set_level(PanelLevel::Status.value());
            panel.show();
            Ok(())
        })();
        let _ = tx.send(result);
    })
    .map_err(|e| anyhow::anyhow!(e))?;

    rx.recv()
        .map_err(|e| anyhow::anyhow!("preview panel show channel closed: {e}"))?
}

pub(super) fn hide_preview_window(app: &AppHandle, _window: &WebviewWindow) -> Result<()> {
    let handle = app.clone();

    app.run_on_main_thread(move || {
        if let Ok(panel) = handle.get_webview_panel(CLIPBOARD_PREVIEW_WINDOW_LABEL) {
            panel.hide();
        }
    })
    .map_err(|e| anyhow::anyhow!(e))?;

    Ok(())
}

pub(super) fn preview_window_size(work_area: &PhysicalRect<i32, u32>) -> PhysicalSize<u32> {
    PhysicalSize::new(work_area.size.width, work_area.size.height)
}
