//! 各次级与辅助窗口的按需构建入口。

#[cfg(target_os = "android")]
mod imp {
    use tauri::AppHandle;

    use crate::core::Result;

    pub fn build_preference_window(_app_handle: &AppHandle) -> Result<()> {
        Ok(())
    }

    pub fn build_update_window(_app_handle: &AppHandle) -> Result<()> {
        Ok(())
    }

    pub fn build_onboarding_window(_app_handle: &AppHandle) -> Result<()> {
        Ok(())
    }

    pub fn build_cloud_devices_window(_app_handle: &AppHandle) -> Result<()> {
        Ok(())
    }

    pub fn build_cloud_records_window(_app_handle: &AppHandle) -> Result<()> {
        Ok(())
    }

    pub fn build_cloud_details_window(_app_handle: &AppHandle) -> Result<()> {
        Ok(())
    }

    pub fn build_lan_details_window(_app_handle: &AppHandle) -> Result<()> {
        Ok(())
    }
}

#[cfg(not(target_os = "android"))]
mod imp {
    use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

    use super::super::{
        CLOUD_DETAILS_WINDOW_LABEL, CLOUD_DEVICES_WINDOW_LABEL, CLOUD_RECORDS_WINDOW_LABEL,
        LAN_DETAILS_WINDOW_LABEL, ONBOARDING_WINDOW_LABEL, PREFERENCE_WINDOW_LABEL,
        UPDATE_WINDOW_LABEL,
    };
    use crate::core::Result;

    fn configure_titlebar<'r>(
        builder: WebviewWindowBuilder<'r, tauri::Wry, AppHandle>,
    ) -> WebviewWindowBuilder<'r, tauri::Wry, AppHandle> {
        #[cfg(target_os = "macos")]
        return builder
            .title_bar_style(tauri::TitleBarStyle::Overlay)
            .hidden_title(true);

        #[cfg(not(target_os = "macos"))]
        builder
    }

    fn configure_update_window(window: &WebviewWindow) -> Result<()> {
        #[cfg(target_os = "windows")]
        return super::super::windows::configure_update_window(window);

        #[cfg(not(target_os = "windows"))]
        {
            let _ = window;
            Ok(())
        }
    }

    fn build_secondary_window(
        app_handle: &AppHandle,
        label: &str,
        route: &str,
        title: &str,
        size: (f64, f64),
        min_size: (f64, f64),
    ) -> Result<()> {
        if app_handle.get_webview_window(label).is_some() {
            return Ok(());
        }

        let builder = WebviewWindowBuilder::new(app_handle, label, WebviewUrl::App(route.into()))
            .title(title)
            .inner_size(size.0, size.1)
            .min_inner_size(min_size.0, min_size.1)
            .center()
            .maximizable(false)
            .skip_taskbar(true)
            .accept_first_mouse(true)
            .disable_drag_drop_handler()
            .visible(false);

        configure_titlebar(builder)
            .build()
            .map_err(|err| anyhow::anyhow!("build window {label}: {err}"))?;

        Ok(())
    }

    /// 按需重建 preference 窗口。preference 不再由 Tauri 配置预创建（改为 `DestroyWhenIdle`），
    /// 故所有选项必须在此用 builder 完整复刻原 `tauri.conf.json` 声明，否则重建后行为漂移。
    ///
    /// 建窗后保持 `visible: false`：由 [`super::super::show_window`] 统一走恢复几何 + 平台 show 流程，
    /// 与其它窗口的显示路径一致。
    pub fn build_preference_window(app_handle: &AppHandle) -> Result<()> {
        build_secondary_window(
            app_handle,
            PREFERENCE_WINDOW_LABEL,
            "index.html/#/preference",
            "EcoPaste Preference",
            (960.0, 600.0),
            (960.0, 600.0),
        )
    }

    /// 按需创建或重建云端设备弹窗窗口。
    pub fn build_cloud_devices_window(app_handle: &AppHandle) -> Result<()> {
        build_secondary_window(
            app_handle,
            CLOUD_DEVICES_WINDOW_LABEL,
            "index.html/#/cloud-devices",
            "EcoPaste Cloud Devices",
            (540.0, 560.0),
            (420.0, 400.0),
        )
    }

    /// 按需创建或重建云端剪贴板记录弹窗窗口。
    pub fn build_cloud_records_window(app_handle: &AppHandle) -> Result<()> {
        build_secondary_window(
            app_handle,
            CLOUD_RECORDS_WINDOW_LABEL,
            "index.html/#/cloud-records",
            "EcoPaste Cloud Records",
            (580.0, 620.0),
            (440.0, 420.0),
        )
    }

    /// 按需创建或重建云端节点与网络详情弹窗窗口。
    pub fn build_cloud_details_window(app_handle: &AppHandle) -> Result<()> {
        build_secondary_window(
            app_handle,
            CLOUD_DETAILS_WINDOW_LABEL,
            "index.html/#/cloud-details",
            "EcoPaste Cloud Details",
            (500.0, 520.0),
            (400.0, 380.0),
        )
    }

    /// 按需创建或重建局域网节点与设备详情弹窗窗口。
    pub fn build_lan_details_window(app_handle: &AppHandle) -> Result<()> {
        build_secondary_window(
            app_handle,
            LAN_DETAILS_WINDOW_LABEL,
            "index.html/#/lan-details",
            "EcoPaste LAN Details",
            (520.0, 540.0),
            (400.0, 400.0),
        )
    }

    /// 按需创建软件更新窗口。更新流程由 Rust updater 命令驱动，窗口只负责渲染状态。
    pub fn build_update_window(app_handle: &AppHandle) -> Result<()> {
        if app_handle.get_webview_window(UPDATE_WINDOW_LABEL).is_some() {
            return Ok(());
        }

        let builder = WebviewWindowBuilder::new(
            app_handle,
            UPDATE_WINDOW_LABEL,
            WebviewUrl::App("index.html/#/update".into()),
        )
        .title("EcoPaste Update")
        .inner_size(520.0, 230.0)
        .min_inner_size(520.0, 230.0)
        .center()
        .maximizable(false)
        .resizable(false)
        .minimizable(false)
        .visible_on_all_workspaces(true)
        .skip_taskbar(false)
        .accept_first_mouse(true)
        .disable_drag_drop_handler()
        .decorations(true)
        .transparent(false)
        .visible(false);

        let window = configure_titlebar(builder)
            .build()
            .map_err(|err| anyhow::anyhow!("build update window: {err}"))?;

        configure_update_window(&window)?;

        Ok(())
    }

    /// 按需创建首次启动引导窗口。引导窗口始终无边框、深色 UI、打开时居中。
    pub fn build_onboarding_window(app_handle: &AppHandle) -> Result<()> {
        if app_handle
            .get_webview_window(ONBOARDING_WINDOW_LABEL)
            .is_some()
        {
            return Ok(());
        }

        WebviewWindowBuilder::new(
            app_handle,
            ONBOARDING_WINDOW_LABEL,
            WebviewUrl::App("index.html/#/onboarding".into()),
        )
        .title("EcoPaste Onboarding")
        .inner_size(900.0, 600.0)
        .center()
        .resizable(false)
        .maximizable(false)
        .decorations(false)
        .transparent(true)
        .accept_first_mouse(true)
        .disable_drag_drop_handler()
        .visible(false)
        .build()
        .map_err(|err| anyhow::anyhow!("build onboarding window: {err}"))?;

        Ok(())
    }
}

pub use imp::*;
