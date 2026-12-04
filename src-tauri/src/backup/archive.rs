//! 备份容器识别、解密解包与原子存储替换辅助逻辑。

use std::fs::{self, File};
use std::io::{BufReader, Cursor, Read, Seek};
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context};
use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::aead::{AeadInPlace, KeyInit};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use tempfile::TempDir;
use walkdir::WalkDir;
use zeroize::Zeroizing;
use zip::ZipArchive;

use super::ensure_backup_extension;
use super::types::{
    app_error, BackupContainerMode, BackupPayload, CipherHeader, ContainerHeader, KdfHeader,
    CONFIG_ARCHIVE_DIR, DB_ARCHIVE_DIR, DB_FILENAME, FORMAT_VERSION, HEADER_LEN_BYTES, KEY_LEN,
    MAGIC, MANIFEST_FILENAME, NONCE_LEN, SALT_LEN, SETTINGS_FILENAME, ZIP_MAGIC,
};
use crate::core::{AppError, Result};

/// 识别 `.ecopastebak` 文件头并返回容器模式；不解密、不导入。
pub fn inspect_backup_file(path: &Path) -> Result<BackupContainerMode> {
    ensure_backup_extension(path)?;

    let mut file = File::open(path).with_context(|| format!("failed to open backup {path:?}"))?;
    inspect_backup_reader(&mut file)
}

/// 明文 ZIP 直接从文件解压；加密内容只保留一份可原地解密的缓冲区。
pub(super) fn read_backup_payload(path: &Path, password: Option<&str>) -> Result<BackupPayload> {
    let mut file = BufReader::new(
        File::open(path).with_context(|| format!("failed to open backup {path:?}"))?,
    );
    let mode = inspect_backup_reader(&mut file)?;
    if mode == BackupContainerMode::Plain {
        file.rewind().context("failed to rewind backup")?;
        return Ok(BackupPayload::Plain(file));
    }
    file.seek(std::io::SeekFrom::Start(MAGIC.len() as u64))
        .context("failed to seek backup header")?;
    let header = read_container_header_after_magic(&mut file)?;
    let Some(kdf) = header.kdf else {
        return app_error("加密备份文件头无效");
    };
    let Some(cipher) = header.cipher else {
        return app_error("加密备份文件头无效");
    };
    let Some(password) = password else {
        return app_error("请输入备份密码");
    };
    let remaining = file
        .get_ref()
        .metadata()
        .context("failed to stat backup")?
        .len()
        .saturating_sub(
            file.stream_position()
                .context("failed to locate backup payload")?,
        );
    let mut bytes =
        Vec::with_capacity(usize::try_from(remaining).context("backup payload is too large")?);
    file.read_to_end(&mut bytes)
        .context("failed to read backup payload")?;
    let payload = decrypt_payload(bytes, password, &kdf, &cipher)?;
    Ok(BackupPayload::Decrypted(Cursor::new(payload)))
}

fn decrypt_payload(
    mut ciphertext: Vec<u8>,
    password: &str,
    kdf: &KdfHeader,
    cipher_header: &CipherHeader,
) -> Result<Vec<u8>> {
    if kdf.algorithm != "argon2id" || cipher_header.algorithm != "xchacha20poly1305" {
        return app_error("暂不支持该备份加密格式");
    }
    if kdf.salt.len() != SALT_LEN || cipher_header.nonce.len() != NONCE_LEN {
        return app_error("加密备份文件头无效");
    }

    let mut key = Zeroizing::new([0u8; KEY_LEN]);
    let params = Params::new(
        kdf.memory_kib,
        kdf.time_cost,
        kdf.parallelism,
        Some(KEY_LEN),
    )
    .context("failed to build argon2 params")?;
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    argon2
        .hash_password_into(password.as_bytes(), &kdf.salt, key.as_mut())
        .context("failed to derive backup key")?;

    let cipher =
        XChaCha20Poly1305::new_from_slice(key.as_ref()).context("failed to initialize cipher")?;
    let mut nonce = [0u8; NONCE_LEN];
    nonce.copy_from_slice(&cipher_header.nonce);
    let nonce = XNonce::from(nonce);
    cipher
        .decrypt_in_place(&nonce, b"", &mut ciphertext)
        .map_err(|_| AppError::Other(anyhow!("备份密码不正确或文件已损坏")))?;
    Ok(ciphertext)
}

