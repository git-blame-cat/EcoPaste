use anyhow::Context;
use tauri::{AppHandle, Emitter, Manager};

#[cfg(target_os = "android")]
use super::{emit_status, status, ANDROID_UPDATE_FILE_PREFIX};
use super::{UpdateDownloadProgress, UpdateMetadata, UpdateState};
#[cfg(not(target_os = "android"))]
use crate::core::AppError;
use crate::core::Result;

const UPDATE_PROGRESS_EVENT: &str = crate::core::events::UPDATE_PROGRESS;

#[cfg(target_os = "android")]
pub async fn download(app: &AppHandle, version: String) -> Result<Option<UpdateMetadata>> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    if app.state::<UpdateState>().downloaded_path(&version).is_ok() {
        return Ok(status(app).await.update);
    }

    let cache_dir = app
        .path()
        .app_cache_dir()
        .context("failed to resolve Android update cache directory")?;
    let (download_url, expected_sha256, mut cancel_rx) =
        app.state::<UpdateState>().begin_download(&version)?;
    let apk_path = cache_dir.join(format!("{ANDROID_UPDATE_FILE_PREFIX}{version}.apk"));
    let temporary_path = apk_path.with_extension("apk.download");
    let result = async {
        use sha2::{Digest, Sha256};

        tokio::fs::create_dir_all(&cache_dir)
            .await
            .context("failed to create Android update cache directory")?;
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::limited(8))
            .build()
            .context("failed to create Android update client")?;
        if *cancel_rx.borrow() {
            return Ok(None);
        }
        let request = client
            .get(&download_url)
            .header(reqwest::header::USER_AGENT, "EcoPaste Android updater")
            .header(reqwest::header::ACCEPT, "application/octet-stream")
            .send();
        let response = tokio::select! {
            biased;
            _ = cancel_rx.changed() => return Ok(None),
            response = request => response,
        }
        .context("failed to download Android update")?
        .error_for_status()
        .context("Android update download was rejected")?;
        let mut response = response;
        let total = response.content_length();
        let mut downloaded = 0_u64;
        let mut sha256 = Sha256::new();
        let mut file = tokio::fs::File::create(&temporary_path)
            .await
            .context("failed to create Android update file")?;
        loop {
            if *cancel_rx.borrow() {
                return Ok(None);
            }
            let chunk = tokio::select! {
                biased;
                _ = cancel_rx.changed() => return Ok(None),
                chunk = response.chunk() => chunk,
            }
            .context("failed while reading Android update")?;
            let Some(chunk) = chunk else {
                break;
            };
            file.write_all(&chunk)
                .await
                .context("failed to write Android update")?;
            sha256.update(&chunk);
            downloaded = downloaded.saturating_add(chunk.len() as u64);
            emit_progress(app, downloaded, total);
        }
        file.flush()
            .await
            .context("failed to flush Android update")?;
        drop(file);
        if downloaded == 0 || total.is_some_and(|expected| expected != downloaded) {
            anyhow::bail!("Android update download is incomplete");
        }
        let actual_sha256 = format!("{:x}", sha256.finalize());
        if !actual_sha256.eq_ignore_ascii_case(&expected_sha256) {
            anyhow::bail!("Android update checksum does not match the release manifest");
        }
        let mut header = [0_u8; 4];
        let mut downloaded_file = tokio::fs::File::open(&temporary_path)
            .await
            .context("failed to validate Android update")?;
        downloaded_file
            .read_exact(&mut header)
            .await
            .context("failed to read Android update header")?;
        if &header != b"PK\x03\x04" {
            anyhow::bail!("downloaded Android update is not an APK");
        }
        if tokio::fs::try_exists(&apk_path).await.unwrap_or(false) {
            tokio::fs::remove_file(&apk_path)
                .await
                .context("failed to replace previous Android update")?;
        }
        tokio::fs::rename(&temporary_path, &apk_path)
            .await
            .context("failed to finalize Android update")?;
        cleanup_old_android_updates(&cache_dir, &apk_path).await;
        Ok::<_, anyhow::Error>(Some(
            app.state::<UpdateState>()
                .mark_downloaded(&version, apk_path)?,
        ))
    }
    .await;

    match result {
        Ok(Some(metadata)) => {
            emit_status(app).await;
            Ok(Some(metadata))
        }
        Ok(None) => {
            app.state::<UpdateState>().mark_download_failed(&version);
            let _ = tokio::fs::remove_file(&temporary_path).await;
            emit_status(app).await;
            Ok(None)
        }
        Err(error) => {
            app.state::<UpdateState>().mark_download_failed(&version);
            let _ = tokio::fs::remove_file(&temporary_path).await;
            Err(error.into())
        }
    }
}

