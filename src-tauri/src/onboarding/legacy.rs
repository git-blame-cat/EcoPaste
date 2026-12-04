use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Context;
use chrono::Utc;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::SqlitePool;
use walkdir::WalkDir;

use super::OnboardingLegacyDataDetection;
use crate::core::{AppError, Result};

const LEGACY_HISTORY_TABLE: &str = "history";

#[derive(Debug, Clone)]
struct LegacyDataMatch {
    path: PathBuf,
    database_files: Vec<PathBuf>,
    importable_database: Option<PathBuf>,
    importable_item_count: u64,
    normal_item_count: u64,
    favorite_item_count: u64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub(super) struct LegacyHistoryRow {
    #[sqlx(rename = "type")]
    pub(super) item_type: Option<String>,
    pub(super) value: Option<String>,
    pub(super) favorite: Option<i64>,
    #[sqlx(rename = "createTime")]
    pub(super) create_time: Option<String>,
    pub(super) note: Option<String>,
    pub(super) width: Option<i64>,
    pub(super) height: Option<i64>,
}

struct LegacyDatabaseStats {
    item_count: u64,
    normal_item_count: u64,
    favorite_item_count: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LegacyEnvironment {
    Dev,
    Prod,
}

pub(super) async fn load_legacy_history_rows(path: &Path) -> Result<Vec<LegacyHistoryRow>> {
    let legacy_pool = open_legacy_pool(path).await?;
    sqlx::query_as::<_, LegacyHistoryRow>(
        "SELECT type, value, favorite, createTime, note, width, height \
         FROM history ORDER BY createTime ASC, id ASC",
    )
    .fetch_all(&legacy_pool)
    .await
    .context("failed to load legacy history rows")
    .map_err(AppError::from)
}

pub(super) async fn inspect_legacy_data() -> Result<OnboardingLegacyDataDetection> {
    let mut best_match: Option<LegacyDataMatch> = None;
    let mut scan_messages = Vec::new();
    let candidates = legacy_data_candidates(&mut scan_messages);

    record_legacy_scan(
        &mut scan_messages,
        format!("checking {} legacy data candidate(s)", candidates.len()),
    );

    for dir in candidates {
        let Some(candidate) = inspect_legacy_dir(&dir, &mut scan_messages).await? else {
            continue;
        };

        if best_match
            .as_ref()
            .is_none_or(|current| is_better_legacy_match(&candidate, current))
        {
            best_match = Some(candidate);
        }
    }

    let checked_at = Utc::now().to_rfc3339();
    let Some(match_data) = best_match else {
        return Ok(OnboardingLegacyDataDetection {
            found: false,
            path: None,
            database_files: Vec::new(),
            checked_at,
            importable_database: None,
            importable_item_count: 0,
            normal_item_count: 0,
            favorite_item_count: 0,
            scan_messages,
        });
    };

    record_legacy_scan(
        &mut scan_messages,
        format!(
            "selected legacy data candidate {} with {} importable item(s)",
            match_data.path.display(),
            match_data.importable_item_count
        ),
    );

    Ok(OnboardingLegacyDataDetection {
        found: true,
        path: Some(match_data.path.display().to_string()),
        database_files: match_data
            .database_files
            .into_iter()
            .map(|path| path.display().to_string())
            .collect(),
        checked_at,
        importable_database: match_data
            .importable_database
            .map(|path| path.display().to_string()),
        importable_item_count: match_data.importable_item_count,
        normal_item_count: match_data.normal_item_count,
        favorite_item_count: match_data.favorite_item_count,
        scan_messages,
    })
}

fn is_better_legacy_match(candidate: &LegacyDataMatch, current: &LegacyDataMatch) -> bool {
    candidate.importable_item_count > current.importable_item_count
}

fn record_legacy_scan(scan_messages: &mut Vec<String>, message: impl Into<String>) {
    let message = message.into();
    log::info!("legacy data detection: {message}");
    scan_messages.push(message);
}

fn record_legacy_scan_warn(scan_messages: &mut Vec<String>, message: impl Into<String>) {
    let message = message.into();
    log::warn!("legacy data detection: {message}");
    scan_messages.push(message);
}

async fn inspect_legacy_dir(
    dir: &Path,
    scan_messages: &mut Vec<String>,
) -> Result<Option<LegacyDataMatch>> {
    record_legacy_scan(
        scan_messages,
        format!("checking legacy data directory {}", dir.display()),
    );

    if !dir.exists() {
        record_legacy_scan(
            scan_messages,
            format!("legacy data directory missing: {}", dir.display()),
        );
        return Ok(None);
    }

    let mut database_files = Vec::new();
    for entry in WalkDir::new(dir).max_depth(4).into_iter().flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }

