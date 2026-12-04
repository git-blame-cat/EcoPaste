//! Android 同步网络回调、局域网发现锁与系统设备名称/型号桥接。

use std::sync::{Arc, LazyLock, Mutex};

use anyhow::anyhow;
use jni::objects::{JString, JValue};
use tauri::Manager;

use crate::core::Result;

use super::{app_handle, with_jni_env};

#[derive(Default)]
struct PendingAutomaticDeviceName {
    value: Mutex<Option<String>>,
}

impl PendingAutomaticDeviceName {
    fn replace(&self, name: String) {
        *self.value.lock().expect("pending device name poisoned") = Some(name);
    }

    fn take(&self) -> Option<String> {
        self.value
            .lock()
            .expect("pending device name poisoned")
            .take()
    }

    fn restore_if_empty(&self, name: String) {
        let mut pending = self.value.lock().expect("pending device name poisoned");
        if pending.is_none() {
            *pending = Some(name);
        }
    }
}

static PENDING_AUTOMATIC_DEVICE_NAME: LazyLock<PendingAutomaticDeviceName> =
    LazyLock::new(PendingAutomaticDeviceName::default);

/// 暂存 Android 系统名称，并在 Rust 同步运行时就绪后可靠交付。
fn enqueue_automatic_device_name(name: String) {
    PENDING_AUTOMATIC_DEVICE_NAME.replace(name);
    refresh_pending_automatic_device_name();
}

/// 消费已取得的系统名称；运行时未就绪或持久化失败时保留待下次重试。
pub(super) fn refresh_pending_automatic_device_name() {
    let Some(app) = app_handle() else {
        return;
    };
    let Some(manager) = app.try_state::<Arc<crate::sync::SyncManager>>() else {
        return;
    };
    let Some(name) = PENDING_AUTOMATIC_DEVICE_NAME.take() else {
        return;
    };

    if let Err(error) = manager.refresh_system_device_name(name.clone()) {
        PENDING_AUTOMATIC_DEVICE_NAME.restore_if_empty(name);
        log::warn!("refresh Android automatic device name failed: {error}");
    }
}

#[no_mangle]
pub unsafe extern "C" fn Java_com_ayangweb_eco_1paste_EcoPasteBridge_notifySyncDefaultNetworkChanged(
    _raw_env: *mut jni::sys::JNIEnv,
    _class: jni::sys::jclass,
) -> jni::sys::jboolean {
    let Some(app) = app_handle() else {
        return 0;
    };
    if let Some(manager) = app.try_state::<Arc<crate::sync::SyncManager>>() {
        manager.notify_default_network_changed();
        return 1;
    }
    0
}

#[no_mangle]
pub unsafe extern "C" fn Java_com_ayangweb_eco_1paste_EcoPasteBridge_notifySyncDefaultNetworkLost(
    _raw_env: *mut jni::sys::JNIEnv,
    _class: jni::sys::jclass,
) -> jni::sys::jboolean {
    let Some(app) = app_handle() else {
        return 0;
    };
    if let Some(manager) = app.try_state::<Arc<crate::sync::SyncManager>>() {
        manager.notify_default_network_lost();
        return 1;
    }
    0
}

#[no_mangle]
pub unsafe extern "C" fn Java_com_ayangweb_eco_1paste_EcoPasteBridge_notifySyncLanNetworkChanged(
    raw_env: *mut jni::sys::JNIEnv,
    _class: jni::sys::jclass,
    interface_addresses: jni::sys::jstring,
) -> jni::sys::jboolean {
    let Ok(mut env) = jni::JNIEnv::from_raw(raw_env) else {
        return 0;
    };
    let interface_addresses = JString::from_raw(interface_addresses);
    let Ok(interface_addresses) = env.get_string(&interface_addresses).map(String::from) else {
        return 0;
    };
    let Some(app) = app_handle() else {
        return 0;
    };
    if let Some(manager) = app.try_state::<Arc<crate::sync::SyncManager>>() {
        manager.notify_lan_network_changed(&interface_addresses);
        return 1;
    }
    0
}

