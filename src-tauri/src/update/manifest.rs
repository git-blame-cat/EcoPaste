use std::time::Duration;

use anyhow::Context;
use chrono::{DateTime, Utc};
use tauri::{AppHandle, Manager};
#[cfg(not(target_os = "android"))]
use tauri_plugin_updater::{Update as TauriUpdate, UpdaterExt};
use url::Url;

#[cfg(target_os = "android")]
use super::{emit_status, ANDROID_UPDATE_FILE_PREFIX};
use super::{
    persist_last_checked_at, status, AppUpdateStatus, CheckMode, PendingUpdate, UpdateMetadata,
    UpdateState,
};
use crate::core::{AppError, Result};
use crate::settings::{SettingsStore, Update as UpdateSettings, UpdateFrequency};

const STABLE_ENDPOINT_ENV: &str = "ECOPASTE_UPDATE_ENDPOINT";
const DEFAULT_STABLE_ENDPOINT: &str =
    "https://github.com/git-blame-cat/EcoPaste/releases/download/updater/{{target}}-{{arch}}.json";
const AUTO_CHECK_INITIAL_DELAY_SECONDS: u64 = 8;
const AUTO_CHECK_SETTINGS_REFRESH_SECONDS: u64 = 60 * 60;
const AUTO_CHECK_FAILURE_RETRY_SECONDS: u64 = 60 * 60;

#[cfg(target_os = "android")]
#[derive(serde::Deserialize)]
struct AndroidUpdateManifest {
    version: String,
    notes: Option<String>,
    pub_date: Option<String>,
    url: String,
    sha256: String,
}

#[cfg(target_os = "android")]
pub async fn check(app: &AppHandle, mode: CheckMode) -> Result<AppUpdateStatus> {
    if matches!(mode, CheckMode::Auto) && !should_auto_check(app) {
        return Ok(status(app).await);
    }

    let settings = app.state::<SettingsStore>().snapshot();
    let target = android_update_target();
    let endpoint = update_endpoints()?
        .into_iter()
        .next()
        .context("update endpoint is missing")?;
    let endpoint = resolve_android_endpoint(&endpoint, target)?;
    let manifest = reqwest::Client::new()
        .get(endpoint)
        .header(reqwest::header::USER_AGENT, "EcoPaste Android updater")
        .send()
        .await
        .map_err(|err| {
            log::warn!("Android update request failed: {err:#}");
            AppError::Other(anyhow::anyhow!("{err}"))
        })?
        .error_for_status()
        .map_err(|err| {
            log::warn!("Android update server rejected request: {err:#}");
            AppError::Other(anyhow::anyhow!("{err}"))
        })?
        .json::<AndroidUpdateManifest>()
        .await
        .map_err(|err| {
            log::warn!("decode Android update manifest failed: {err:#}");
            AppError::Other(anyhow::anyhow!("{err}"))
        })?;
    let current_version = semver::Version::parse(&app.package_info().version.to_string())
        .context("current app version is invalid")?;
    let available_version =
        semver::Version::parse(&manifest.version).context("available app version is invalid")?;
    let skipped = settings
        .update
        .skipped_version
        .as_deref()
        .is_some_and(|version| version == manifest.version);
    let state = app.state::<UpdateState>();

    if available_version > current_version && !skipped {
        let sha256 = manifest.sha256.trim().to_owned();
        if sha256.is_empty() {
            return Err(AppError::Other(anyhow::anyhow!(
                "Android update target {target} has no SHA-256 digest"
            )));
        }
        let apk_path = app.path().app_cache_dir().ok().map(|cache_dir| {
            cache_dir.join(format!(
                "{ANDROID_UPDATE_FILE_PREFIX}{}.apk",
                manifest.version
            ))
        });
        let apk_path = apk_path.filter(|path| path.is_file());
        state.set_update(Some(PendingUpdate {
            metadata: UpdateMetadata {
                current_version: current_version.to_string(),
                version: manifest.version,
                date: manifest.pub_date,
                body: manifest.notes,
                target: target.to_owned(),
                download_url: manifest.url,
                downloaded: apk_path.is_some(),
            },
            apk_path,
            downloading: false,
            sha256,
            cancel_tx: None,
        }));
    } else {
        state.set_update(None);
    }

    persist_last_checked_at(app);
    Ok(status(app).await)
}

#[cfg(not(target_os = "android"))]
pub async fn check(app: &AppHandle, mode: CheckMode) -> Result<AppUpdateStatus> {
    if matches!(mode, CheckMode::Auto) && !should_auto_check(app) {
        return Ok(status(app).await);
    }

    let settings = app.state::<SettingsStore>().snapshot();
    let endpoints = update_endpoints()?;
    let updater = app
        .updater_builder()
        .endpoints(endpoints)
        .context("failed to configure update endpoints")?
        .build()
        .context("failed to build updater")?;

    let found = updater.check().await.map_err(|err| {
        log::warn!("desktop update check failed: {err:#}");
        AppError::Other(anyhow::anyhow!("{err}"))
    })?;
    let state = app.state::<UpdateState>();

    if let Some(update) = found {
        let metadata = metadata_from_update(&update);
        let skipped = settings
            .update
            .skipped_version
            .as_deref()
            .is_some_and(|version| version == metadata.version);

        if skipped {
            state.set_update(None);
        } else {
            state.set_update(Some(PendingUpdate {
                update,
                metadata,
                bytes: None,
            }));
        }
    } else {
        state.set_update(None);
    }

    persist_last_checked_at(app);

    Ok(status(app).await)
}

