//! 剪贴板预览窗口的显示器解析、边界几何与面板定位计算。

use tauri::{AppHandle, Manager, PhysicalPosition, PhysicalRect, WebviewWindow};

use super::{
    platform, PreviewAnchorRect, PreviewClipboardWindowRect, PreviewLayout, PreviewPlacement,
    PreviewRect,
};
use crate::core::Result;
use crate::window::{get_window, CLIPBOARD_WINDOW_LABEL};

const PREVIEW_PANEL_WIDTH: f64 = 680.0;
const PREVIEW_PANEL_HEIGHT: f64 = 600.0;
const PREVIEW_PANEL_GAP: f64 = 24.0;
const PREVIEW_PANEL_MARGIN: f64 = 32.0;
const PREVIEW_PANEL_MIN_WIDTH: f64 = 460.0;
const PREVIEW_PANEL_MIN_HEIGHT: f64 = 260.0;
const PREVIEW_POINTER_ANCHOR_SIZE: f64 = 1.0;

pub(super) fn validate_anchor(anchor: &PreviewAnchorRect) -> Result<()> {
    let values = [anchor.left, anchor.top, anchor.width, anchor.height];
    if !values.iter().all(|value| value.is_finite()) || anchor.width <= 0.0 || anchor.height <= 0.0
    {
        return Err(anyhow::anyhow!("preview anchor is invalid").into());
    }
    if let Some(pointer_y) = anchor.pointer_y {
        if !pointer_y.is_finite() {
            return Err(anyhow::anyhow!("preview pointer is invalid").into());
        }
    }

    Ok(())
}

pub(super) fn resolve_preview_monitor(app: &AppHandle) -> Result<tauri::Monitor> {
    let clipboard_window = get_window(app, CLIPBOARD_WINDOW_LABEL)?;
    if let Some(monitor) = clipboard_window
        .current_monitor()
        .map_err(|e| anyhow::anyhow!(e))?
    {
        return Ok(monitor);
    }

    clipboard_window
        .primary_monitor()
        .map_err(|e| anyhow::anyhow!(e))?
        .ok_or_else(|| anyhow::anyhow!("primary monitor not found").into())
}

/// 用完整显示器区域作为预览 overlay 边界，避免 macOS Dock 压缩 `work_area` 后截断连线。
pub(super) fn preview_overlay_bounds(monitor: &tauri::Monitor) -> PhysicalRect<i32, u32> {
    PhysicalRect {
        position: *monitor.position(),
        size: *monitor.size(),
    }
}

pub(super) fn apply_preview_window_bounds(
    window: &WebviewWindow,
    work_area: &PhysicalRect<i32, u32>,
) -> Result<()> {
    let size = platform::preview_window_size(work_area);
    let position = PhysicalPosition::new(work_area.position.x, work_area.position.y);

    if window.inner_position().ok() != Some(position) {
        window
            .set_position(position)
            .map_err(|e| anyhow::anyhow!(e))?;
    }
    if window.inner_size().ok() != Some(size) {
        window.set_size(size).map_err(|e| anyhow::anyhow!(e))?;
    }
    Ok(())
}

/// 返回剪贴板窗口内容区的屏幕几何，用于映射 WebView DOM rect 到预览 overlay 坐标。
pub(super) fn clipboard_window_rect(app: &AppHandle) -> Option<PreviewClipboardWindowRect> {
    let window = app.get_webview_window(CLIPBOARD_WINDOW_LABEL)?;
    let pos = window.inner_position().ok()?;
    let size = window.inner_size().ok()?;

    Some(PreviewClipboardWindowRect {
        x: pos.x,
        y: pos.y,
        width: size.width,
        height: size.height,
    })
}

pub(super) fn build_preview_layout(
    anchor: &PreviewAnchorRect,
    scale_factor: f64,
    work_area: &PhysicalRect<i32, u32>,
    clipboard_window: Option<&PreviewClipboardWindowRect>,
) -> PreviewLayout {
    let overlay_rect = PreviewRect {
        left: 0.0,
        top: 0.0,
        width: work_area.size.width as f64 / scale_factor,
        height: work_area.size.height as f64 / scale_factor,
    };
    let source_rect = resolve_source_rect(
        anchor,
        scale_factor,
        work_area,
        clipboard_window,
        overlay_rect,
    );
    let clipboard_rect = clipboard_window.map(|window| {
        let rect = resolve_clipboard_overlay_rect(window, scale_factor, work_area);

        intersect_rect(rect, overlay_rect).unwrap_or_else(|| clamp_rect(rect, overlay_rect))
    });
    let (panel_rect, placement) = resolve_panel_rect(source_rect, overlay_rect, clipboard_rect);

    PreviewLayout {
        overlay_rect,
        source_rect,
        panel_rect,
        placement,
    }
}