#[no_mangle]
pub unsafe extern "C" fn Java_com_ayangweb_eco_1paste_EcoPasteBridge_notifySyncLanNetworkLost(
    _raw_env: *mut jni::sys::JNIEnv,
    _class: jni::sys::jclass,
) -> jni::sys::jboolean {
    let Some(app) = app_handle() else {
        return 0;
    };
    if let Some(manager) = app.try_state::<Arc<crate::sync::SyncManager>>() {
        manager.notify_lan_network_lost();
        return 1;
    }
    0
}

#[no_mangle]
pub unsafe extern "C" fn Java_com_ayangweb_eco_1paste_EcoPasteBridge_notifySyncStatusRefresh(
    _raw_env: *mut jni::sys::JNIEnv,
    _class: jni::sys::jclass,
) {
    let Some(app) = app_handle() else {
        return;
    };
    if let Some(manager) = app.try_state::<Arc<crate::sync::SyncManager>>() {
        manager.notify_status_refresh();
    }
}

#[no_mangle]
pub unsafe extern "C" fn Java_com_ayangweb_eco_1paste_EcoPasteBridge_refreshAutomaticDeviceName(
    raw_env: *mut jni::sys::JNIEnv,
    _class: jni::sys::jclass,
    name: jni::sys::jstring,
) {
    let Ok(mut env) = jni::JNIEnv::from_raw(raw_env) else {
        return;
    };
    let name = JString::from_raw(name);
    let Ok(name) = env.get_string(&name).map(String::from) else {
        return;
    };
    enqueue_automatic_device_name(name);
}

fn read_device_string(method: &str, signature: &str, with_context: bool) -> Result<String> {
    with_jni_env(|env, context, bridge_class| {
        let arguments = if with_context {
            vec![JValue::Object(context)]
        } else {
            Vec::new()
        };
        let result = env
            .call_static_method(bridge_class, method, signature, &arguments)
            .map_err(|e| anyhow!("call {method} failed: {e}"))?;
        let jstr: JString = result
            .l()
            .map_err(|e| anyhow!("extract {method} result failed: {e}"))?
            .into();
        env.get_string(&jstr)
            .map(String::from)
            .map_err(|e| anyhow!("read {method} result failed: {e}").into())
    })
}

fn call_set_lan_discovery_enabled(enabled: bool) -> Result<()> {
    with_jni_env(|env, context, bridge_class| {
        env.call_static_method(
            bridge_class,
            "setLanDiscoveryEnabled",
            "(Landroid/content/Context;Z)V",
            &[JValue::Object(context), JValue::Bool(enabled as u8)],
        )
        .map_err(|e| anyhow!("call setLanDiscoveryEnabled failed: {e}"))?;
        Ok(())
    })
}

pub fn set_lan_discovery_enabled(enabled: bool) {
    if let Err(error) = call_set_lan_discovery_enabled(enabled) {
        log::debug!("update Android LAN discovery lock failed: {error}");
    }
}

pub fn android_device_name() -> Option<String> {
    read_device_string(
        "getDeviceName",
        "(Landroid/content/Context;)Ljava/lang/String;",
        true,
    )
    .inspect_err(|error| log::warn!("read Android device name failed: {error}"))
    .ok()
    .filter(|name| !name.trim().is_empty())
}

pub fn android_device_model() -> Option<String> {
    read_device_string("getDeviceModel", "()Ljava/lang/String;", false)
        .inspect_err(|error| log::warn!("read Android device model failed: {error}"))
        .ok()
        .filter(|name| !name.trim().is_empty())
}

pub fn android_device_fallback_name() -> Option<String> {
    read_device_string("getDeviceFallbackName", "()Ljava/lang/String;", false)
        .inspect_err(|error| log::warn!("read Android fallback device name failed: {error}"))
        .ok()
        .filter(|name| !name.trim().is_empty())
}
