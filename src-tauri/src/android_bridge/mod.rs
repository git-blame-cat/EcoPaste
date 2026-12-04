//! Android JNI 桥接与原生能力实现（模块级 `#[cfg(target_os = "android")]` 隔离）。

pub mod jni_clipboard;
pub mod jni_network;
pub mod jni_overlay;
pub mod jni_transfer;
pub mod native_actions;

use std::sync::OnceLock;

use anyhow::anyhow;
use jni::objects::{GlobalRef, JClass, JObject};
use jni::{JNIEnv, JavaVM};

use crate::core::Result;

pub use jni_network::{
    android_device_fallback_name, android_device_model, android_device_name,
    set_lan_discovery_enabled,
};
pub use jni_transfer::{
    cancel_android_remote_download_sink, discard_android_remote_download_document,
    finish_android_remote_download_sink, is_android_remote_download_document_available,
    log_android_file_action, open_android_clipboard_file_path, open_android_clipboard_uri,
    open_android_package_installer, open_android_remote_download_sink,
    open_android_remote_download_source, pick_android_remote_download_target,
    save_android_clipboard_file_path, AndroidRemoteDownloadTarget,
};
pub use native_actions::{
    apply_android_settings, authorize_root, get_permissions_status, minimize_app,
    notify_overlay_clipboard_changed, notify_overlay_sync_status_changed, notify_startup_ready,
    perform_android_auto_paste, request_permission, set_mode, write_android_clipboard_text,
};

static GLOBAL_VM: OnceLock<JavaVM> = OnceLock::new();
static GLOBAL_CONTEXT: OnceLock<GlobalRef> = OnceLock::new();
static BRIDGE_CLASS: OnceLock<GlobalRef> = OnceLock::new();
static IROH_ANDROID_CONTEXT: OnceLock<()> = OnceLock::new();
static APP_HANDLE: OnceLock<tauri::AppHandle> = OnceLock::new();

pub(super) fn app_handle() -> Option<&'static tauri::AppHandle> {
    APP_HANDLE.get()
}

pub(super) fn require_app_handle() -> Result<tauri::AppHandle> {
    APP_HANDLE
        .get()
        .cloned()
        .ok_or_else(|| anyhow!("Android app runtime is not ready").into())
}

/// 绑定 Tauri `AppHandle`，回放此前暂存的系统设备名并通知 Kotlin 侧同步运行时已就绪。
pub fn set_app_handle(app_handle: tauri::AppHandle) {
    let _ = APP_HANDLE.set(app_handle);
    jni_network::refresh_pending_automatic_device_name();
    if let Err(error) = notify_sync_runtime_ready() {
        log::debug!("defer Android sync network notification replay: {error}");
    }
}

/// 初始化全局 JNI `JavaVM`、`Context`、`EcoPasteBridge` 类引用及 Iroh Android DNS 上下文。
pub(super) unsafe fn init_ndk_context(
    raw_env: *mut jni::sys::JNIEnv,
    class: jni::sys::jclass,
    context: jni::sys::jobject,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if let Ok(env) = JNIEnv::from_raw(raw_env) {
            if GLOBAL_VM.get().is_none() {
                if let Ok(vm) = env.get_java_vm() {
                    let _ = GLOBAL_VM.set(vm);
                }
            }
            if GLOBAL_CONTEXT.get().is_none() && !context.is_null() {
                let obj = JObject::from_raw(context);
                if let Ok(global_ref) = env.new_global_ref(obj) {
                    let _ = GLOBAL_CONTEXT.set(global_ref);
                }
            }
            if BRIDGE_CLASS.get().is_none() && !class.is_null() {
                let cls_obj = JObject::from_raw(class);
                if let Ok(global_cls) = env.new_global_ref(cls_obj) {
                    let _ = BRIDGE_CLASS.set(global_cls);
                }
            }
            if let (Some(vm), Some(context)) = (GLOBAL_VM.get(), GLOBAL_CONTEXT.get()) {
                IROH_ANDROID_CONTEXT.get_or_init(|| unsafe {
                    iroh::dns::install_android_jni_context(
                        vm.get_java_vm_pointer().cast(),
                        context.as_obj().as_raw().cast(),
                    );
                });
            }
        }
    }));
}

/// 将当前线程附加到 JVM 并向回调提供 `JNIEnv`、全局 `Context` 与 `EcoPasteBridge` 类引用。
pub(super) fn with_jni_env<F, T>(f: F) -> Result<T>
where
    F: FnOnce(&mut JNIEnv, &JObject, &JClass) -> Result<T>,
{
    let vm = GLOBAL_VM
        .get()
        .ok_or_else(|| anyhow!("JavaVM not initialized"))?;
    let context_ref = GLOBAL_CONTEXT
        .get()
        .ok_or_else(|| anyhow!("Context not initialized"))?;
    let bridge_class_ref = BRIDGE_CLASS
        .get()
        .ok_or_else(|| anyhow!("Bridge class not initialized"))?;
    let mut env = vm
        .attach_current_thread()
        .map_err(|e| anyhow!("failed to attach JNI thread: {e}"))?;
    let cls: &JClass = bridge_class_ref.as_obj().into();
    let res = f(&mut env, context_ref.as_obj(), cls);
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
    }
    res
}

/// Completes the two-sided startup handshake so Kotlin can replay network callbacks
/// that arrived before the Rust synchronization manager became available.
pub(super) fn notify_sync_runtime_ready() -> Result<()> {
    with_jni_env(|env, _context, bridge_class| {
        env.call_static_method(bridge_class, "onSyncRuntimeReady", "()V", &[])
            .map_err(|e| anyhow!("call onSyncRuntimeReady failed: {e}"))?;
        Ok(())
    })
}
