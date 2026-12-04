mod blob_meta;
mod cloud_blobs;
mod cursors;
mod dispatch;
mod inbound_store;
mod outbox;
mod queries;
mod recovery;

pub use blob_meta::*;
pub use cloud_blobs::*;
pub(super) use cursors::load_target_push_cursors;
pub use cursors::{record_cloud_accepted, record_lan_acks};
pub use dispatch::*;
pub use inbound_store::*;
pub use outbox::*;
pub use queries::*;
pub use recovery::*;

use anyhow::{Context, Result};
use chrono::Utc;
use sqlx::{Row, SqlitePool};

use super::{state_value, StoredBlob, StoredContentObject};
use crate::model::{FieldVersion, SyncedItemSnapshot, SNAPSHOT_VERSION};

pub(super) const BACKFILL_CONTROL_BATCH_LIMIT: u16 = 64;

#[derive(Debug, Clone)]
pub struct SyncItemBlobRow {
    pub blob_id: String,
    pub role: String,
    pub optional: bool,
    pub size: u64,
    pub original_size: u64,
    pub encrypted_path: String,
    pub source_path: Option<String>,
    pub source_is_directory: bool,
    pub stream_nonce: Option<Vec<u8>>,
    pub stream_commitment: bool,
    pub cloud_available: bool,
    pub local_available: bool,
}

impl SyncItemBlobRow {
    pub fn to_stored_blob(&self) -> StoredBlob {
        let encrypted_path = if !self.stream_commitment && self.encrypted_path.is_empty() {
            crate::manager::SYNC_STAGING_DIR.to_owned()
        } else {
            self.encrypted_path.clone()
        };
        StoredBlob {
            blob_id: self.blob_id.clone(),
            encrypted_path,
            size: self.size,
            source_path: self.source_path.clone(),
            source_is_directory: self.source_is_directory,
            stream_nonce: self.stream_nonce.clone(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct PendingCloudBlobUpload {
    pub sync_key: String,
    pub item_id: Option<String>,
    pub kind: String,
    pub history_backfill: bool,
    pub manual_share: bool,
    pub payload_updated_at_ms: i64,
    pub blobs: Vec<SyncItemBlobRow>,
}

#[derive(Debug, Clone)]
pub struct PendingOutboundBatch {
    pub writes: Vec<ecopaste_sync_protocol::SyncItemWrite>,
    pub has_more: bool,
}

#[derive(Debug, Clone)]
pub struct StoredSyncItemMeta {
    pub sync_key: String,
    pub item_key: Option<String>,
    pub item_id: Option<String>,
    pub content_identity: Option<String>,
    pub deleted: bool,
    pub protected: bool,
    pub content_version: FieldVersion,
    pub presence_version: FieldVersion,
    pub favorite_version: FieldVersion,
    pub pinned_version: FieldVersion,
    pub note_version: FieldVersion,
    pub is_present: bool,
    pub is_favorite: bool,
    pub is_pinned: bool,
    pub note: Option<String>,
    pub payload_updated_at_ms: i64,
    pub prep_state: String,
    pub nonce: Option<Vec<u8>>,
    pub ciphertext: Option<Vec<u8>>,
    pub local_state: String,
    pub remote_file_state: Option<String>,
    pub needs_blob_pull: bool,
}

pub async fn lock_transfer_item(pool: &SqlitePool, task_id: &str, item_id: &str) -> Result<()> {
    let now = Utc::now();
    sqlx::query(
        r#"
        INSERT INTO sync_active_transfers (task_id, item_id, created_at, updated_at)
        VALUES (?, ?, ?, ?)
        ON CONFLICT(task_id) DO UPDATE SET item_id = excluded.item_id, updated_at = excluded.updated_at
        "#,
    )
    .bind(task_id)
    .bind(item_id)
    .bind(now)
    .bind(now)
    .execute(pool)
    .await
    .context("lock active sync transfer item")?;
    Ok(())
}

pub async fn unlock_transfer_item(pool: &SqlitePool, task_id: &str) -> Result<()> {
    sqlx::query("DELETE FROM sync_active_transfers WHERE task_id = ?")
        .bind(task_id)
        .execute(pool)
        .await
        .context("unlock active sync transfer item")?;
    Ok(())
}

pub async fn clear_stale_transfer_locks(pool: &SqlitePool) -> Result<()> {
    sqlx::query("DELETE FROM sync_active_transfers")
        .execute(pool)
        .await
        .context("clear stale sync transfer locks")?;
    Ok(())
}

pub async fn current_origin_sequence(pool: &SqlitePool) -> Result<Option<u64>> {
    state_value(pool, "origin_sequence")
        .await?
        .map(|value| value.parse().context("invalid sync origin sequence"))
        .transpose()
}

pub async fn reusable_content_object(
    pool: &SqlitePool,
    group_id: &str,
    plaintext_hash: &str,
) -> Result<Option<StoredContentObject>> {
    let row = sqlx::query(
        r#"
        SELECT plaintext_hash, blob_id, stream_nonce, original_size, encrypted_size
        FROM sync_content_objects
        WHERE group_id = ? AND plaintext_hash = ?
        "#,
    )
    .bind(group_id)
    .bind(plaintext_hash)
    .fetch_optional(pool)
    .await
    .context("read reusable sync content object")?;
    let Some(row) = row else {
        return Ok(None);
    };
    Ok(Some(StoredContentObject {
        plaintext_hash: row.try_get("plaintext_hash")?,
        blob_id: row.try_get("blob_id")?,
        stream_nonce: row.try_get("stream_nonce")?,
        original_size: u64::try_from(row.try_get::<i64, _>("original_size")?)
            .context("negative content object original size")?,
        encrypted_size: u64::try_from(row.try_get::<i64, _>("encrypted_size")?)
            .context("negative content object encrypted size")?,
    }))
}

/// Builds a compact `SyncedItemSnapshot` from a `StoredSyncItemMeta` row (for tombstones or fallback).
pub fn snapshot_from_meta(meta: &StoredSyncItemMeta, local_device_id: &str) -> SyncedItemSnapshot {
    let resolve = |version: &FieldVersion| {
        if version.seq > 0 && version.device_id.is_empty() {
            FieldVersion::new(version.seq, local_device_id)
        } else {
            version.clone()
        }
    };
    SyncedItemSnapshot {
        version: SNAPSHOT_VERSION,
        sync_key: meta.sync_key.clone(),
        content_version: resolve(&meta.content_version),
        presence_version: resolve(&meta.presence_version),
        favorite_version: resolve(&meta.favorite_version),
        pinned_version: resolve(&meta.pinned_version),
        note_version: resolve(&meta.note_version),
        is_present: meta.is_present,
        is_favorite: meta.is_favorite,
        is_pinned: meta.is_pinned,
        note: meta.note.clone(),
        item: None,
        blobs: Vec::new(),
        source_app: None,
        content_identity: meta.content_identity.clone(),
    }
}