pub(super) fn extract_payload_zip(payload: BackupPayload) -> Result<TempDir> {
    match payload {
        BackupPayload::Plain(reader) => extract_zip_reader(reader),
        BackupPayload::Decrypted(reader) => extract_zip_reader(reader),
    }
}

fn extract_zip_reader(reader: impl Read + Seek) -> Result<TempDir> {
    let temp = tempfile::tempdir().context("failed to create temporary import directory")?;
    let mut archive = ZipArchive::new(reader).context("failed to read backup zip payload")?;
    archive
        .extract(temp.path())
        .context("failed to extract backup payload")?;

    Ok(temp)
}

pub(super) fn validate_extracted_payload(root: &Path) -> Result<()> {
    if !root.join(MANIFEST_FILENAME).exists() {
        return app_error("备份文件缺少 manifest.json");
    }
    if !root.join(DB_ARCHIVE_DIR).join(DB_FILENAME).exists() {
        return app_error("备份文件缺少历史数据库");
    }
    if !root
        .join(CONFIG_ARCHIVE_DIR)
        .join(SETTINGS_FILENAME)
        .exists()
    {
        return app_error("备份文件缺少设置文件");
    }

    Ok(())
}

fn inspect_backup_reader<R: Read>(reader: &mut R) -> Result<BackupContainerMode> {
    let mut magic = [0u8; MAGIC.len()];
    let read = reader
        .read(&mut magic)
        .context("failed to read backup magic")?;
    if read >= MAGIC.len() && &magic == MAGIC {
        let header = read_container_header_after_magic(reader)?;
        return Ok(header.mode);
    }
    if read >= ZIP_MAGIC.len() && &magic[..ZIP_MAGIC.len()] == ZIP_MAGIC {
        return Ok(BackupContainerMode::Plain);
    }

    app_error("不是有效的 EcoPaste 备份文件")
}

fn read_container_header_after_magic<R: Read>(reader: &mut R) -> Result<ContainerHeader> {
    let mut len = [0u8; HEADER_LEN_BYTES];
    reader
        .read_exact(&mut len)
        .context("failed to read backup header length")?;
    let header_len = u32::from_le_bytes(len) as usize;
    if header_len == 0 || header_len > 64 * 1024 {
        return app_error("备份文件头无效");
    }

    let mut header = vec![0u8; header_len];
    reader
        .read_exact(&mut header)
        .context("failed to read backup header")?;
    let header: ContainerHeader =
        serde_json::from_slice(&header).context("failed to parse backup header")?;
    if header.format_version != FORMAT_VERSION {
        return app_error("暂不支持该备份格式版本");
    }

    Ok(header)
}

/// Removes WAL/SHM sidecar files for a closed SQLite database path.
pub(super) fn remove_sqlite_sidecars(db_path: &Path) -> Result<()> {
    for suffix in ["-wal", "-shm"] {
        let sidecar = sqlite_sidecar_path(db_path, suffix);
        if sidecar.exists() {
            fs::remove_file(&sidecar)
                .with_context(|| format!("failed to remove sqlite sidecar {sidecar:?}"))?;
        }
    }
    Ok(())
}

fn sqlite_sidecar_path(db_path: &Path, suffix: &str) -> PathBuf {
    PathBuf::from(format!("{}{suffix}", db_path.display()))
}

struct StorageRollbackSnapshot {
    db_moved: Vec<(PathBuf, PathBuf)>,
    resources_moved: Option<(PathBuf, PathBuf)>,
}