        if is_legacy_database_file(path) {
            record_legacy_scan(
                scan_messages,
                format!("found legacy database candidate {}", path.display()),
            );
            database_files.push(path.to_path_buf());
        }
    }

    record_legacy_scan(
        scan_messages,
        format!(
            "scanned legacy data directory {}: {} database file(s)",
            dir.display(),
            database_files.len()
        ),
    );

    if database_files.is_empty() {
        return Ok(None);
    }

    let mut importable_database = None;
    let mut importable_item_count = 0;
    let mut normal_item_count = 0;
    let mut favorite_item_count = 0;

    for db_path in &database_files {
        let Some(stats) = inspect_legacy_database_with_messages(db_path, scan_messages).await?
        else {
            continue;
        };

        if stats.item_count > importable_item_count {
            importable_database = Some(db_path.clone());
            importable_item_count = stats.item_count;
            normal_item_count = stats.normal_item_count;
            favorite_item_count = stats.favorite_item_count;
        }
    }

    Ok(Some(LegacyDataMatch {
        path: dir.to_path_buf(),
        database_files,
        importable_database,
        importable_item_count,
        normal_item_count,
        favorite_item_count,
    }))
}

const fn current_legacy_environment() -> LegacyEnvironment {
    if cfg!(dev) {
        LegacyEnvironment::Dev
    } else {
        LegacyEnvironment::Prod
    }
}

async fn inspect_legacy_database_with_messages(
    path: &Path,
    scan_messages: &mut Vec<String>,
) -> Result<Option<LegacyDatabaseStats>> {
    record_legacy_scan(
        scan_messages,
        format!("opening legacy database candidate {}", path.display()),
    );

    let pool = match open_legacy_pool(path).await {
        Ok(pool) => pool,
        Err(err) => {
            record_legacy_scan_warn(
                scan_messages,
                format!(
                    "failed to open legacy database candidate {}: {err}",
                    path.display()
                ),
            );
            return Ok(None);
        }
    };

    let table_exists: Option<String> = match sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name = ? LIMIT 1",
    )
    .bind(LEGACY_HISTORY_TABLE)
    .fetch_optional(&pool)
    .await
    {
        Ok(table_exists) => table_exists,
        Err(err) => {
            record_legacy_scan_warn(
                scan_messages,
                format!(
                    "failed to inspect legacy database schema {}: {err}",
                    path.display()
                ),
            );
            return Ok(None);
        }
    };

    if table_exists.is_none() {
        record_legacy_scan(
            scan_messages,
            format!(
                "legacy database candidate {} has no history table",
                path.display()
            ),
        );
        return Ok(None);
    }

    let row = match sqlx::query_as::<_, (i64, i64, i64)>(
        "SELECT \
            COUNT(*) AS total, \
            COALESCE(SUM(CASE WHEN favorite IS NULL OR favorite = 0 THEN 1 ELSE 0 END), 0) AS normal_count, \
            COALESCE(SUM(CASE WHEN favorite = 1 THEN 1 ELSE 0 END), 0) AS favorite_count \
         FROM history",
    )
    .fetch_one(&pool)
    .await
    {
        Ok(row) => row,
        Err(err) => {
            record_legacy_scan_warn(
                scan_messages,
                format!(
                    "failed to count legacy history rows {}: {err}",
                    path.display()
                ),
            );
            return Ok(None);
        }
    };

    record_legacy_scan(
        scan_messages,
        format!(
            "legacy database candidate {} has {} item(s), {} normal, {} favorite",
            path.display(),
            row.0.max(0),
            row.1.max(0),
            row.2.max(0)
        ),
    );

    Ok(Some(LegacyDatabaseStats {
        item_count: row.0.max(0) as u64,
        normal_item_count: row.1.max(0) as u64,
        favorite_item_count: row.2.max(0) as u64,
    }))
}

async fn open_legacy_pool(path: &Path) -> Result<SqlitePool> {
    let options = SqliteConnectOptions::new()
        .filename(path)
        .read_only(true)
        .create_if_missing(false);

    SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .with_context(|| format!("failed to open legacy database {}", path.display()))
        .map_err(AppError::from)
}

fn is_legacy_database_file(path: &Path) -> bool {
    let Some(file_name) = path.file_name().and_then(|value| value.to_str()) else {
        return false;
    };

    let env = current_legacy_environment();
    let expected_names = legacy_database_file_names(env);
    if expected_names.contains(&file_name) {
        return true;
    }

    if legacy_other_environment_database_file_names(env).contains(&file_name) {
        return false;
    }

    let is_sqlite = file_name.ends_with(".sqlite")
        || file_name.ends_with(".sqlite3")
        || file_name.ends_with(".db");
    if !is_sqlite {
        return false;
    }

    env == LegacyEnvironment::Prod
        && !file_name.contains(".dev.")
        && !file_name.ends_with(".dev.db")
}

