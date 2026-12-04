//! 历史备份导入：校验解包、合并导入与原子覆盖导入。

use std::path::{Path, PathBuf};

use anyhow::Context;
use chrono::{DateTime, Utc};
use n0_future::StreamExt;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};
use sqlx::{Sqlite, SqlitePool};
use tauri::{AppHandle, Manager};
use tempfile::TempDir;

use super::archive::{
    copy_dir_missing, execute_overwrite_storage_swap, extract_payload_zip, inspect_backup_file,
    read_backup_payload, read_json_file, remove_sqlite_sidecars, validate_extracted_payload,
};
use super::types::{
    app_error, BackupContainerMode, BackupImportStrategy, BackupItemRow, BackupResourcePaths,
    ImportHistoryBackupInput, ImportHistoryBackupOptions, ImportHistoryBackupResult, MergeOutcome,
    CONFIG_ARCHIVE_DIR, DB_ARCHIVE_DIR, DB_FILENAME, MANIFEST_FILENAME, RESOURCES_ARCHIVE_DIR,
    SETTINGS_FILENAME,
};
use super::{
    checkpoint_database, emit_clipboard_imported, emit_settings_updated, ensure_backup_extension,
    BACKUP_IO_PERMITS,
};
use crate::core::{AppError, Result};

/// 从 `.ecopastebak` 导入历史和设置；合并写入当前库，覆盖热替换当前数据。
pub async fn import_history_backup(
    app: &AppHandle,
    db: &crate::db::DatabaseState,
    input: ImportHistoryBackupInput,
    options: ImportHistoryBackupOptions,
) -> Result<ImportHistoryBackupResult> {
    validate_import_options(&input, &options)?;

    let path = PathBuf::from(input.path);
    ensure_backup_extension(&path)?;
    let permit = BACKUP_IO_PERMITS
        .acquire()
        .await
        .context("backup worker closed")?;
    let temp = tauri::async_runtime::spawn_blocking(move || -> Result<TempDir> {
        let _permit = permit;
        let payload = read_backup_payload(&path, input.password.as_deref())?;
        let temp = extract_payload_zip(payload)?;
        validate_extracted_payload(temp.path())?;
        Ok(temp)
    })
    .await
    .context("backup import preparation task failed")??;

    match options.strategy {
        BackupImportStrategy::Merge => {
            let _shared_files_guard = crate::clipboard::shared_files::lock().await;
            let pool = db.pool().await;
            merge_import(app, &pool, temp.path(), &options).await
        }
        BackupImportStrategy::Overwrite => overwrite_import(app, db, temp.path(), &options).await,
    }
}

fn validate_import_options(
    input: &ImportHistoryBackupInput,
    _options: &ImportHistoryBackupOptions,
) -> Result<()> {
    let path = PathBuf::from(input.path.as_str());
    match inspect_backup_file(&path)? {
        BackupContainerMode::Encrypted => {
            if input.password.as_deref().is_none_or(str::is_empty) {
                return app_error("请输入备份密码");
            }
        }
        BackupContainerMode::Plain => {
            if input
                .password
                .as_deref()
                .is_some_and(|value| !value.is_empty())
            {
                return app_error("明文备份不应包含密码");
            }
        }
    }

    Ok(())
}

async fn merge_import(
    app: &AppHandle,
    pool: &SqlitePool,
    root: &Path,
    _options: &ImportHistoryBackupOptions,
) -> Result<ImportHistoryBackupResult> {
    let db_path = root.join(DB_ARCHIVE_DIR).join(DB_FILENAME);
    let backup_pool = open_backup_db(&db_path).await?;
    let migration = managed_resource_migration(app, root)?;
    let resources = root.join(RESOURCES_ARCHIVE_DIR);
    let imported_resources =
        copy_dir_missing(&resources, &crate::core::paths::resources_dir(app)?)?;
    let outcome = merge_history(pool, &backup_pool, &migration).await?;
    emit_clipboard_imported(app);

    let settings_path = root.join(CONFIG_ARCHIVE_DIR).join(SETTINGS_FILENAME);
    let patch = read_json_file(&settings_path)?;
    let next = app
        .state::<crate::settings::SettingsStore>()
        .update(patch)?;
    emit_settings_updated(app, &next);

    Ok(ImportHistoryBackupResult {
        strategy: BackupImportStrategy::Merge,
        imported_items: outcome.imported_items,
        skipped_items: outcome.skipped_items,
        imported_resources,
        imported_settings: true,
        requires_restart: false,
    })
}

