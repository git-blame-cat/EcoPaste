use std::collections::HashMap;

use anyhow::{Context, Result};
use chrono::Utc;
use sqlx::{Row, SqlitePool};

use super::SyncItemBlobRow;
use crate::{model::StoredBlob, repository::ExternalDownloadTarget};

pub async fn load_item_blobs(pool: &SqlitePool, sync_key: &str) -> Result<Vec<SyncItemBlobRow>> {
    let rows = sqlx::query(
        r#"
        SELECT sync_key, blob_id, role, optional, size, original_size,
               encrypted_path, source_path, source_is_directory, stream_nonce,
               stream_commitment, cloud_available, local_available
        FROM sync_item_blobs
        WHERE sync_key = ?
        ORDER BY optional ASC, blob_id ASC
        "#,
    )
    .bind(sync_key)
    .fetch_all(pool)
    .await
    .context("load sync item blobs")?;
    rows.into_iter()
        .map(|row| {
            Ok(SyncItemBlobRow {
                blob_id: row.try_get("blob_id")?,
                role: row.try_get("role")?,
                optional: row.try_get("optional")?,
                size: u64::try_from(row.try_get::<i64, _>("size")?).unwrap_or(0),
                original_size: u64::try_from(row.try_get::<i64, _>("original_size")?).unwrap_or(0),
                encrypted_path: row.try_get("encrypted_path")?,
                source_path: row.try_get("source_path")?,
                source_is_directory: row.try_get("source_is_directory")?,
                stream_nonce: row.try_get("stream_nonce")?,
                stream_commitment: row.try_get("stream_commitment")?,
                cloud_available: row.try_get("cloud_available")?,
                local_available: row.try_get("local_available")?,
            })
        })
        .collect()
}

pub async fn outgoing_blob(
    pool: &SqlitePool,
    blob_id: &str,
    preferred_sync_key: Option<&str>,
) -> Result<Option<(Option<String>, StoredBlob)>> {
    let row = sqlx::query(
        r#"
        SELECT b.sync_key, b.blob_id, b.encrypted_path, b.size, b.source_path,
               b.source_is_directory, b.stream_nonce, b.stream_commitment
        FROM sync_item_blobs b
        JOIN sync_items s ON s.sync_key = b.sync_key
        WHERE b.blob_id = ? AND b.local_available = 1
        ORDER BY s.deleted ASC,
                 CASE WHEN ? IS NOT NULL AND s.sync_key = ? THEN 0 ELSE 1 END ASC,
                 CASE WHEN b.encrypted_path <> '' THEN 0 ELSE 1 END ASC,
                 s.payload_updated_at_ms DESC,
                 s.history_backfill ASC,
                 s.updated_at DESC,
                 s.local_seq DESC
        LIMIT 1
        "#,
    )
    .bind(blob_id)
    .bind(preferred_sync_key)
    .bind(preferred_sync_key)
    .fetch_optional(pool)
    .await
    .context("lookup outgoing sync item blob")?;
    if let Some(row) = row {
        let sync_key: String = row.try_get("sync_key")?;
        let raw_encrypted_path: String = row.try_get("encrypted_path")?;
        let stream_commitment: bool = row.try_get("stream_commitment")?;
        let encrypted_path = if !stream_commitment && raw_encrypted_path.is_empty() {
            crate::manager::SYNC_STAGING_DIR.to_owned()
        } else {
            raw_encrypted_path
        };
        return Ok(Some((
            Some(sync_key),
            StoredBlob {
                blob_id: row.try_get("blob_id")?,
                encrypted_path,
                size: u64::try_from(row.try_get::<i64, _>("size")?).unwrap_or(0),
                source_path: row.try_get("source_path")?,
                source_is_directory: row.try_get("source_is_directory")?,
                stream_nonce: row.try_get("stream_nonce")?,
            },
        )));
    }
    let icon_row = sqlx::query(
        r#"
        SELECT blob_id, encrypted_path, size, source_path, stream_nonce
        FROM sync_source_icon_uploads
        WHERE blob_id = ?
        LIMIT 1
        "#,
    )
    .bind(blob_id)
    .fetch_optional(pool)
    .await
    .context("lookup outgoing source icon blob")?;
    let Some(row) = icon_row else {
        return Ok(None);
    };
    let raw_encrypted_path: String = row.try_get("encrypted_path")?;
    let encrypted_path = if raw_encrypted_path.is_empty() {
        crate::manager::SYNC_STAGING_DIR.to_owned()
    } else {
        raw_encrypted_path
    };
    Ok(Some((
        None,
        StoredBlob {
            blob_id: row.try_get("blob_id")?,
            encrypted_path,
            size: u64::try_from(row.try_get::<i64, _>("size")?).unwrap_or(0),
            source_path: row.try_get("source_path")?,
            source_is_directory: false,
            stream_nonce: row.try_get("stream_nonce")?,
        },
    )))
}