impl StorageRollbackSnapshot {
    /// Moves existing database files and resource directories to sibling rollback locations.
    fn capture(live_db: &Path, live_resources: &Path) -> Result<Self> {
        let token = uuid::Uuid::new_v4().simple().to_string();
        let mut db_moved = Vec::new();
        for source in [
            live_db.to_path_buf(),
            sqlite_sidecar_path(live_db, "-wal"),
            sqlite_sidecar_path(live_db, "-shm"),
        ] {
            if !source.exists() {
                continue;
            }
            let backup = PathBuf::from(format!("{}.rollback-{token}", source.display()));
            if let Err(error) = fs::rename(&source, &backup) {
                let partial = Self {
                    db_moved,
                    resources_moved: None,
                };
                if let Err(restore_error) = partial.restore_sync(live_db, live_resources) {
                    log::warn!(
                        "rollback after partial database snapshot failed: {restore_error:#}"
                    );
                }
                return Err(anyhow::Error::from(error)
                    .context(format!("failed to snapshot {source:?} before overwrite"))
                    .into());
            }
            db_moved.push((source, backup));
        }

        let resources_moved = if live_resources.exists() {
            let backup = PathBuf::from(format!("{}.rollback-{token}", live_resources.display()));
            if let Err(error) = fs::rename(live_resources, &backup) {
                let partial = Self {
                    db_moved,
                    resources_moved: None,
                };
                if let Err(restore_error) = partial.restore_sync(live_db, live_resources) {
                    log::warn!(
                        "rollback after resource snapshot failure failed: {restore_error:#}"
                    );
                }
                return Err(anyhow::Error::from(error)
                    .context(format!(
                        "failed to snapshot {live_resources:?} before overwrite"
                    ))
                    .into());
            }
            Some((live_resources.to_path_buf(), backup))
        } else {
            None
        };

        Ok(Self {
            db_moved,
            resources_moved,
        })
    }

    fn has_database_snapshot(&self) -> bool {
        !self.db_moved.is_empty()
    }

    /// Removes partial new targets and restores the captured live database and resources.
    fn restore_sync(self, live_db: &Path, live_resources: &Path) -> Result<()> {
        for target in [
            live_db.to_path_buf(),
            sqlite_sidecar_path(live_db, "-wal"),
            sqlite_sidecar_path(live_db, "-shm"),
        ] {
            if target.exists() {
                fs::remove_file(&target)
                    .with_context(|| format!("failed to clean partial database {target:?}"))?;
            }
        }
        if live_resources.exists() {
            fs::remove_dir_all(live_resources)
                .with_context(|| format!("failed to clean partial resources {live_resources:?}"))?;
        }
        for (original, backup) in self.db_moved {
            if backup.exists() {
                fs::rename(&backup, &original)
                    .with_context(|| format!("failed to restore database {original:?}"))?;
            }
        }
        if let Some((original, backup)) = self.resources_moved {
            if backup.exists() {
                fs::rename(&backup, &original)
                    .with_context(|| format!("failed to restore resources {original:?}"))?;
            }
        }
        Ok(())
    }

    /// Best-effort cleanup once the replacement database pool is active.
    fn discard(self) {
        for (_, backup) in self.db_moved {
            if backup.exists() {
                if let Err(error) = fs::remove_file(&backup) {
                    log::warn!("remove overwrite rollback file {backup:?} failed: {error}");
                }
            }
        }
        if let Some((_, backup)) = self.resources_moved {
            if backup.exists() {
                if let Err(error) = fs::remove_dir_all(&backup) {
                    log::warn!("remove overwrite rollback directory {backup:?} failed: {error}");
                }
            }
        }
    }
}

/// Atomically swaps live database and resources with staged data, rolling back on any failure.
pub(super) async fn execute_overwrite_storage_swap<F, Fut>(
    live_db: &Path,
    live_resources: &Path,
    staged_db: &Path,
    staged_resources: &Path,
    after_copy: F,
) -> crate::db::PoolReplacement
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<()>>,
{
    let snapshot = match StorageRollbackSnapshot::capture(live_db, live_resources) {
        Ok(snapshot) => snapshot,
        Err(error) => {
            let pool = crate::db::init_at(live_db).await.ok();
            return crate::db::PoolReplacement::RolledBack { pool, error };
        }
    };
    let had_live_db = snapshot.has_database_snapshot();

    let install = async {
        copy_file_to(staged_db, live_db)?;
        if staged_resources.exists() {
            copy_dir_all(staged_resources, live_resources)?;
        }
        remove_sync_staging_at(live_resources)?;
        after_copy().await?;
        crate::db::init_at(live_db).await
    }
    .await;

    match install {
        Ok(pool) => {
            snapshot.discard();
            crate::db::PoolReplacement::Replaced(pool)
        }
        Err(error) => {
            if let Err(restore_error) = snapshot.restore_sync(live_db, live_resources) {
                log::error!("restore backup overwrite snapshot failed: {restore_error:#}");
                return crate::db::PoolReplacement::RolledBack { pool: None, error };
            }
            let pool = if had_live_db {
                match crate::db::init_at(live_db).await {
                    Ok(pool) => Some(pool),
                    Err(reopen_error) => {
                        log::error!(
                            "reopen restored database after failed overwrite failed: {reopen_error:#}"
                        );
                        None
                    }
                }
            } else {
                None
            };
            crate::db::PoolReplacement::RolledBack { pool, error }
        }
    }
}