async fn overwrite_import(
    app: &AppHandle,
    db: &crate::db::DatabaseState,
    root: &Path,
    _options: &ImportHistoryBackupOptions,
) -> Result<ImportHistoryBackupResult> {
    let settings_path = root.join(CONFIG_ARCHIVE_DIR).join(SETTINGS_FILENAME);
    crate::settings::SettingsStore::validate_file(&settings_path)?;

    let sync = app.try_state::<std::sync::Arc<crate::sync::SyncManager>>();
    let _sync_suspension = match sync.as_ref() {
        Some(manager) => Some(manager.suspend_for_storage_replacement().await?),
        None => None,
    };
    let _shared_files_guard = crate::clipboard::shared_files::lock().await;
    let _pause_guard = pause_watcher(app);
    let migration = managed_resource_migration(app, root)?;
    let current_pool = db.pool().await;
    checkpoint_database(&current_pool).await?;
    let current_origin_sequence =
        crate::sync::repository::current_origin_sequence(&current_pool).await?;
    drop(current_pool);

    let db_src = root.join(DB_ARCHIVE_DIR).join(DB_FILENAME);
    let resources_src = root.join(RESOURCES_ARCHIVE_DIR);
    let removed_remote_items =
        prepare_staged_overwrite_db(&db_src, &migration, current_origin_sequence).await?;
    if removed_remote_items > 0 {
        log::info!("backup overwrite skipped {removed_remote_items} remote file metadata card(s)");
    }

    let live_db = crate::db::db_path(app)?;
    let live_resources = crate::core::paths::resources_dir(app)?;
    db.replace_with_rollback(|| async {
        execute_overwrite_storage_swap(
            &live_db,
            &live_resources,
            &db_src,
            &resources_src,
            || async move { Ok(()) },
        )
        .await
    })
    .await?;

    refresh_apps_registry(app).await;
    let next = app
        .state::<crate::settings::SettingsStore>()
        .replace_from_file(&settings_path)?;
    if let Some(manager) = sync.as_ref() {
        manager.reconcile_after_storage_replacement()?;
    }
    drop(_pause_guard);
    drop(_shared_files_guard);
    drop(_sync_suspension);
    emit_clipboard_imported(app);
    emit_settings_updated(app, &next);

    Ok(ImportHistoryBackupResult {
        strategy: BackupImportStrategy::Overwrite,
        imported_items: 0,
        skipped_items: 0,
        imported_resources: 0,
        imported_settings: true,
        requires_restart: false,
    })
}

/// Validates and migrates the unpacked backup database in temp storage before touching live data.
async fn prepare_staged_overwrite_db(
    staged_db: &Path,
    migration: &crate::clipboard::shared_files::ReferenceMigration,
    current_origin_sequence: Option<u64>,
) -> Result<u64> {
    let pool = crate::db::init_at(staged_db).await?;
    let result = async {
        migration.apply(&pool).await?;
        let removed_remote_items =
            crate::sync::repository::clear_imported_group_state(&pool, current_origin_sequence)
                .await?;
        checkpoint_database(&pool).await?;
        Ok::<_, AppError>(removed_remote_items)
    }
    .await;
    pool.close().await;
    remove_sqlite_sidecars(staged_db)?;
    result
}

async fn open_backup_db(path: &Path) -> Result<SqlitePool> {
    let options = SqliteConnectOptions::new()
        .filename(path)
        .read_only(true)
        .journal_mode(SqliteJournalMode::Wal)
        .foreign_keys(true);

    Ok(SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .with_context(|| format!("failed to open backup database at {path:?}"))?)
}

/// Converts both declared legacy roots and validated resources from older backup archives.
fn managed_resource_migration(
    app: &AppHandle,
    root: &Path,
) -> Result<crate::clipboard::shared_files::ReferenceMigration> {
    let paths: BackupResourcePaths =
        serde_json::from_value(read_json_file(&root.join(MANIFEST_FILENAME))?)
            .context("read backup resource paths")?;
    let resources = crate::core::paths::resources_dir(app)?;
    Ok(crate::clipboard::shared_files::ReferenceMigration::backup(
        resources,
        paths.shared_files_root,
        paths.sync_files_root,
    ))
}