pub async fn mark_blob_local_unavailable(
    pool: &SqlitePool,
    sync_key: &str,
    blob_id: &str,
) -> Result<()> {
    sqlx::query(
        "UPDATE sync_item_blobs SET local_available = 0, updated_at = ? \
         WHERE sync_key = ? AND blob_id = ?",
    )
    .bind(Utc::now())
    .bind(sync_key)
    .bind(blob_id)
    .execute(pool)
    .await
    .context("mark sync item blob local_available = 0")?;
    Ok(())
}

pub async fn item_id_for_blob(
    pool: &SqlitePool,
    blob_id: &str,
    item_sync_key: Option<&str>,
) -> Result<Option<(String, String)>> {
    let row: Option<(String, String)> = sqlx::query_as(
        r#"
        SELECT s.sync_key, s.item_id
        FROM sync_item_blobs b
        JOIN sync_items s ON s.sync_key = b.sync_key
        WHERE b.blob_id = ? AND b.optional = 0 AND s.item_id IS NOT NULL AND s.deleted = 0
        ORDER BY CASE WHEN ? IS NOT NULL AND s.sync_key = ? THEN 0 ELSE 1 END ASC,
                 s.payload_updated_at_ms DESC, s.history_backfill ASC, s.updated_at DESC, s.local_seq DESC
        LIMIT 1
        "#,
    )
    .bind(blob_id)
    .bind(item_sync_key)
    .bind(item_sync_key)
    .fetch_optional(pool)
    .await
    .context("find item_id for outgoing blob")?;
    Ok(row)
}

pub async fn update_blob_local_source(
    pool: &SqlitePool,
    sync_key: &str,
    blob_id: &str,
    encrypted_path: &str,
    source_path: Option<&str>,
    source_is_directory: bool,
    stream_nonce: Option<&[u8]>,
) -> Result<()> {
    sqlx::query(
        r#"
        UPDATE sync_item_blobs
        SET encrypted_path = ?, source_path = ?, source_is_directory = ?,
            stream_nonce = COALESCE(?, stream_nonce), local_available = 1, updated_at = ?
        WHERE sync_key = ? AND blob_id = ?
        "#,
    )
    .bind(encrypted_path)
    .bind(source_path)
    .bind(source_is_directory)
    .bind(stream_nonce)
    .bind(Utc::now())
    .bind(sync_key)
    .bind(blob_id)
    .execute(pool)
    .await
    .context("update local sync item blob source")?;
    Ok(())
}

pub struct DownloadedBlobBinding {
    pub blob_id: String,
    pub plaintext_hash: String,
    pub stream_nonce: Vec<u8>,
    pub original_size: u64,
    pub encrypted_size: u64,
    pub source_path: String,
}

pub async fn record_external_download_session(
    pool: &SqlitePool,
    sync_key: &str,
    targets: &[ExternalDownloadTarget],
) -> Result<()> {
    let json = serde_json::to_string(targets).context("encode external download targets")?;
    sqlx::query(
        r#"
        UPDATE sync_items
        SET local_state = 'external',
            external_destinations_json = ?,
            updated_at = ?
        WHERE sync_key = ?
        "#,
    )
    .bind(json)
    .bind(Utc::now())
    .bind(sync_key)
    .execute(pool)
    .await
    .context("record external download session")?;
    Ok(())
}

