use std::path::{Path, PathBuf};

use anyhow::Context;

use crate::core::paths_base::AppPaths;
use crate::core::Result;

const DB_FILENAME: &str = "clipboard.db";

/// Resolves and creates the database directory under `db_dir`, returning the SQLite file path.
pub fn db_path_in_dir(db_dir: &Path) -> Result<PathBuf> {
    std::fs::create_dir_all(db_dir)
        .with_context(|| format!("failed to create db dir at {db_dir:?}"))?;

    Ok(db_dir.join(DB_FILENAME))
}

/// Resolves and creates the database file path from `AppPaths`.
pub fn db_path_for(paths: &AppPaths) -> Result<PathBuf> {
    // 数据库连同 WAL 的两个 sidecar（-wal/-shm）落在独立 db 目录下。
    // dev/prod 的隔离由 core::paths 的环境子目录（dev/ vs prod/）保证，文件名不再带后缀。
    let dir = paths.db_dir()?;
    db_path_in_dir(&dir)
}
