pub use ecopaste_core::db::{
    apps, db_path_for, file_icons, groups, init_at_with_migrator, items, models, sync_items,
    DatabaseState, PoolReplacement,
};

use std::path::{Path, PathBuf};

use sqlx::SqlitePool;
use tauri::AppHandle;

use crate::core::paths_base::AppPaths;
use crate::core::Result;

/// Opens and migrates the database resolved from `paths` using `src-tauri/migrations`.
pub async fn init_with_paths(paths: &AppPaths) -> Result<SqlitePool> {
    let path = db_path_for(paths)?;
    init_at(&path).await
}

/// Opens a SQLite database at `path`, normalizes known migration metadata, and runs embedded migrations.
pub async fn init_at(path: &Path) -> Result<SqlitePool> {
    let migrator = sqlx::migrate!("./migrations");
    init_at_with_migrator(path, &migrator).await
}

/// Resolves and ensures the database file path for the running Tauri application.
pub fn db_path(app: &AppHandle) -> Result<PathBuf> {
    db_path_for(&crate::core::paths::app_paths(app)?)
}

/// Opens and migrates the database at the configured application path.
pub async fn init(app: &AppHandle) -> Result<SqlitePool> {
    init_with_paths(&crate::core::paths::app_paths(app)?).await
}
