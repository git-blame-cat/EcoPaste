//! Android NDK 上下文初始化、剪贴板捕获与系统分享接收 JNI 入口。

use super::{app_handle, init_ndk_context};

#[no_mangle]
pub unsafe extern "C" fn Java_com_ayangweb_eco_1paste_EcoPasteBridge_initNdkContext(
    raw_env: *mut jni::sys::JNIEnv,
    class: jni::sys::jclass,
    context: jni::sys::jobject,
) {
    init_ndk_context(raw_env, class, context);
}

#[no_mangle]
pub unsafe extern "C" fn Java_com_ayangweb_eco_1paste_MainActivity_initNdkContext(
    raw_env: *mut jni::sys::JNIEnv,
    _class: jni::sys::jclass,
    context: jni::sys::jobject,
) {
    if let Ok(mut env) = jni::JNIEnv::from_raw(raw_env) {
        if let Ok(bridge_cls) = env.find_class("com/ayangweb/eco_paste/EcoPasteBridge") {
            Java_com_ayangweb_eco_1paste_EcoPasteBridge_initNdkContext(
                raw_env,
                bridge_cls.as_raw(),
                context,
            );
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn Java_com_ayangweb_eco_1paste_EcoPasteBridge_captureClipboardText(
    raw_env: *mut jni::sys::JNIEnv,
    _class: jni::sys::jclass,
    text: jni::sys::jstring,
    package_name: jni::sys::jstring,
    app_name: jni::sys::jstring,
    icon_png: jni::sys::jbyteArray,
) -> jni::sys::jboolean {
    let Ok(mut env) = jni::JNIEnv::from_raw(raw_env) else {
        return 0;
    };
    let text = jni::objects::JString::from_raw(text);
    let Ok(text) = env.get_string(&text).map(String::from) else {
        return 0;
    };
    let package_name = jni::objects::JString::from_raw(package_name);
    let app_name = jni::objects::JString::from_raw(app_name);
    let package_name = env
        .get_string(&package_name)
        .map(String::from)
        .unwrap_or_default();
    let app_name = env
        .get_string(&app_name)
        .map(String::from)
        .unwrap_or_default();
    let icon_png = if icon_png.is_null() {
        None
    } else {
        let icon_png = jni::objects::JByteArray::from_raw(icon_png);
        env.convert_byte_array(&icon_png)
            .ok()
            .filter(|bytes| !bytes.is_empty())
    };
    let source = (!package_name.trim().is_empty()).then(|| crate::clipboard::FrontmostApp {
        id: package_name.clone(),
        name: if app_name.trim().is_empty() {
            package_name
        } else {
            app_name
        },
        icon_png,
        platform: crate::db::models::Platform::Android,
    });
    if let Some(app) = app_handle() {
        crate::clipboard::capture_android_text(app, text, source);
        return 1;
    }
    0
}

/// Completes the two-sided readiness handshake if Rust setup preceded native bridge initialization.
#[no_mangle]
pub extern "C" fn Java_com_ayangweb_eco_1paste_EcoPasteBridge_isShareRuntimeReady(
    _env: *mut jni::sys::JNIEnv,
    _class: jni::sys::jclass,
) -> jni::sys::jboolean {
    app_handle().is_some().into()
}

/// Runs from the native share worker after runtime readiness; all persistence stays in Rust.
#[no_mangle]
pub unsafe extern "C" fn Java_com_ayangweb_eco_1paste_EcoPasteBridge_receiveShare(
    raw_env: *mut jni::sys::JNIEnv,
    _class: jni::sys::jclass,
    payload: jni::sys::jstring,
) -> jni::sys::jstring {
    let Ok(mut env) = jni::JNIEnv::from_raw(raw_env) else {
        return std::ptr::null_mut();
    };
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let app = app_handle().ok_or_else(|| anyhow::anyhow!("Android runtime is not ready"))?;
        let payload = jni::objects::JString::from_raw(payload);
        let payload: String = env.get_string(&payload)?.into();
        let delivery = serde_json::from_str(&payload)?;
        let outcome = tauri::async_runtime::block_on(crate::clipboard::android_share::receive(
            app, delivery,
        ))?;
        Ok::<_, anyhow::Error>(crate::i18n::commands::share_result(
            crate::i18n::current_language(app),
            outcome.saved,
            outcome.skipped,
            outcome.failed,
        ))
    }))
    .unwrap_or_else(|_| Err(anyhow::anyhow!("Android share worker panicked")));
    let message = match result {
        Ok(message) => message,
        Err(error) => {
            log::error!("receive Android share failed: {error:#}");
            let language = app_handle()
                .map(crate::i18n::current_language)
                .unwrap_or_default();
            crate::i18n::commands::label(language, crate::i18n::commands::Key::AndroidShareFailed)
                .to_owned()
        }
    };
    env.new_string(message)
        .map(|value| value.into_raw())
        .unwrap_or(std::ptr::null_mut())
}