async fn merge_history(
    current: &SqlitePool,
    backup: &SqlitePool,
    migration: &crate::clipboard::shared_files::ReferenceMigration,
) -> Result<MergeOutcome> {
    let mut tx = current.begin().await.context("failed to begin import")?;
    merge_groups(&mut tx, backup).await?;
    merge_apps(&mut tx, backup).await?;
    merge_file_type_icons(&mut tx, backup).await?;
    let outcome = merge_items(&mut tx, backup, migration).await?;
    tx.commit().await.context("failed to commit import")?;

    Ok(outcome)
}

async fn merge_groups(tx: &mut sqlx::Transaction<'_, Sqlite>, backup: &SqlitePool) -> Result<()> {
    let mut rows = sqlx::query_as::<
        _,
        (
            String,
            String,
            String,
            bool,
            i64,
            DateTime<Utc>,
            DateTime<Utc>,
        ),
    >(
        "SELECT id, name, icon, is_hidden, sort_order, created_at, updated_at FROM clipboard_groups",
    )
    .fetch(backup);

    while let Some(row) = rows.next().await {
        let row = row.context("failed to read backup groups")?;
        sqlx::query(
            "INSERT OR IGNORE INTO clipboard_groups \
             (id, name, icon, is_hidden, sort_order, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(row.0)
        .bind(row.1)
        .bind(row.2)
        .bind(row.3)
        .bind(row.4)
        .bind(row.5)
        .bind(row.6)
        .execute(&mut **tx)
        .await
        .context("failed to import group")?;
    }

    Ok(())
}

async fn merge_apps(tx: &mut sqlx::Transaction<'_, Sqlite>, backup: &SqlitePool) -> Result<()> {
    let has_sync_metadata: i64 = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('clipboard_apps') WHERE name = 'icon_hash')",
    )
    .fetch_one(backup)
    .await
    .context("failed to inspect backup app schema")?;
    let select = if has_sync_metadata == 1 {
        "SELECT id, name, icon_file, icon_hash, accent_start, accent_end, platform, created_at, updated_at FROM clipboard_apps"
    } else {
        "SELECT id, name, icon_file, NULL AS icon_hash, NULL AS accent_start, NULL AS accent_end, platform, created_at, updated_at FROM clipboard_apps"
    };
    let mut rows = sqlx::query_as::<
        _,
        (
            String,
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            String,
            DateTime<Utc>,
            DateTime<Utc>,
        ),
    >(select)
    .fetch(backup);

    while let Some(row) = rows.next().await {
        let row = row.context("failed to read backup apps")?;
        sqlx::query(
            "INSERT OR IGNORE INTO clipboard_apps \
             (id, name, icon_file, icon_hash, accent_start, accent_end, platform, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(row.0)
        .bind(row.1)
        .bind(row.2)
        .bind(row.3)
        .bind(row.4)
        .bind(row.5)
        .bind(row.6)
        .bind(row.7)
        .bind(row.8)
        .execute(&mut **tx)
        .await
        .context("failed to import app")?;
    }

    Ok(())
}

async fn merge_file_type_icons(
    tx: &mut sqlx::Transaction<'_, Sqlite>,
    backup: &SqlitePool,
) -> Result<()> {
    let mut rows = sqlx::query_as::<_, (String, String, String, DateTime<Utc>, DateTime<Utc>)>(
        "SELECT cache_key, platform, icon_file, created_at, updated_at FROM file_type_icons",
    )
    .fetch(backup);

    while let Some(row) = rows.next().await {
        let row = row.context("failed to read backup file type icons")?;
        sqlx::query(
            "INSERT OR IGNORE INTO file_type_icons \
             (cache_key, platform, icon_file, created_at, updated_at) VALUES (?, ?, ?, ?, ?)",
        )
        .bind(row.0)
        .bind(row.1)
        .bind(row.2)
        .bind(row.3)
        .bind(row.4)
        .execute(&mut **tx)
        .await
        .context("failed to import file type icon")?;
    }

    Ok(())
}

