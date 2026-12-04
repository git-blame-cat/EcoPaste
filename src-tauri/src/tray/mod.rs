//! 系统托盘：Rust 侧实现。
//!
//! - icon 使用单色线条资源：`assets/tray-mac.ico`（macOS 走模板图标）/ `assets/tray.ico`（Windows 按任务栏浅/深色自动切换黑白线条）。
//! - 菜单文案做 i18n，跟随 `Appearance.language` 即时切换（见 [`crate::i18n::tray`]）。
//! - 显隐跟随 `General.tray_icon`；语言或显隐变更后由 `commands/settings.rs` 调用 [`apply`] 同步。

#[cfg(target_os = "windows")]
mod windows;

#[cfg(target_os = "android")]
mod imp {
    use tauri::AppHandle;

    use crate::core::Result;
    use crate::settings::Settings;

    pub fn apply(_app: &AppHandle, _settings: &Settings) -> Result<()> {
        Ok(())
    }
}

#[cfg(not(target_os = "android"))]
mod imp {
    use anyhow::Context;
    #[cfg(not(target_os = "windows"))]
    use tauri::image::Image;
    use tauri::menu::{Menu, MenuBuilder, MenuItem, PredefinedMenuItem};
    #[cfg(not(target_os = "windows"))]
    use tauri::path::BaseDirectory;
    use tauri::tray::TrayIconBuilder;
    use tauri::{AppHandle, Manager};
    use tauri_plugin_opener::OpenerExt;

    use crate::clipboard::WatcherPause;
    use crate::core::Result;
    use crate::i18n::tray as tray_i18n;
    use crate::i18n::tray::Key;
    use crate::settings::{Language, Settings};
    use crate::window::{self, PREFERENCE_WINDOW_LABEL};

    const TRAY_ID: &str = "app-tray";
    const GITHUB_URL: &str = "https://github.com/EcoPasteHub/EcoPaste";

    const MENU_PREFERENCE: &str = "tray::preference";
    const MENU_TOGGLE_LISTEN: &str = "tray::toggle_listen";
    const MENU_OPEN_SOURCE: &str = "tray::open_source";
    const MENU_CHECK_FOR_UPDATES: &str = "tray::check_for_updates";
    const MENU_RELAUNCH: &str = "tray::relaunch";
    const MENU_EXIT: &str = "tray::exit";

    #[cfg(target_os = "windows")]
    mod platform {
        use tauri::image::Image;
        use tauri::tray::{TrayIcon, TrayIconEvent};
        use tauri::AppHandle;

        use super::super::windows;
        use crate::core::Result;

        pub(super) struct InitToken(bool);

        pub(super) fn build_initial_icon(_app: &AppHandle) -> Result<(Image<'static>, InitToken)> {
            let initial_light = windows::is_taskbar_light();
            Ok((
                windows::build_tray_icon(initial_light),
                InitToken(initial_light),
            ))
        }

        pub(super) fn handle_tray_icon_event(tray: &TrayIcon, event: &TrayIconEvent) {
            windows::handle_tray_icon_event(tray, event);
        }

        pub(super) fn after_build(app: &AppHandle, tray_id: &'static str, token: InitToken) {
            windows::spawn_theme_watcher(app.clone(), tray_id, token.0);
        }
    }

    #[cfg(not(target_os = "windows"))]
    mod platform {
        use tauri::image::Image;
        use tauri::tray::{TrayIcon, TrayIconEvent};
        use tauri::AppHandle;

        use super::load_icon;
        use crate::core::Result;

        pub(super) struct InitToken;

        pub(super) fn build_initial_icon(app: &AppHandle) -> Result<(Image<'static>, InitToken)> {
            Ok((load_icon(app)?, InitToken))
        }

        pub(super) fn handle_tray_icon_event(_tray: &TrayIcon, _event: &TrayIconEvent) {}

        pub(super) fn after_build(_app: &AppHandle, _tray_id: &'static str, _token: InitToken) {}
    }

    pub fn init(app: &AppHandle, settings: &Settings) -> Result<()> {
        let lang = settings.appearance.language;
        let version = app.package_info().version.to_string();
        let paused = app
            .try_state::<WatcherPause>()
            .map(|s| s.is_paused())
            .unwrap_or(false);

        let (icon, init_token) = platform::build_initial_icon(app)?;
        let menu = build_menu(app, lang, &version, paused)?;

        let tray = TrayIconBuilder::with_id(TRAY_ID)
            .icon(icon)
            .icon_as_template(cfg!(target_os = "macos"))
            .show_menu_on_left_click(cfg!(target_os = "macos"))
            .tooltip(format!("EcoPaste v{version}"))
            .menu(&menu)
            .on_menu_event(|app, event| handle_menu_event(app, event.id().as_ref()))
            .on_tray_icon_event(|tray, event| {
                // macOS 左键已经走 show_menu_on_left_click，不在这里处理；
                // Windows 左键单击显剪贴板窗口。
                platform::handle_tray_icon_event(tray, &event);
            })
            .build(app)
            .context("build tray icon failed")?;

        if let Err(err) = tray.set_visible(settings.general.tray_icon) {
            log::warn!("tray set_visible on init failed: {err}");
        }

        platform::after_build(app, TRAY_ID, init_token);

        Ok(())
    }