/// Preserves original blob identity and stream nonce for downloaded external files so a later
/// Cloud share reuses the existing `blob_id` (allowing instant Hub deduplication) instead of
/// minting a new random blob and re-uploading the full file.
pub async fn record_downloaded_external_blobs(
    pool: &SqlitePool,
    group_id: &str,
    sync_key: &str,
    bindings: &[DownloadedBlobBinding],
) -> Result<()> {
    if bindings.is_empty() {
        return Ok(());
    }
    let mut transaction = pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .context("begin recording downloaded external blobs")?;
    let now = Utc::now();
    for binding in bindings {
        sqlx::query(
            r#"
            INSERT INTO sync_content_objects (
                group_id, plaintext_hash, blob_id, stream_nonce,
                original_size, encrypted_size, created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(group_id, plaintext_hash) DO NOTHING
            "#,
        )
        .bind(group_id)
        .bind(&binding.plaintext_hash)
        .bind(&binding.blob_id)
        .bind(&binding.stream_nonce)
        .bind(i64::try_from(binding.original_size).unwrap_or(i64::MAX))
        .bind(i64::try_from(binding.encrypted_size).unwrap_or(i64::MAX))
        .bind(now)
        .bind(now)
        .execute(&mut *transaction)
        .await
        .context("record downloaded sync content object")?;

        sqlx::query(
            r#"
            UPDATE sync_item_blobs
            SET local_available = 1,
                source_path = ?,
                stream_nonce = COALESCE(stream_nonce, ?),
                updated_at = ?
            WHERE sync_key = ? AND blob_id = ?
            "#,
        )
        .bind(&binding.source_path)
        .bind(&binding.stream_nonce)
        .bind(now)
        .bind(sync_key)
        .bind(&binding.blob_id)
        .execute(&mut *transaction)
        .await
        .context("bind downloaded external source to sync_item_blobs")?;
    }
    transaction
        .commit()
        .await
        .context("commit downloaded external blob bindings")?;
    Ok(())
}

pub async fn is_latest_clipboard_item(pool: &SqlitePool, item_id: &str) -> Result<bool> {
    let latest_id: Option<String> = sqlx::query_scalar(
        "SELECT id FROM clipboard_items ORDER BY updated_at DESC, created_at DESC, id ASC LIMIT 1",
    )
    .fetch_optional(pool)
    .await
    .context("find latest clipboard item")?;
    Ok(latest_id.as_deref() == Some(item_id))
}

pub async fn enqueue_source_icon_uploads(
    pool: &SqlitePool,
    group_id: &str,
    blobs: &[StoredBlob],
) -> Result<()> {
    if blobs.is_empty() {
        return Ok(());
    }
    let now = Utc::now();
    for blob in blobs {
        sqlx::query(
            r#"
            INSERT INTO sync_source_icon_uploads (
                group_id, blob_id, encrypted_path, size, source_path, stream_nonce,
                created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(group_id, blob_id) DO UPDATE SET
                encrypted_path = excluded.encrypted_path,
                size = excluded.size,
                source_path = COALESCE(excluded.source_path, sync_source_icon_uploads.source_path),
                stream_nonce = COALESCE(excluded.stream_nonce, sync_source_icon_uploads.stream_nonce),
                updated_at = excluded.updated_at
            "#,
        )
        .bind(group_id)
        .bind(&blob.blob_id)
        .bind(&blob.encrypted_path)
        .bind(i64::try_from(blob.size).unwrap_or(i64::MAX))
        .bind(blob.source_path.as_deref())
        .bind(blob.stream_nonce.as_deref())
        .bind(now)
        .bind(now)
        .execute(pool)
        .await
        .context("enqueue source icon upload")?;
    }
    Ok(())
}

pub async fn pending_source_icon_uploads(
    pool: &SqlitePool,
    group_id: &str,
    limit: u16,
) -> Result<Vec<StoredBlob>> {
    let rows = sqlx::query(
        r#"
        SELECT blob_id, encrypted_path, size, source_path, stream_nonce
        FROM sync_source_icon_uploads
        WHERE group_id = ?
        ORDER BY created_at ASC
        LIMIT ?
        "#,
    )
    .bind(group_id)
    .bind(i64::from(limit.max(1)))
    .fetch_all(pool)
    .await
    .context("list pending source icon uploads")?;
    rows.into_iter()
        .map(|row| {
            Ok(StoredBlob {
                blob_id: row.try_get("blob_id")?,
                encrypted_path: row.try_get("encrypted_path")?,
                size: u64::try_from(row.try_get::<i64, _>("size")?).unwrap_or(0),
                source_path: row.try_get("source_path")?,
                source_is_directory: false,
                stream_nonce: row.try_get("stream_nonce")?,
            })
        })
        .collect()
}

pub async fn complete_source_icon_uploads(
    pool: &SqlitePool,
    group_id: &str,
    blob_ids: &[String],
) -> Result<()> {
    if blob_ids.is_empty() {
        return Ok(());
    }
    let mut query =
        sqlx::QueryBuilder::new("DELETE FROM sync_source_icon_uploads WHERE group_id = ");
    query.push_bind(group_id).push(" AND blob_id IN (");
    let mut separated = query.separated(", ");
    for blob_id in blob_ids {
        separated.push_bind(blob_id);
    }
    query.push(")");
    query
        .build()
        .execute(pool)
        .await
        .context("complete source icon uploads")?;
    Ok(())
}

pub(super) async fn load_blob_ids_map(
    pool: &SqlitePool,
    sync_keys: &[String],
) -> Result<HashMap<String, (Vec<String>, Vec<String>)>> {
    if sync_keys.is_empty() {
        return Ok(HashMap::new());
    }
    let mut query = sqlx::QueryBuilder::new(
        "SELECT sync_key, blob_id, optional FROM sync_item_blobs WHERE sync_key IN (",
    );
    let mut separated = query.separated(", ");
    for sync_key in sync_keys {
        separated.push_bind(sync_key);
    }
    query.push(") ORDER BY sync_key, blob_id");
    let rows = query
        .build()
        .fetch_all(pool)
        .await
        .context("load sync item blob ids")?;
    let mut map: HashMap<String, (Vec<String>, Vec<String>)> = HashMap::new();
    for row in rows {
        let sync_key: String = row.try_get("sync_key")?;
        let blob_id: String = row.try_get("blob_id")?;
        let optional: bool = row.try_get("optional")?;
        let entry = map.entry(sync_key).or_default();
        if optional {
            entry.1.push(blob_id);
        } else {
            entry.0.push(blob_id);
        }
    }
    Ok(map)
}

pub(super) type LanBlobLists = (Vec<String>, Vec<String>, Vec<String>);

pub(super) async fn load_lan_available_blobs_map(
    pool: &SqlitePool,
    sync_keys: &[String],
) -> Result<HashMap<String, LanBlobLists>> {
    if sync_keys.is_empty() {
        return Ok(HashMap::new());
    }
    let mut query = sqlx::QueryBuilder::new(
        "SELECT sync_key, blob_id, optional, local_available FROM sync_item_blobs WHERE sync_key IN (",
    );
    let mut separated = query.separated(", ");
    for sync_key in sync_keys {
        separated.push_bind(sync_key);
    }
    query.push(") ORDER BY sync_key, blob_id");
    let rows = query
        .build()
        .fetch_all(pool)
        .await
        .context("load LAN available sync item blob ids")?;
    let mut map: HashMap<String, LanBlobLists> = HashMap::new();
    for row in rows {
        let sync_key: String = row.try_get("sync_key")?;
        let blob_id: String = row.try_get("blob_id")?;
        let optional: bool = row.try_get("optional")?;
        let local_available: bool = row.try_get("local_available")?;
        let entry = map.entry(sync_key).or_default();
        if optional {
            entry.1.push(blob_id.clone());
        } else {
            entry.0.push(blob_id.clone());
        }
        if local_available {
            entry.2.push(blob_id);
        }
    }
    Ok(map)
}

/// Metadata needed to track passive LAN blob transfers (`GetBlob`) in the transfer center.
#[derive(Debug, Clone)]
pub struct BlobServeInfo {
    pub sync_key: String,
    pub item_id: String,
    pub kind: String,
    pub history_backfill: bool,
    pub manual_share: bool,
    pub payload_updated_at_ms: i64,
    pub single_file_name: Option<String>,
}

/// Resolves card identity and transfer tracking attributes for an outgoing `GetBlob`.
pub async fn blob_serve_info(
    pool: &SqlitePool,
    blob_id: &str,
    item_sync_key: Option<&str>,
) -> Result<Option<BlobServeInfo>> {
    let row = sqlx::query(
        r#"
        SELECT s.sync_key, s.item_id, s.kind, s.history_backfill, s.manual_share,
               s.payload_updated_at_ms, c.content
        FROM sync_item_blobs b
        JOIN sync_items s ON s.sync_key = b.sync_key
        LEFT JOIN clipboard_items c ON c.id = s.item_id
        WHERE b.blob_id = ? AND b.optional = 0 AND s.item_id IS NOT NULL AND s.deleted = 0
        ORDER BY CASE WHEN ? IS NOT NULL AND s.sync_key = ? THEN 0 ELSE 1 END ASC,
                 s.payload_updated_at_ms DESC, s.history_backfill ASC, s.updated_at DESC, s.local_seq DESC
        LIMIT 1
        "#,
    )
    .bind(blob_id)
    .bind(item_sync_key)
    .bind(item_sync_key)
    .fetch_optional(pool)
    .await
    .context("find clipboard item info for outgoing blob")?;
    let Some(row) = row else {
        return Ok(None);
    };
    let sync_key: String = row.try_get("sync_key")?;
    let item_id: String = row.try_get("item_id")?;
    let kind: String = row.try_get("kind")?;
    let history_backfill: bool = row.try_get("history_backfill")?;
    let manual_share: bool = row.try_get("manual_share")?;
    let payload_updated_at_ms: i64 = row.try_get("payload_updated_at_ms")?;
    let content: Option<String> = row.try_get("content")?;
    let single_file_name = if kind == "files" {
        let lines = content
            .as_deref()
            .unwrap_or("")
            .lines()
            .filter(|line| !line.trim().is_empty())
            .collect::<Vec<_>>();
        if lines.len() == 1 {
            std::path::Path::new(lines[0])
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
        } else {
            None
        }
    } else {
        None
    };
    Ok(Some(BlobServeInfo {
        sync_key,
        item_id,
        kind,
        history_backfill,
        manual_share,
        payload_updated_at_ms,
        single_file_name,
    }))
}
