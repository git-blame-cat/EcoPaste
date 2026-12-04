//! 历史备份导出与导入的数据类型和容器常量。

use std::fs::File;
use std::io::{BufReader, Cursor};
use std::path::PathBuf;

use anyhow::anyhow;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::core::{AppError, Result};

pub const BACKUP_EXTENSION: &str = "ecopastebak";
pub use crate::core::events::BACKUP_RECEIVED as BACKUP_RECEIVED_EVENT;

pub(super) const MAGIC: &[u8; 12] = b"ECOPASTEBAK1";
pub(super) const ZIP_MAGIC: &[u8; 2] = b"PK";
pub(super) const HEADER_LEN_BYTES: usize = 4;
pub(super) const FORMAT_VERSION: u16 = 1;
pub(super) const ARGON2_MEMORY_KIB: u32 = 64 * 1024;
pub(super) const ARGON2_TIME_COST: u32 = 3;
pub(super) const ARGON2_PARALLELISM: u32 = 1;
pub(super) const SALT_LEN: usize = 16;
pub(super) const NONCE_LEN: usize = 24;
pub(super) const KEY_LEN: usize = 32;
pub(super) const SETTINGS_FILENAME: &str = "settings.json";
pub(super) const DB_FILENAME: &str = "clipboard.db";
pub(super) const DB_ARCHIVE_DIR: &str = "db";
pub(super) const RESOURCES_ARCHIVE_DIR: &str = "resources";
pub(super) const CONFIG_ARCHIVE_DIR: &str = "config";
pub(super) const MANIFEST_FILENAME: &str = "manifest.json";

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportHistoryBackupOptions {
    pub mode: BackupExportMode,
    pub password: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportHistoryBackupInput {
    pub path: String,
    pub password: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportHistoryBackupOptions {
    pub strategy: BackupImportStrategy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BackupImportStrategy {
    Merge,
    Overwrite,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BackupExportMode {
    Encrypted,
    Plain,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportHistoryBackupResult {
    pub path: String,
    pub total_bytes: u64,
    pub item_count: i64,
    pub text_count: i64,
    pub image_count: i64,
    pub files_count: i64,
    pub resource_bytes: u64,
    pub exported_at: DateTime<Utc>,
    pub mode: BackupExportMode,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportHistoryBackupResult {
    pub strategy: BackupImportStrategy,
    pub imported_items: u64,
    pub skipped_items: u64,
    pub imported_resources: u64,
    pub imported_settings: bool,
    pub requires_restart: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupReceivedPayload {
    pub path: String,
    pub source: BackupReceiveSource,
    pub mode: BackupContainerMode,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum BackupReceiveSource {
    OpenFile,
    DragDrop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BackupContainerMode {
    Encrypted,
    Plain,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ContainerHeader {
    pub format_version: u16,
    pub mode: BackupContainerMode,
    pub kdf: Option<KdfHeader>,
    pub cipher: Option<CipherHeader>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct KdfHeader {
    pub algorithm: String,
    pub memory_kib: u32,
    pub time_cost: u32,
    pub parallelism: u32,
    pub salt: Vec<u8>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CipherHeader {
    pub algorithm: String,
    pub nonce: Vec<u8>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct BackupManifest {
    pub format_version: u16,
    pub app_name: String,
    pub app_version: String,
    pub exported_at: DateTime<Utc>,
    pub platform: String,
    pub encryption: ManifestEncryption,
    pub item_count: i64,
    pub text_count: i64,
    pub image_count: i64,
    pub files_count: i64,
    pub resource_bytes: u64,
    pub shared_files_root: String,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct BackupResourcePaths {
    pub shared_files_root: Option<String>,
    pub sync_files_root: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum ManifestEncryption {
    None,
    Password,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct BackupCounts {
    pub item_count: i64,
    pub text_count: i64,
    pub image_count: i64,
    pub files_count: i64,
}

#[derive(Debug, Clone)]
pub(super) struct BackupSourcePaths {
    pub db_path: PathBuf,
    pub resources_dir: PathBuf,
    pub settings_path: PathBuf,
}

pub(super) struct EncryptedPayload {
    pub header: ContainerHeader,
    pub ciphertext: Vec<u8>,
}

pub(super) enum BackupPayload {
    Plain(BufReader<File>),
    Decrypted(Cursor<Vec<u8>>),
}

pub(super) struct MergeOutcome {
    pub imported_items: u64,
    pub skipped_items: u64,
}

#[derive(sqlx::FromRow)]
pub(super) struct BackupItemRow {
    pub id: String,
    pub kind: String,
    pub sub_kind: Option<String>,
    pub group_id: Option<String>,
    pub source_app_id: Option<String>,
    #[sqlx(default)]
    pub source_device_id: Option<String>,
    #[sqlx(default)]
    pub source_device_name: Option<String>,
    #[sqlx(default)]
    pub source_revision: Option<String>,
    #[sqlx(default)]
    pub source_updated_at: Option<DateTime<Utc>>,
    pub content: String,
    pub content_hash: String,
    pub sync_key: String,
    pub search_text: Option<String>,
    pub summary: Option<String>,
    pub file_types: Option<String>,
    pub size: Option<i64>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub use_count: i64,
    pub is_favorite: bool,
    pub is_pinned: bool,
    pub is_sensitive: bool,
    pub platform: String,
    pub note: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub remote_item_id: Option<String>,
}

pub(super) fn app_error<T>(message: impl Into<String>) -> Result<T> {
    Err(AppError::Other(anyhow!(message.into())))
}