    /// 根据最新 settings 更新菜单和可见性。语言变了就重建菜单；显隐位变了就 set_visible。
    pub fn apply(app: &AppHandle, settings: &Settings) -> Result<()> {
        let Some(tray) = app.tray_by_id(TRAY_ID) else {
            return Ok(());
        };
        let version = app.package_info().version.to_string();
        let paused = app
            .try_state::<WatcherPause>()
            .map(|s| s.is_paused())
            .unwrap_or(false);
        let menu = build_menu(app, settings.appearance.language, &version, paused)?;
        tray.set_menu(Some(menu)).context("tray set_menu failed")?;
        tray.set_visible(settings.general.tray_icon)
            .context("tray set_visible failed")?;
        Ok(())
    }

    /// 重建菜单但不动可见性，用于「停止/开启监听」翻转后只刷文案。
    fn rebuild_menu(app: &AppHandle) -> Result<()> {
        let Some(tray) = app.tray_by_id(TRAY_ID) else {
            return Ok(());
        };
        let lang = app
            .try_state::<crate::settings::SettingsStore>()
            .map(|s| s.snapshot().appearance.language)
            .unwrap_or_default();
        let version = app.package_info().version.to_string();
        let paused = app
            .try_state::<WatcherPause>()
            .map(|s| s.is_paused())
            .unwrap_or(false);
        let menu = build_menu(app, lang, &version, paused)?;
        tray.set_menu(Some(menu)).context("tray set_menu failed")?;
        Ok(())
    }

    #[cfg(not(target_os = "windows"))]
    fn load_icon(app: &AppHandle) -> Result<Image<'static>> {
        let path = app
            .path()
            .resolve("assets/tray-mac.ico", BaseDirectory::Resource)
            .context("resolve tray icon resource assets/tray-mac.ico")?;
        Ok(Image::from_path(&path).with_context(|| format!("load tray icon from {path:?}"))?)
    }

    fn build_menu(
        app: &AppHandle,
        lang: Language,
        version: &str,
        paused: bool,
    ) -> Result<Menu<tauri::Wry>> {
        let preference = MenuItem::with_id(
            app,
            MENU_PREFERENCE,
            tray_i18n::label(lang, Key::Preference),
            true,
            None::<&str>,
        )
        .context("build preference menu item")?;
        let toggle_listen = MenuItem::with_id(
            app,
            MENU_TOGGLE_LISTEN,
            tray_i18n::label(
                lang,
                if paused {
                    Key::StartListening
                } else {
                    Key::StopListening
                },
            ),
            true,
            None::<&str>,
        )
        .context("build toggle_listen menu item")?;
        let open_source = MenuItem::with_id(
            app,
            MENU_OPEN_SOURCE,
            tray_i18n::label(lang, Key::OpenSourceAddress),
            true,
            None::<&str>,
        )
        .context("build open_source menu item")?;
        let check_for_updates = MenuItem::with_id(
            app,
            MENU_CHECK_FOR_UPDATES,
            tray_i18n::label(lang, Key::CheckForUpdates),
            true,
            None::<&str>,
        )
        .context("build check_for_updates menu item")?;
        let version_item = MenuItem::with_id(
            app,
            "tray::version",
            format!("{} {}", tray_i18n::label(lang, Key::Version), version),
            false,
            None::<&str>,
        )
        .context("build version menu item")?;
        let relaunch = MenuItem::with_id(
            app,
            MENU_RELAUNCH,
            tray_i18n::label(lang, Key::Relaunch),
            true,
            None::<&str>,
        )
        .context("build relaunch menu item")?;
        let exit = MenuItem::with_id(
            app,
            MENU_EXIT,
            tray_i18n::label(lang, Key::Exit),
            true,
            None::<&str>,
        )
        .context("build exit menu item")?;
        let sep1 = PredefinedMenuItem::separator(app).context("build separator")?;
        let sep2 = PredefinedMenuItem::separator(app).context("build separator")?;

        MenuBuilder::new(app)
            .items(&[
                &preference,
                &toggle_listen,
                &sep1,
                &open_source,
                &check_for_updates,
                &sep2,
                &version_item,
                &relaunch,
                &exit,
            ])
            .build()
            .context("build tray menu")
            .map_err(Into::into)
    }

    fn handle_menu_event(app: &AppHandle, id: &str) {
        match id {
            MENU_PREFERENCE => {
                if let Err(err) = window::show_window(app, PREFERENCE_WINDOW_LABEL) {
                    log::error!("tray open preference failed: {err:?}");
                }
            }
            MENU_TOGGLE_LISTEN => {
                if let Some(pause) = app.try_state::<WatcherPause>() {
                    let next = !pause.is_paused();
                    pause.set_paused(next);
                    log::info!("clipboard watcher paused = {next}");
                    if let Err(err) = rebuild_menu(app) {
                        log::warn!("rebuild tray menu after toggle failed: {err}");
                    }
                }
            }
            MENU_OPEN_SOURCE => {
                if let Err(err) = app.opener().open_url(GITHUB_URL, None::<&str>) {
                    log::error!("tray open url failed: {err:?}");
                }
            }
            MENU_CHECK_FOR_UPDATES => {
                if let Err(err) = window::show_window(app, window::UPDATE_WINDOW_LABEL) {
                    log::error!("tray open update window failed: {err:?}");
                }
            }
            MENU_RELAUNCH => app.restart(),
            MENU_EXIT => app.exit(0),
            _ => {}
        }
    }
}

pub use imp::*;
