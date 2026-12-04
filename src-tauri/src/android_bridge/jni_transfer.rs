//! Android 文件打开/保存、远程下载 SAF 管道、APK 安装器与文件动作日志桥接。

use std::os::fd::FromRawFd;
use std::path::Path;

use anyhow::anyhow;
use jni::objects::{JObject, JString, JValue, JValueGen};
use serde::Deserialize;

use crate::commands::android::AndroidFileActionResult;
use crate::core::Result;

use super::{app_handle, with_jni_env};

#[derive(Debug, Clone, Deserialize)]
pub struct AndroidRemoteDownloadTarget {
    pub status: String,
    pub uri: String,
    pub message: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AndroidRemoteDownloadSink {
    pub status: String,
    pub fd: i32,
    pub token: String,
    pub message: String,
}

#[derive(Debug, Clone, Deserialize)]
struct AndroidRemoteDownloadFinishResult {
    status: String,
    message: String,
    uri: String,
}

fn read_file_action_result(
    env: &mut jni::JNIEnv<'_>,
    result: JValueGen<JObject<'_>>,
    method: &str,
) -> Result<AndroidFileActionResult> {
    let result: JString = result
        .l()
        .map_err(|e| anyhow!("extract {method} result failed: {e}"))?
        .into();
    let json: String = env
        .get_string(&result)
        .map_err(|e| anyhow!("read {method} result failed: {e}"))?
        .into();

    serde_json::from_str(&json).map_err(|e| anyhow!("parse {method} result failed: {e}").into())
}

fn file_action(method: &str, path: &Path) -> Result<AndroidFileActionResult> {
    with_jni_env(|env, context, bridge_class| {
        let path = path
            .to_str()
            .ok_or_else(|| anyhow!("Android clipboard file path is not valid UTF-8"))?;
        let path_jstr = env
            .new_string(path)
            .map_err(|e| anyhow!("new_string failed: {e}"))?;
        let result = env
            .call_static_method(
                bridge_class,
                method,
                "(Landroid/content/Context;Ljava/lang/String;)Ljava/lang/String;",
                &[JValue::Object(context), JValue::Object(&path_jstr)],
            )
            .map_err(|e| anyhow!("call {method} failed: {e}"))?;
        read_file_action_result(env, result, method)
    })
}

/// Opens one Rust-validated file through Android's system app chooser or APK installer.
pub fn open_android_clipboard_file_path(path: &Path) -> Result<AndroidFileActionResult> {
    file_action("openClipboardFile", path)
}

/// Opens one externally downloaded SAF document URI through Android's system handler or APK installer.
pub fn open_android_clipboard_uri(
    uri: &str,
    fallback_name: &str,
) -> Result<AndroidFileActionResult> {
    with_jni_env(|env, context, bridge_class| {
        let uri_jstr = env
            .new_string(uri)
            .map_err(|e| anyhow!("encode clipboard URI failed: {e}"))?;
        let fallback_jstr = env
            .new_string(fallback_name)
            .map_err(|e| anyhow!("encode clipboard filename failed: {e}"))?;
        let result = env
            .call_static_method(
                bridge_class,
                "openClipboardUri",
                "(Landroid/content/Context;Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;",
                &[
                    JValue::Object(context),
                    JValue::Object(&uri_jstr),
                    JValue::Object(&fallback_jstr),
                ],
            )
            .map_err(|e| anyhow!("call openClipboardUri failed: {e}"))?;
        read_file_action_result(env, result, "openClipboardUri")
    })
}

/// Exports one Rust-validated file through Android's system document picker.
pub fn save_android_clipboard_file_path(path: &Path) -> Result<AndroidFileActionResult> {
    file_action("saveClipboardFile", path)
}

fn pick_remote_download_target_raw() -> Result<AndroidRemoteDownloadTarget> {
    with_jni_env(|env, context, bridge_class| {
        let result = env
            .call_static_method(
                bridge_class,
                "pickRemoteDownloadTarget",
                "(Landroid/content/Context;)Ljava/lang/String;",
                &[JValue::Object(context)],
            )
            .map_err(|error| anyhow!("call pickRemoteDownloadTarget failed: {error}"))?;
        let result: JString = result
            .l()
            .map_err(|error| anyhow!("extract remote download target failed: {error}"))?
            .into();
        let json = env
            .get_string(&result)
            .map(String::from)
            .map_err(|error| anyhow!("read remote download target failed: {error}"))?;
        serde_json::from_str(&json)
            .map_err(|error| anyhow!("parse remote download target failed: {error}").into())
    })
}

/// Opens Android's destination directory picker without creating an app-managed file copy.
pub fn pick_android_remote_download_target() -> Result<Option<AndroidRemoteDownloadTarget>> {
    let result = pick_remote_download_target_raw()?;
    match result.status.as_str() {
        "success" if !result.uri.is_empty() => Ok(Some(result)),
        "cancelled" => Ok(None),
        _ => {
            log::warn!(
                "Android remote download picker failed: status={} error={}",
                result.status,
                result.message
            );
            Err(anyhow!(crate::i18n::commands::label(
                app_handle()
                    .map(crate::i18n::current_language)
                    .unwrap_or_default(),
                crate::i18n::commands::Key::AndroidFileSaveFailed,
            ))
            .into())
        }
    }
}

fn open_remote_download_sink_raw(
    target_uri: &str,
    file_name: &str,
    mime_type: &str,
    directory_archive: bool,
) -> Result<AndroidRemoteDownloadSink> {
    with_jni_env(|env, context, bridge_class| {
        let target_uri = env
            .new_string(target_uri)
            .map_err(|error| anyhow!("encode remote destination failed: {error}"))?;
        let file_name = env
            .new_string(file_name)
            .map_err(|error| anyhow!("encode remote file name failed: {error}"))?;
        let mime_type = env
            .new_string(mime_type)
            .map_err(|error| anyhow!("encode remote file MIME type failed: {error}"))?;
        let result = env
            .call_static_method(
                bridge_class,
                "openRemoteDownloadSink",
                "(Landroid/content/Context;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Z)Ljava/lang/String;",
                &[
                    JValue::Object(context),
                    JValue::Object(&target_uri),
                    JValue::Object(&file_name),
                    JValue::Object(&mime_type),
                    JValue::Bool(directory_archive as u8),
                ],
            )
            .map_err(|error| anyhow!("call openRemoteDownloadSink failed: {error}"))?;
        let result: JString = result
            .l()
            .map_err(|error| anyhow!("extract remote download sink failed: {error}"))?
            .into();
        let json = env
            .get_string(&result)
            .map(String::from)
            .map_err(|error| anyhow!("read remote download sink failed: {error}"))?;
        serde_json::from_str(&json)
            .map_err(|error| anyhow!("parse remote download sink failed: {error}").into())
    })
}

/// Returns a raw descriptor owned by Rust until the streamed download is finalized.
pub fn open_android_remote_download_sink(
    target: &AndroidRemoteDownloadTarget,
    file_name: &str,
    mime_type: &str,
    directory_archive: bool,
) -> Result<AndroidRemoteDownloadSink> {
    let result =
        open_remote_download_sink_raw(&target.uri, file_name, mime_type, directory_archive)?;
    if result.status == "success" && result.fd >= 0 && !result.token.is_empty() {
        return Ok(result);
    }
    log::warn!(
        "Android remote download sink failed: status={} error={}",
        result.status,
        result.message
    );
    Err(anyhow!(crate::i18n::commands::label(
        app_handle()
            .map(crate::i18n::current_language)
            .unwrap_or_default(),
        crate::i18n::commands::Key::AndroidFileSaveFailed,
    ))
    .into())
}

fn finish_remote_download_sink_raw(token: &str, success: bool) -> Result<String> {
    with_jni_env(|env, context, bridge_class| {
        let token = env
            .new_string(token)
            .map_err(|error| anyhow!("encode remote download token failed: {error}"))?;
        let result = env
            .call_static_method(
                bridge_class,
                "finishRemoteDownloadSink",
                "(Landroid/content/Context;Ljava/lang/String;Z)Ljava/lang/String;",
                &[
                    JValue::Object(context),
                    JValue::Object(&token),
                    JValue::Bool(success as u8),
                ],
            )
            .map_err(|error| anyhow!("call finishRemoteDownloadSink failed: {error}"))?;
        let result: JString = result
            .l()
            .map_err(|error| anyhow!("extract remote download finish failed: {error}"))?
            .into();
        let json = env
            .get_string(&result)
            .map(String::from)
            .map_err(|error| anyhow!("read remote download finish failed: {error}"))?;
        let result: AndroidRemoteDownloadFinishResult = serde_json::from_str(&json)
            .map_err(|error| anyhow!("parse remote download finish failed: {error}"))?;
        if result.status == "success" || result.status == "cancelled" {
            return Ok(result.uri);
        }
        Err(anyhow!(result.message).into())
    })
}

/// Commits or removes the Android Storage Access Framework destination.
pub fn finish_android_remote_download_sink(token: &str, success: bool) -> Result<String> {
    match finish_remote_download_sink_raw(token, success) {
        Ok(uri) => Ok(uri),
        Err(error) => {
            log::warn!("Android remote download finalization failed: {error:#}");
            Err(anyhow!(crate::i18n::commands::label(
                app_handle()
                    .map(crate::i18n::current_language)
                    .unwrap_or_default(),
                crate::i18n::commands::Key::AndroidFileSaveFailed,
            ))
            .into())
        }
    }
}

/// Signals an in-progress Android directory extraction to stop and roll back.
pub fn cancel_android_remote_download_sink(token: &str) -> Result<()> {
    with_jni_env(|env, _context, bridge_class| {
        let token = env
            .new_string(token)
            .map_err(|error| anyhow!("encode remote download token failed: {error}"))?;
        env.call_static_method(
            bridge_class,
            "cancelRemoteDownloadSink",
            "(Ljava/lang/String;)Z",
            &[JValue::Object(&token)],
        )
        .map_err(|error| anyhow!("call cancelRemoteDownloadSink failed: {error}"))?;
        Ok(())
    })
}

/// Removes one document committed as part of a failed multi-file download.
pub fn discard_android_remote_download_document(uri: &str) -> Result<()> {
    with_jni_env(|env, context, bridge_class| {
        let uri = env
            .new_string(uri)
            .map_err(|error| anyhow!("encode remote document URI failed: {error}"))?;
        let result = env
            .call_static_method(
                bridge_class,
                "discardRemoteDownloadDocument",
                "(Landroid/content/Context;Ljava/lang/String;)Ljava/lang/String;",
                &[JValue::Object(context), JValue::Object(&uri)],
            )
            .map_err(|error| anyhow!("call discardRemoteDownloadDocument failed: {error}"))?;
        let result: JString = result
            .l()
            .map_err(|error| anyhow!("extract remote document cleanup failed: {error}"))?
            .into();
        let json = env
            .get_string(&result)
            .map(String::from)
            .map_err(|error| anyhow!("read remote document cleanup failed: {error}"))?;
        let result: AndroidFileActionResult = serde_json::from_str(&json)
            .map_err(|error| anyhow!("parse remote document cleanup failed: {error}"))?;
        if result.status == "success" {
            return Ok(());
        }
        Err(anyhow!(result.message).into())
    })
}

/// Checks whether a previously committed SAF destination still resolves to the expected content.
pub fn is_android_remote_download_document_available(
    uri: &str,
    expected_size: u64,
    directory: bool,
) -> Result<bool> {
    with_jni_env(|env, context, bridge_class| {
        let uri = env
            .new_string(uri)
            .map_err(|error| anyhow!("encode remote document URI failed: {error}"))?;
        let expected_size = i64::try_from(expected_size)
            .map_err(|_| anyhow!("remote document size exceeds Android range"))?;
        env.call_static_method(
            bridge_class,
            "isRemoteDownloadDocumentAvailable",
            "(Landroid/content/Context;Ljava/lang/String;JZ)Z",
            &[
                JValue::Object(context),
                JValue::Object(&uri),
                JValue::Long(expected_size),
                JValue::Bool(directory as u8),
            ],
        )
        .and_then(|value| value.z())
        .map_err(|error| anyhow!("check remote document failed: {error}").into())
    })
}

fn open_remote_download_source_fd(uri: &str) -> Result<i32> {
    with_jni_env(|env, context, bridge_class| {
        let uri = env
            .new_string(uri)
            .map_err(|error| anyhow!("encode remote document URI failed: {error}"))?;
        let fd = env
            .call_static_method(
                bridge_class,
                "openRemoteDownloadSource",
                "(Landroid/content/Context;Ljava/lang/String;)I",
                &[JValue::Object(context), JValue::Object(&uri)],
            )
            .and_then(|value| value.i())
            .map_err(|error| anyhow!("open remote document source failed: {error}"))?;
        if fd < 0 {
            return Err(anyhow!("remote document source is unavailable").into());
        }
        Ok(fd)
    })
}

/// Opens a persisted SAF document descriptor and transfers ownership to Rust.
pub fn open_android_remote_download_source(uri: &str) -> Result<std::fs::File> {
    let fd = open_remote_download_source_fd(uri)?;
    Ok(unsafe { std::fs::File::from_raw_fd(fd) })
}

/// Opens Android's package installer for an APK downloaded into app-private storage.
pub fn open_android_package_installer(path: &Path) -> Result<()> {
    let result = file_action("openPackageInstaller", path)?;
    if result.status == "success" {
        return Ok(());
    }

    Err(anyhow!(
        "Android package installer is unavailable: {}",
        result.message
    )
    .into())
}

/// Writes one diagnostic stage to a stable Android logcat tag.
pub fn log_android_file_action(stage: &str, message: impl AsRef<str>) {
    use std::ffi::{c_char, c_int, CString};

    #[link(name = "log")]
    extern "C" {
        fn __android_log_write(priority: c_int, tag: *const c_char, text: *const c_char) -> c_int;
    }

    let Ok(tag) = CString::new("EcoPasteFileAction") else {
        return;
    };
    let text = format!("{stage} | {}", message.as_ref()).replace('\0', "\\0");
    let Ok(text) = CString::new(text) else {
        return;
    };

    // Android's WARN priority remains visible on production builds and does not depend on JNI.
    unsafe {
        __android_log_write(5, tag.as_ptr(), text.as_ptr());
    }
}