fn resolve_source_rect(
    anchor: &PreviewAnchorRect,
    scale_factor: f64,
    work_area: &PhysicalRect<i32, u32>,
    clipboard_window: Option<&PreviewClipboardWindowRect>,
    overlay_rect: PreviewRect,
) -> PreviewRect {
    let source = if let Some(clipboard_window) = clipboard_window {
        let main_rect = resolve_clipboard_overlay_rect(clipboard_window, scale_factor, work_area);
        let source = PreviewRect {
            left: main_rect.left + anchor.left,
            top: main_rect.top + anchor.top,
            width: anchor.width,
            height: anchor.height,
        };

        let pointer_y = anchor.pointer_y.map(|y| main_rect.top + y);

        resolve_pointer_anchor_rect(source, pointer_y)
    } else {
        let source = PreviewRect {
            left: anchor.left,
            top: anchor.top,
            width: anchor.width,
            height: anchor.height,
        };

        resolve_pointer_anchor_rect(source, anchor.pointer_y)
    };

    intersect_rect(source, overlay_rect).unwrap_or_else(|| clamp_rect(source, overlay_rect))
}

fn resolve_clipboard_overlay_rect(
    clipboard_window: &PreviewClipboardWindowRect,
    scale_factor: f64,
    work_area: &PhysicalRect<i32, u32>,
) -> PreviewRect {
    PreviewRect {
        left: (clipboard_window.x - work_area.position.x) as f64 / scale_factor,
        top: (clipboard_window.y - work_area.position.y) as f64 / scale_factor,
        width: clipboard_window.width as f64 / scale_factor,
        height: clipboard_window.height as f64 / scale_factor,
    }
}

fn resolve_pointer_anchor_rect(source: PreviewRect, pointer_y: Option<f64>) -> PreviewRect {
    let Some(pointer_y) = pointer_y else {
        return source;
    };
    let center_y = pointer_y.clamp(source.top, source.bottom());
    let top = center_y - PREVIEW_POINTER_ANCHOR_SIZE / 2.0;

    PreviewRect {
        left: source.left,
        top,
        width: source.width,
        height: PREVIEW_POINTER_ANCHOR_SIZE,
    }
}

fn resolve_panel_rect(
    source_rect: PreviewRect,
    overlay_rect: PreviewRect,
    clipboard_rect: Option<PreviewRect>,
) -> (PreviewRect, PreviewPlacement) {
    let avoid_rect = clipboard_rect.unwrap_or(source_rect);
    let bounds = inset_rect(overlay_rect, PREVIEW_PANEL_MARGIN);
    let candidates = [
        (
            PreviewPlacement::Top,
            available_panel_rect(bounds, avoid_rect, PreviewPlacement::Top),
        ),
        (
            PreviewPlacement::Right,
            available_panel_rect(bounds, avoid_rect, PreviewPlacement::Right),
        ),
        (
            PreviewPlacement::Left,
            available_panel_rect(bounds, avoid_rect, PreviewPlacement::Left),
        ),
        (
            PreviewPlacement::Bottom,
            available_panel_rect(bounds, avoid_rect, PreviewPlacement::Bottom),
        ),
    ];

    let (placement, available) = candidates
        .iter()
        .copied()
        .find(|(_, rect)| rect.width >= PREVIEW_PANEL_WIDTH && rect.height >= PREVIEW_PANEL_HEIGHT)
        .or_else(|| {
            candidates.iter().copied().find(|(_, rect)| {
                rect.width >= PREVIEW_PANEL_MIN_WIDTH && rect.height >= PREVIEW_PANEL_MIN_HEIGHT
            })
        })
        .unwrap_or_else(|| {
            candidates
                .into_iter()
                .max_by(|(_, left), (_, right)| {
                    available_panel_score(*left).total_cmp(&available_panel_score(*right))
                })
                .unwrap_or((PreviewPlacement::Top, bounds))
        });
    let panel_rect = panel_rect_inside_available(source_rect, placement, available);

    (panel_rect, placement)
}