pub fn schedule_auto_check(app: &AppHandle) {
    if cfg!(debug_assertions) {
        return;
    }

    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(AUTO_CHECK_INITIAL_DELAY_SECONDS)).await;

        loop {
            let delay = next_auto_check_delay(&handle);
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
                continue;
            }

            run_auto_check(&handle).await;
            tokio::time::sleep(Duration::from_secs(AUTO_CHECK_FAILURE_RETRY_SECONDS)).await;
        }
    });
}

async fn run_auto_check(app: &AppHandle) {
    match check(app, CheckMode::Auto).await {
        Ok(status) if status.update.is_some() => {
            #[cfg(target_os = "android")]
            emit_status(app).await;

            #[cfg(not(target_os = "android"))]
            {
                if let Err(err) =
                    crate::window::show_window(app, crate::window::UPDATE_WINDOW_LABEL)
                {
                    log::warn!("show update window after automatic check failed: {err}");
                }
            }
        }
        Ok(_) => {}
        Err(err) => {
            log::warn!("automatic update check failed: {err}");
        }
    }
}

#[cfg(not(target_os = "android"))]
fn metadata_from_update(update: &TauriUpdate) -> UpdateMetadata {
    UpdateMetadata {
        body: update.body.clone(),
        current_version: update.current_version.clone(),
        date: update.date.map(|date| {
            date.format(&time::format_description::well_known::Rfc3339)
                .unwrap_or_else(|_| date.to_string())
        }),
        download_url: update.download_url.to_string(),
        downloaded: false,
        target: update.target.clone(),
        version: update.version.clone(),
    }
}

fn update_endpoints() -> Result<Vec<Url>> {
    let stable_endpoint =
        std::env::var(STABLE_ENDPOINT_ENV).unwrap_or_else(|_| DEFAULT_STABLE_ENDPOINT.to_owned());
    Ok(vec![parse_endpoint(&stable_endpoint)?])
}

fn parse_endpoint(endpoint: &str) -> Result<Url> {
    endpoint
        .parse::<Url>()
        .map_err(|err| AppError::Other(anyhow::anyhow!("update endpoint is invalid: {err}")))
}

#[cfg(target_os = "android")]
fn resolve_android_endpoint(endpoint: &Url, target: &str) -> Result<Url> {
    let arch = target.strip_prefix("android-").unwrap_or(target);
    let resolved = endpoint
        .as_str()
        .replace("%7B%7Btarget%7D%7D-%7B%7Barch%7D%7D", target)
        .replace("{{target}}-{{arch}}", target)
        .replace("%7B%7Btarget%7D%7D", "android")
        .replace("{{target}}", "android")
        .replace("%7B%7Barch%7D%7D", arch)
        .replace("{{arch}}", arch);
    parse_endpoint(&resolved)
}

fn should_auto_check(app: &AppHandle) -> bool {
    next_auto_check_delay(app).is_zero()
}

fn next_auto_check_delay(app: &AppHandle) -> Duration {
    let settings = app.state::<SettingsStore>().snapshot();

    next_auto_check_delay_for_settings(&settings.update, Utc::now())
}

fn next_auto_check_delay_for_settings(settings: &UpdateSettings, now: DateTime<Utc>) -> Duration {
    let settings_refresh = Duration::from_secs(AUTO_CHECK_SETTINGS_REFRESH_SECONDS);

    if !settings.auto_check {
        return settings_refresh;
    }

    let Some(last_checked_at) = settings.last_checked_at.as_deref() else {
        return Duration::ZERO;
    };
    let Ok(last_checked_at) = chrono::DateTime::parse_from_rfc3339(last_checked_at) else {
        return Duration::ZERO;
    };

    let elapsed = now
        .signed_duration_since(last_checked_at.with_timezone(&Utc))
        .num_seconds();
    let remaining = frequency_seconds(settings.frequency).saturating_sub(elapsed);
    if remaining <= 0 {
        return Duration::ZERO;
    }

    Duration::from_secs(remaining as u64).min(settings_refresh)
}

fn frequency_seconds(frequency: UpdateFrequency) -> i64 {
    match frequency {
        UpdateFrequency::Daily => 24 * 60 * 60,
        UpdateFrequency::Weekly => 7 * 24 * 60 * 60,
        UpdateFrequency::Monthly => 30 * 24 * 60 * 60,
    }
}

#[cfg(target_os = "android")]
fn android_update_target() -> &'static str {
    #[cfg(target_arch = "aarch64")]
    return "android-aarch64";
    #[cfg(target_arch = "arm")]
    return "android-armv7";
    #[cfg(target_arch = "x86")]
    return "android-i686";
    #[cfg(target_arch = "x86_64")]
    return "android-x86_64";
    #[allow(unreachable_code)]
    "android-unsupported"
}