/// Aborts an in-flight Android APK download without emitting an error.
#[cfg(target_os = "android")]
pub fn cancel_download(app: &AppHandle) {
    app.state::<UpdateState>().cancel_download(None);
}

#[cfg(target_os = "android")]
pub fn install(app: &AppHandle, version: String) -> Result<()> {
    let path = app.state::<UpdateState>().downloaded_path(&version)?;
    crate::commands::android::open_android_package_installer(&path)
}

#[cfg(not(target_os = "android"))]
pub async fn download(app: &AppHandle, version: String) -> Result<Option<UpdateMetadata>> {
    let update = {
        let state = app.state::<UpdateState>();
        state.with_current(|current| {
            let pending = current
                .as_ref()
                .ok_or_else(|| AppError::Other(anyhow::anyhow!("no update is ready")))?;

            if pending.metadata.version != version {
                return Err(AppError::Other(anyhow::anyhow!(
                    "the selected update is no longer current"
                )));
            }

            Ok(pending.update.clone())
        })?
    };

    let mut downloaded = 0_u64;
    let app_handle = app.clone();
    let bytes = update
        .download(
            move |chunk_len, total| {
                downloaded = downloaded.saturating_add(chunk_len as u64);
                emit_progress(&app_handle, downloaded, total);
            },
            || {},
        )
        .await
        .context("failed to download update")?;

    Ok(Some(
        app.state::<UpdateState>()
            .mark_downloaded(&version, bytes)?,
    ))
}

#[cfg(not(target_os = "android"))]
pub fn cancel_download(_app: &AppHandle) {}

#[cfg(not(target_os = "android"))]
pub fn install(app: &AppHandle, version: String) -> Result<()> {
    if cfg!(debug_assertions) {
        let lang = crate::i18n::current_language(app);
        return Err(AppError::Other(anyhow::anyhow!(
            crate::i18n::commands::label(
                lang,
                crate::i18n::commands::Key::UpdateInstallRequiresRelease,
            )
        )));
    }

    log::info!("installing downloaded update {version}");
    app.state::<UpdateState>().install_downloaded(&version)?;
    log::info!("update {version} installed, requesting app restart");
    app.request_restart();

    Ok(())
}

fn emit_progress(app: &AppHandle, downloaded: u64, total: Option<u64>) {
    let progress = total.filter(|value| *value > 0).map(|value| {
        let ratio = downloaded as f64 / value as f64;
        ratio.clamp(0.0, 1.0)
    });

    if let Err(err) = app.emit(
        UPDATE_PROGRESS_EVENT,
        UpdateDownloadProgress {
            downloaded,
            total,
            progress,
        },
    ) {
        log::warn!("emit update progress failed: {err}");
    }
}

#[cfg(target_os = "android")]
async fn cleanup_old_android_updates(cache_dir: &std::path::Path, keep: &std::path::Path) {
    let Ok(mut entries) = tokio::fs::read_dir(cache_dir).await else {
        return;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let path = entry.path();
        if path == keep {
            continue;
        }
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if name.starts_with(ANDROID_UPDATE_FILE_PREFIX) && name.ends_with(".apk") {
            if let Err(error) = tokio::fs::remove_file(&path).await {
                log::warn!(
                    "remove stale Android update {} failed: {error}",
                    path.display()
                );
            }
        }
    }
}
