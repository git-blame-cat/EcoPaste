//! Windows 剪贴板预览窗口置顶与尺寸适配。

use tauri::{AppHandle, PhysicalRect, PhysicalSize, WebviewWindow};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    SetWindowPos, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW,
};

use crate::core::Result;

pub(super) fn ensure_preview_panel(_app: &AppHandle, _window: &WebviewWindow) -> Result<()> {
    Ok(())
}

pub(super) fn raise_preview_window(_app: &AppHandle, window: &WebviewWindow) -> Result<()> {
    window
        .set_always_on_top(true)
        .map_err(|e| anyhow::anyhow!(e))?;
    raise_windows_preview_window(window, false)?;

    Ok(())
}

pub(super) fn show_preview_window(
    _app: &AppHandle,
    window: &WebviewWindow,
    _work_area: &PhysicalRect<i32, u32>,
) -> Result<()> {
    window.show().map_err(|e| anyhow::anyhow!(e))?;
    raise_windows_preview_window(window, true)?;

    Ok(())
}

pub(super) fn hide_preview_window(_app: &AppHandle, window: &WebviewWindow) -> Result<()> {
    window.hide().map_err(|e| anyhow::anyhow!(e))?;
    Ok(())
}

/// Windows 避免精确全屏触发系统勿扰模式。
pub(super) fn preview_window_size(work_area: &PhysicalRect<i32, u32>) -> PhysicalSize<u32> {
    PhysicalSize::new(
        work_area.size.width.saturating_sub(1),
        work_area.size.height,
    )
}

/// 将预览窗口重新压到 Windows topmost 栈顶，避免被同为 always-on-top 的剪贴板窗口盖住。
fn raise_windows_preview_window(window: &WebviewWindow, show: bool) -> Result<()> {
    let raw_hwnd = window.hwnd().map_err(|e| anyhow::anyhow!(e))?;
    let hwnd = HWND(raw_hwnd.0 as isize);
    let mut flags = SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE;

    if show {
        flags |= SWP_SHOWWINDOW;
    }

    unsafe {
        SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, flags).map_err(|e| anyhow::anyhow!(e))?;
    }

    Ok(())
}