fn available_panel_rect(
    bounds: PreviewRect,
    avoid_rect: PreviewRect,
    placement: PreviewPlacement,
) -> PreviewRect {
    match placement {
        PreviewPlacement::Top => {
            let bottom = (avoid_rect.top - PREVIEW_PANEL_GAP).clamp(bounds.top, bounds.bottom());

            PreviewRect {
                left: bounds.left,
                top: bounds.top,
                width: bounds.width,
                height: (bottom - bounds.top).max(1.0),
            }
        }
        PreviewPlacement::Right => {
            let left = (avoid_rect.right() + PREVIEW_PANEL_GAP).clamp(bounds.left, bounds.right());

            PreviewRect {
                left,
                top: bounds.top,
                width: (bounds.right() - left).max(1.0),
                height: bounds.height,
            }
        }
        PreviewPlacement::Left => {
            let right = (avoid_rect.left - PREVIEW_PANEL_GAP).clamp(bounds.left, bounds.right());

            PreviewRect {
                left: bounds.left,
                top: bounds.top,
                width: (right - bounds.left).max(1.0),
                height: bounds.height,
            }
        }
        PreviewPlacement::Bottom => {
            let top = (avoid_rect.bottom() + PREVIEW_PANEL_GAP).clamp(bounds.top, bounds.bottom());

            PreviewRect {
                left: bounds.left,
                top,
                width: bounds.width,
                height: (bounds.bottom() - top).max(1.0),
            }
        }
    }
}

fn available_panel_score(rect: PreviewRect) -> f64 {
    rect.width.min(PREVIEW_PANEL_WIDTH) * rect.height.min(PREVIEW_PANEL_HEIGHT)
}

fn panel_rect_inside_available(
    source_rect: PreviewRect,
    placement: PreviewPlacement,
    available: PreviewRect,
) -> PreviewRect {
    let width = PREVIEW_PANEL_WIDTH.min(available.width);
    let height = PREVIEW_PANEL_HEIGHT.min(available.height);
    let centered_top = (source_rect.center_y() - height / 2.0).clamp(
        available.top,
        (available.bottom() - height).max(available.top),
    );
    let centered_left = (source_rect.center_x() - width / 2.0).clamp(
        available.left,
        (available.right() - width).max(available.left),
    );

    match placement {
        PreviewPlacement::Right => PreviewRect {
            left: available.left,
            top: centered_top,
            width,
            height,
        },
        PreviewPlacement::Left => PreviewRect {
            left: available.right() - width,
            top: centered_top,
            width,
            height,
        },
        PreviewPlacement::Bottom => PreviewRect {
            left: centered_left,
            top: available.top,
            width,
            height,
        },
        PreviewPlacement::Top => PreviewRect {
            left: centered_left,
            top: available.bottom() - height,
            width,
            height,
        },
    }
}

fn clamp_rect(rect: PreviewRect, bounds: PreviewRect) -> PreviewRect {
    let max_left = (bounds.right() - rect.width).max(bounds.left);
    let max_top = (bounds.bottom() - rect.height).max(bounds.top);

    PreviewRect {
        left: rect.left.clamp(bounds.left, max_left),
        top: rect.top.clamp(bounds.top, max_top),
        width: rect.width,
        height: rect.height,
    }
}

fn intersect_rect(a: PreviewRect, b: PreviewRect) -> Option<PreviewRect> {
    let left = a.left.max(b.left);
    let top = a.top.max(b.top);
    let right = a.right().min(b.right());
    let bottom = a.bottom().min(b.bottom());

    if right <= left || bottom <= top {
        return None;
    }

    Some(PreviewRect {
        left,
        top,
        width: right - left,
        height: bottom - top,
    })
}

fn inset_rect(rect: PreviewRect, amount: f64) -> PreviewRect {
    PreviewRect {
        left: rect.left + amount,
        top: rect.top + amount,
        width: (rect.width - amount * 2.0).max(1.0),
        height: (rect.height - amount * 2.0).max(1.0),
    }
}

impl PreviewRect {
    fn right(self) -> f64 {
        self.left + self.width
    }

    fn bottom(self) -> f64 {
        self.top + self.height
    }

    fn center_x(self) -> f64 {
        self.left + self.width / 2.0
    }

    fn center_y(self) -> f64 {
        self.top + self.height / 2.0
    }
}
