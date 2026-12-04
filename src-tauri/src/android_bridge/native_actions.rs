//! Android 原生操作调用：权限状态/请求、最小化、Root 授权、运行模式、设置同步、自动粘贴、悬浮面板通知与剪贴板写回。

use anyhow::anyhow;
use jni::objects::{JString, JValue};

use crate::commands::android::{AndroidModeResult, AndroidPermissionsStatus, AndroidRootResult};
use crate::core::Result;

use super::with_jni_env;

pub fn get_permissions_status() -> Result<AndroidPermissionsStatus> {
    with_jni_env(|env, context, bridge_class| {
        let result = env
            .call_static_method(
                bridge_class,
                "getPermissionsJson",
                "(Landroid/content/Context;)Ljava/lang/String;",
                &[JValue::Object(context)],
            )
            .map_err(|e| anyhow!("call getPermissionsJson failed: {e}"))?;

        let jstr: JString = result
            .l()
            .map_err(|e| anyhow!("extract JString failed: {e}"))?
            .into();

        let rust_str: String = env
            .get_string(&jstr)
            .map_err(|e| anyhow!("get_string failed: {e}"))?
            .into();

        serde_json::from_str(&rust_str)
            .map_err(|e| anyhow!("parse permissions JSON failed: {e}").into())
    })
}

pub fn request_permission(kind: &str) -> Result<()> {
    with_jni_env(|env, context, bridge_class| {
        let kind_jstr = env
            .new_string(kind)
            .map_err(|e| anyhow!("new_string failed: {e}"))?;

        env.call_static_method(
            bridge_class,
            "requestPermissionByName",
            "(Landroid/content/Context;Ljava/lang/String;)V",
            &[JValue::Object(context), JValue::Object(&kind_jstr)],
        )
        .map_err(|e| anyhow!("call requestPermissionByName failed: {e}"))?;

        Ok(())
    })
}

pub fn minimize_app() -> Result<()> {
    with_jni_env(|env, context, bridge_class| {
        env.call_static_method(
            bridge_class,
            "minimizeCurrentApp",
            "(Landroid/content/Context;)V",
            &[JValue::Object(context)],
        )
        .map_err(|e| anyhow!("call minimizeCurrentApp failed: {e}"))?;

        Ok(())
    })
}

pub fn authorize_root() -> Result<AndroidRootResult> {
    with_jni_env(|env, _context, bridge_class| {
        let result = env
            .call_static_method(bridge_class, "authorizeRoot", "()Ljava/lang/String;", &[])
            .map_err(|e| anyhow!("call authorizeRoot failed: {e}"))?;

        let jstr: JString = result
            .l()
            .map_err(|e| anyhow!("extract Root authorization result failed: {e}"))?
            .into();
        let json: String = env
            .get_string(&jstr)
            .map_err(|e| anyhow!("read Root authorization result failed: {e}"))?
            .into();

        serde_json::from_str(&json)
            .map_err(|e| anyhow!("parse Root authorization result failed: {e}").into())
    })
}

pub fn set_mode(mode: &str) -> Result<AndroidModeResult> {
    with_jni_env(|env, context, bridge_class| {
        let mode_jstr = env
            .new_string(mode)
            .map_err(|e| anyhow!("new_string failed: {e}"))?;

        let result = env
            .call_static_method(
                bridge_class,
                "setMode",
                "(Landroid/content/Context;Ljava/lang/String;)Ljava/lang/String;",
                &[JValue::Object(context), JValue::Object(&mode_jstr)],
            )
            .map_err(|e| anyhow!("call setMode failed: {e}"))?;

        let jstr: JString = result
            .l()
            .map_err(|e| anyhow!("extract Android mode result failed: {e}"))?
            .into();
        let json: String = env
            .get_string(&jstr)
            .map_err(|e| anyhow!("read Android mode result failed: {e}"))?
            .into();

        serde_json::from_str(&json)
            .map_err(|e| anyhow!("parse Android mode result failed: {e}").into())
    })
}

pub fn apply_android_settings(settings: &crate::settings::AndroidSettings) -> Result<()> {
    let gesture = &settings.gesture;
    with_jni_env(|env, context, bridge_class| {
        env.call_static_method(
            bridge_class,
            "applyAndroidConfig",
            "(Landroid/content/Context;ZZZIIIII)V",
            &[
                JValue::Object(context),
                JValue::Bool(settings.background_keep_alive as u8),
                JValue::Bool(gesture.enabled as u8),
                JValue::Bool(gesture.hide_overlay as u8),
                JValue::Int(gesture.popup_height_percent as i32),
                JValue::Int(gesture.left_width_dp as i32),
                JValue::Int(gesture.left_height_dp as i32),
                JValue::Int(gesture.right_width_dp as i32),
                JValue::Int(gesture.right_height_dp as i32),
            ],
        )
        .map_err(|e| anyhow!("call applyAndroidConfig failed: {e}"))?;

        Ok(())
    })
}

/// 原生模拟自动粘贴
pub fn perform_android_auto_paste() -> Result<bool> {
    with_jni_env(|env, _context, bridge_class| {
        let result = env
            .call_static_method(bridge_class, "triggerAutoPaste", "()Z", &[])
            .map_err(|e| anyhow!("call triggerAutoPaste failed: {e}"))?;

        let val = result
            .z()
            .map_err(|e| anyhow!("extract bool failed: {e}"))?;

        Ok(val)
    })
}

pub fn write_android_clipboard_text(text: &str) -> Result<()> {
    with_jni_env(|env, context, bridge_class| {
        let text = env
            .new_string(text)
            .map_err(|error| anyhow!("create Android clipboard text failed: {error}"))?;
        env.call_static_method(
            bridge_class,
            "writeClipboardText",
            "(Landroid/content/Context;Ljava/lang/String;)V",
            &[JValue::Object(context), JValue::Object(&text)],
        )
        .map_err(|error| anyhow!("write Android clipboard text failed: {error}"))?;
        Ok(())
    })
}

pub fn notify_startup_ready() -> Result<()> {
    with_jni_env(|env, _context, bridge_class| {
        env.call_static_method(bridge_class, "onWindowReady", "()V", &[])
            .map_err(|error| anyhow!("notify Android window ready failed: {error}"))?;
        Ok(())
    })
}

fn call_overlay_sync_status_changed() -> Result<()> {
    with_jni_env(|env, _context, bridge_class| {
        env.call_static_method(bridge_class, "onSyncStatusChanged", "()V", &[])
            .map_err(|e| anyhow!("call onSyncStatusChanged failed: {e}"))?;
        Ok(())
    })
}

pub fn notify_overlay_sync_status_changed() {
    if let Err(error) = call_overlay_sync_status_changed() {
        log::debug!("notify Android overlay sync status failed: {error}");
    }
}

fn call_overlay_clipboard_changed() -> Result<()> {
    with_jni_env(|env, _context, bridge_class| {
        env.call_static_method(bridge_class, "onClipboardDataChanged", "()V", &[])
            .map_err(|e| anyhow!("call onClipboardDataChanged failed: {e}"))?;
        Ok(())
    })
}

pub fn notify_overlay_clipboard_changed() {
    if let Err(error) = call_overlay_clipboard_changed() {
        log::debug!("notify Android overlay clipboard change failed: {error}");
    }
}