fn legacy_database_file_names(env: LegacyEnvironment) -> &'static [&'static str] {
    match env {
        LegacyEnvironment::Dev => &[
            ".store.dev.db",
            ".window-state.dev.db",
            "EcoPaste.dev.db",
            "EcoPaste.v2.dev.db",
        ],
        LegacyEnvironment::Prod => &[
            ".store.db",
            ".window-state.db",
            "EcoPaste.db",
            "EcoPaste.v2.db",
        ],
    }
}

fn legacy_other_environment_database_file_names(env: LegacyEnvironment) -> &'static [&'static str] {
    match env {
        LegacyEnvironment::Dev => &[
            ".store.db",
            ".window-state.db",
            "EcoPaste.db",
            "EcoPaste.v2.db",
        ],
        LegacyEnvironment::Prod => &[
            ".store.dev.db",
            ".window-state.dev.db",
            "EcoPaste.dev.db",
            "EcoPaste.v2.dev.db",
        ],
    }
}

fn legacy_store_file_names(env: LegacyEnvironment) -> &'static [&'static str] {
    match env {
        LegacyEnvironment::Dev => &[".store.dev.json"],
        LegacyEnvironment::Prod => &[".store.json"],
    }
}

fn legacy_data_candidates(scan_messages: &mut Vec<String>) -> Vec<PathBuf> {
    legacy_data_candidates_from_defaults(default_legacy_data_candidates(), scan_messages)
}

fn legacy_data_candidates_from_defaults(
    defaults: Vec<PathBuf>,
    scan_messages: &mut Vec<String>,
) -> Vec<PathBuf> {
    let mut candidates = Vec::new();

    for dir in defaults {
        push_unique_path(&mut candidates, dir.clone());

        for custom_dir in custom_legacy_data_candidates(&dir, scan_messages) {
            push_unique_path(&mut candidates, custom_dir);
        }
    }

    candidates
}

fn default_legacy_data_candidates() -> Vec<PathBuf> {
    #[cfg(not(target_os = "android"))]
    let mut candidates = Vec::new();
    #[cfg(target_os = "android")]
    let candidates = Vec::new();

    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME") {
            let base = PathBuf::from(home).join("Library/Application Support");
            candidates.push(base.join("com.ayangweb.EcoPaste"));
            candidates.push(base.join("EcoPaste"));
        }
    }

    #[cfg(target_os = "windows")]
    {
        if let Some(app_data) = std::env::var_os("APPDATA") {
            let base = PathBuf::from(app_data);
            candidates.push(base.join("com.ayangweb.EcoPaste"));
            candidates.push(base.join("EcoPaste"));
        }
    }

    candidates
}

fn custom_legacy_data_candidates(
    default_dir: &Path,
    scan_messages: &mut Vec<String>,
) -> Vec<PathBuf> {
    let mut candidates = Vec::new();

    for file_name in legacy_store_file_names(current_legacy_environment()) {
        let store_path = default_dir.join(file_name);
        if !store_path.exists() {
            continue;
        }

        let content = match fs::read_to_string(&store_path) {
            Ok(content) => content,
            Err(err) => {
                record_legacy_scan_warn(
                    scan_messages,
                    format!(
                        "failed to read legacy store {}: {err}",
                        store_path.display()
                    ),
                );
                continue;
            }
        };

        let value: serde_json::Value = match serde_json::from_str(&content) {
            Ok(value) => value,
            Err(err) => {
                record_legacy_scan_warn(
                    scan_messages,
                    format!(
                        "failed to parse legacy store {}: {err}",
                        store_path.display()
                    ),
                );
                continue;
            }
        };

        let Some(data_dir) = value
            .pointer("/globalStore/env/saveDataDir")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
        else {
            record_legacy_scan(
                scan_messages,
                format!(
                    "legacy store {} has no custom saveDataDir",
                    store_path.display()
                ),
            );
            continue;
        };

        let data_dir = PathBuf::from(data_dir);
        record_legacy_scan(
            scan_messages,
            format!(
                "legacy store {} points to data directory {}",
                store_path.display(),
                data_dir.display()
            ),
        );
        push_unique_path(&mut candidates, data_dir);
    }

    candidates
}

fn push_unique_path(paths: &mut Vec<PathBuf>, path: PathBuf) {
    if paths.contains(&path) {
        return;
    }

    paths.push(path);
}
