mod legacy;

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Context;
use chrono::{DateTime, Local, NaiveDateTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tauri::{AppHandle, Emitter, Manager};
use uuid::Uuid;

use self::legacy::{inspect_legacy_data, load_legacy_history_rows, LegacyHistoryRow};
use crate::clipboard::{
    build_item_with_settings, persist_and_notify, ClipboardPayload, ImagePayload, ImageStore,
    TextPayload,
};
use crate::core::{AppError, Result};
use crate::db::DatabaseState;
use crate::settings::{Settings, SettingsStore};
use crate::window;

const MAX_ONBOARDING_STEP: u32 = 20;
const CLIPBOARD_UPDATED_EVENT: &str = crate::core::events::CLIPBOARD_UPDATED;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OnboardingLegacyDataDetection {
    found: bool,
    path: Option<String>,
    database_files: Vec<String>,
    checked_at: String,
    importable_database: Option<String>,
    importable_item_count: u64,
    normal_item_count: u64,
    favorite_item_count: u64,
    scan_messages: Vec<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum LegacyImportSelection {
    Normal,
    Favorite,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OnboardingLegacyImportResult {
    imported: u64,
    skipped: u64,
    imported_normal: u64,
    imported_favorite: u64,
    selected_types: Vec<LegacyImportSelection>,
    imported_at: String,
}

pub fn open_onboarding(app: &AppHandle) -> Result<()> {
    window::open_onboarding(app)
}

pub fn set_onboarding_step(app: &AppHandle, step: u32) -> Result<Settings> {
    update_onboarding_settings(
        app,
        json!({
            "onboarding": {
                "lastStep": step.min(MAX_ONBOARDING_STEP),
            },
        }),
    )
}

pub fn finish_onboarding(app: &AppHandle) -> Result<Settings> {
    let next = update_onboarding_settings(
        app,
        json!({
            "onboarding": {
                "completed": true,
                "lastStep": 0,
            },
        }),
    )?;

    if let Err(err) = window::hide_window(app, window::ONBOARDING_WINDOW_LABEL) {
        log::warn!("hide onboarding window after finish failed: {err}");
    }

    window::show_window(app, window::CLIPBOARD_WINDOW_LABEL)?;

    Ok(next)
}

pub async fn detect_legacy_data(app: &AppHandle) -> Result<OnboardingLegacyDataDetection> {
    let detection = inspect_legacy_data().await?;

    update_onboarding_settings(
        app,
        json!({
            "onboarding": {
                "legacyImport": {
                    "checked": true,
                },
            },
        }),
    )?;

    Ok(detection)
}

pub async fn import_legacy_data(
    app: &AppHandle,
    types: Vec<LegacyImportSelection>,
) -> Result<OnboardingLegacyImportResult> {
    if types.is_empty() {
        return Err(AppError::Clipboard("请至少选择一种导入类型".to_owned()));
    }

    let detection = inspect_legacy_data().await?;
    let db_path = detection
        .importable_database
        .clone()
        .ok_or_else(|| AppError::Clipboard("未找到可导入的旧版数据库".to_owned()))?;
    let legacy_db_path = PathBuf::from(&db_path);
    let _files_guard = crate::clipboard::shared_files::lock().await;
    let db = app.state::<DatabaseState>();
    let pool = db.pool().await;
    let image_store = app.state::<ImageStore>();
    let settings = app.state::<SettingsStore>().snapshot();
    let selected_types = normalize_import_types(types);

    let rows = load_legacy_history_rows(&legacy_db_path).await?;

    let mut imported = 0_u64;
    let mut skipped = 0_u64;
    let mut imported_normal = 0_u64;
    let mut imported_favorite = 0_u64;
    let legacy_images_dir = detection
        .path
        .as_ref()
        .map(|path| PathBuf::from(path).join("images"));

    for row in rows {
        let is_favorite = row.favorite.unwrap_or_default() != 0;
        let selection = if is_favorite {
            LegacyImportSelection::Favorite
        } else {
            LegacyImportSelection::Normal
        };

        if !selected_types.contains(&selection) {
            continue;
        }

        let Some(mut item) =
            map_legacy_row_to_item(&row, legacy_images_dir.as_deref(), &image_store, &settings)?
        else {
            skipped += 1;
            continue;
        };

        item.is_favorite = is_favorite;

        let result = persist_and_notify(app, &pool, &item, None, None).await?;
        if result.deduplicated {
            skipped += 1;
            continue;
        }

        imported += 1;
        if is_favorite {
            imported_favorite += 1;
        } else {
            imported_normal += 1;
        }
    }

    let imported_at = Utc::now().to_rfc3339();
    update_onboarding_settings(
        app,
        json!({
            "onboarding": {
                "legacyImport": {
                    "checked": true,
                    "imported": imported > 0,
                    "importTypes": selected_types,
                    "importedAt": imported_at,
                },
            },
        }),
    )?;

    if let Err(err) = app.emit(
        CLIPBOARD_UPDATED_EVENT,
        json!({
            "imported": imported > 0,
        }),
    ) {
        log::warn!("emit {CLIPBOARD_UPDATED_EVENT} after legacy import failed: {err}");
    }

    Ok(OnboardingLegacyImportResult {
        imported,
        skipped,
        imported_normal,
        imported_favorite,
        selected_types,
        imported_at,
    })
}

fn update_onboarding_settings(app: &AppHandle, patch: serde_json::Value) -> Result<Settings> {
    let next = app.state::<SettingsStore>().update(patch)?;

    crate::commands::emit_settings_updated(app, &next);

    Ok(next)
}

fn normalize_import_types(types: Vec<LegacyImportSelection>) -> Vec<LegacyImportSelection> {
    let mut normalized = Vec::new();

    for import_type in types {
        if !normalized.contains(&import_type) {
            normalized.push(import_type);
        }
    }

    normalized
}

fn map_legacy_row_to_item(
    row: &LegacyHistoryRow,
    legacy_images_dir: Option<&Path>,
    image_store: &ImageStore,
    settings: &Settings,
) -> Result<Option<crate::db::models::ClipboardItem>> {
    let now = parse_legacy_datetime(row.create_time.as_deref()).unwrap_or_else(Utc::now);
    let note = row
        .note
        .as_ref()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty());
    let item_id = Uuid::new_v4().to_string();

    let payload = match row.item_type.as_deref() {
        Some("text") => {
            let text = row.value.clone().unwrap_or_default();
            if text.trim().is_empty() {
                return Ok(None);
            }

            ClipboardPayload::Text(TextPayload {
                text,
                html: None,
                rtf: None,
            })
        }
        Some("files") => {
            let raw = row.value.as_deref().unwrap_or_default();
            let paths: Vec<String> = serde_json::from_str(raw).unwrap_or_default();
            if paths.is_empty() {
                return Ok(None);
            }

            ClipboardPayload::Files(paths)
        }
        Some("image") => {
            let file_name = row.value.as_deref().unwrap_or_default();
            let Some(images_dir) = legacy_images_dir else {
                return Ok(None);
            };
            let path = images_dir.join(file_name);
            if !path.exists() {
                return Ok(None);
            }

            let bytes = fs::read(&path)
                .with_context(|| format!("failed to read legacy image {}", path.display()))?;
            let width = row.width.unwrap_or_default().max(1) as u32;
            let height = row.height.unwrap_or_default().max(1) as u32;

            ClipboardPayload::Image(ImagePayload {
                bytes,
                width,
                height,
            })
        }
        _ => {
            return Ok(None);
        }
    };

    let Some(mut item) = build_item_with_settings(
        image_store,
        &payload,
        &settings.clipboard.capture,
        &settings.clipboard.sensitive,
        false,
    )?
    else {
        return Ok(None);
    };

    item.id = item_id;
    item.note = note;
    item.created_at = now;
    item.updated_at = now;
    item.is_pinned = false;
    item.source_app_id = None;

    Ok(Some(item))
}

fn parse_legacy_datetime(value: Option<&str>) -> Option<DateTime<Utc>> {
    let raw = value?.trim();
    if raw.is_empty() {
        return None;
    }

    NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S")
        .ok()
        .and_then(|naive| Local.from_local_datetime(&naive).earliest())
        .map(|local| local.with_timezone(&Utc))
}