/// Removes transport-only ciphertext directories inside a resources directory.
fn remove_sync_staging_at(resources: &Path) -> Result<()> {
    for directory in [
        crate::sync::SYNC_STAGING_DIR,
        crate::sync::LEGACY_SYNC_BLOB_DIR,
    ] {
        let path = resources.join(directory);
        if path.exists() {
            fs::remove_dir_all(&path)
                .with_context(|| format!("failed to remove imported sync staging {path:?}"))?;
        }
    }
    Ok(())
}

pub(super) fn is_transport_only_resource_path(root: &Path, path: &Path) -> bool {
    let Some(directory) = path
        .strip_prefix(root)
        .ok()
        .and_then(|relative| relative.components().next())
        .and_then(|component| match component {
            std::path::Component::Normal(value) => value.to_str(),
            _ => None,
        })
    else {
        return false;
    };

    matches!(
        directory,
        crate::sync::SYNC_STAGING_DIR | crate::sync::LEGACY_SYNC_BLOB_DIR
    )
}

pub(super) fn read_json_file(path: &Path) -> Result<serde_json::Value> {
    let content = fs::read_to_string(path).with_context(|| format!("failed to read {path:?}"))?;
    Ok(serde_json::from_str(&content).with_context(|| format!("failed to parse {path:?}"))?)
}

fn copy_file_to(src: &Path, dst: &Path) -> Result<()> {
    let parent = dst
        .parent()
        .ok_or_else(|| anyhow!("target path has no parent"))?;
    fs::create_dir_all(parent).with_context(|| format!("failed to create {parent:?}"))?;
    fs::copy(src, dst).with_context(|| format!("failed to copy {src:?} to {dst:?}"))?;

    Ok(())
}

fn copy_dir_all(src: &Path, dst: &Path) -> Result<u64> {
    if !src.exists() {
        return Ok(0);
    }

    let mut copied = 0;
    for entry in WalkDir::new(src)
        .into_iter()
        .filter_entry(|entry| !is_transport_only_resource_path(src, entry.path()))
    {
        let entry = entry.with_context(|| format!("failed to traverse {src:?}"))?;
        let path = entry.path();
        let relative = path
            .strip_prefix(src)
            .with_context(|| format!("failed to strip {src:?} from {path:?}"))?;
        if relative.as_os_str().is_empty() {
            continue;
        }

        let target = dst.join(relative);
        if entry.file_type().is_dir() {
            fs::create_dir_all(&target)
                .with_context(|| format!("failed to create directory {target:?}"))?;
            continue;
        }

        copy_file_to(path, &target)?;
        copied += 1;
    }

    Ok(copied)
}

pub(super) fn copy_dir_missing(src: &Path, dst: &Path) -> Result<u64> {
    if !src.exists() {
        return Ok(0);
    }

    let mut copied = 0;
    for entry in WalkDir::new(src)
        .into_iter()
        .filter_entry(|entry| !is_transport_only_resource_path(src, entry.path()))
    {
        let entry = entry.with_context(|| format!("failed to traverse {src:?}"))?;
        let path = entry.path();
        if !entry.file_type().is_file() {
            continue;
        }

        let relative = path
            .strip_prefix(src)
            .with_context(|| format!("failed to strip {src:?} from {path:?}"))?;
        let target = dst.join(relative);
        if target.exists() {
            continue;
        }

        copy_file_to(path, &target)?;
        copied += 1;
    }

    Ok(copied)
}