async fn merge_items(
    tx: &mut sqlx::Transaction<'_, Sqlite>,
    backup: &SqlitePool,
    migration: &crate::clipboard::shared_files::ReferenceMigration,
) -> Result<MergeOutcome> {
    let has_per_item_sync: i64 = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master \
         WHERE type = 'table' AND name = 'sync_items')",
    )
    .fetch_one(backup)
    .await
    .context("failed to inspect backup schema")?;
    let has_legacy_remote_file_metadata: i64 = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master \
         WHERE type = 'table' AND name = 'sync_remote_file_items')",
    )
    .fetch_one(backup)
    .await
    .context("failed to inspect backup schema")?;
    let select_items = if has_per_item_sync != 0 {
        "SELECT item.*, remote.item_id AS remote_item_id \
         FROM clipboard_items item \
         LEFT JOIN sync_items remote \
           ON remote.item_id = item.id AND remote.remote_file_state IS NOT NULL \
         ORDER BY item.created_at ASC"
    } else if has_legacy_remote_file_metadata != 0 {
        "SELECT item.*, remote.item_id AS remote_item_id \
         FROM clipboard_items item \
         LEFT JOIN sync_remote_file_items remote ON remote.item_id = item.id \
         ORDER BY item.created_at ASC"
    } else {
        "SELECT *, CAST(NULL AS TEXT) AS remote_item_id \
         FROM clipboard_items ORDER BY created_at ASC"
    };
    let mut rows = sqlx::query_as::<_, BackupItemRow>(select_items).fetch(backup);

    let mut imported_items = 0;
    let mut skipped_items = 0;
    while let Some(row) = rows.next().await {
        let mut row = row.context("failed to read backup items")?;
        if row.remote_item_id.is_some() {
            skipped_items += 1;
            continue;
        }
        if row.kind == "files" {
            if let Some(content) = migration.rewrite(&row.content)? {
                row.content_hash = crate::db::items::content_hash(
                    crate::db::models::ClipboardKind::Files,
                    &content,
                );
                row.content = content;
            }
        }
        let exists: Option<i64> = sqlx::query_scalar(
            "SELECT 1 FROM clipboard_items \
             WHERE sync_key = ? OR (kind = ? AND content_hash = ?) LIMIT 1",
        )
        .bind(row.sync_key.as_str())
        .bind(row.kind.as_str())
        .bind(row.content_hash.as_str())
        .fetch_optional(&mut **tx)
        .await
        .context("failed to check duplicate item")?;
        if exists.is_some() {
            skipped_items += 1;
            continue;
        }

        sqlx::query(
            "INSERT OR IGNORE INTO clipboard_items \
             (id, kind, sub_kind, group_id, source_app_id, source_device_id, source_device_name, source_revision, source_updated_at, content, content_hash, sync_key, search_text, \
              summary, file_types, size, width, height, use_count, is_favorite, is_pinned, is_sensitive, platform, note, \
              created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&row.id)
        .bind(row.kind)
        .bind(row.sub_kind)
        .bind(row.group_id)
        .bind(row.source_app_id)
        .bind(row.source_device_id)
        .bind(row.source_device_name)
        .bind(row.source_revision.as_deref().unwrap_or(&row.id))
        .bind(row.source_updated_at.unwrap_or(row.updated_at))
        .bind(row.content)
        .bind(&row.content_hash)
        .bind(row.sync_key)
        .bind(row.search_text)
        .bind(row.summary)
        .bind(row.file_types)
        .bind(row.size)
        .bind(row.width)
        .bind(row.height)
        .bind(row.use_count)
        .bind(row.is_favorite)
        .bind(row.is_pinned)
        .bind(row.is_sensitive)
        .bind(row.platform)
        .bind(row.note)
        .bind(row.created_at)
        .bind(row.updated_at)
        .execute(&mut **tx)
        .await
        .context("failed to import item")?;
        imported_items += 1;
    }

    Ok(MergeOutcome {
        imported_items,
        skipped_items,
    })
}

struct WatcherPauseRestore {
    pause: Option<crate::clipboard::WatcherPause>,
    previous: bool,
}

impl Drop for WatcherPauseRestore {
    fn drop(&mut self) {
        if let Some(pause) = &self.pause {
            pause.set_paused(self.previous);
        }
    }
}

/// 暂停剪贴板监听，并在 guard drop 时恢复导入前的暂停状态。
fn pause_watcher(app: &AppHandle) -> WatcherPauseRestore {
    let pause = app.try_state::<crate::clipboard::WatcherPause>();
    let previous = pause.as_ref().is_some_and(|state| state.is_paused());
    if let Some(state) = pause.as_ref() {
        state.set_paused(true);
    }

    WatcherPauseRestore {
        pause: pause.map(|state| state.inner().clone()),
        previous,
    }
}

/// 覆盖导入后从新数据库重建来源应用内存缓存。
async fn refresh_apps_registry(app: &AppHandle) {
    let Some(registry) = app.try_state::<crate::clipboard::AppsRegistry>() else {
        return;
    };

    if let Err(err) = registry.load_from_db().await {
        log::warn!("refresh apps registry after backup overwrite failed: {err}");
    }
}
