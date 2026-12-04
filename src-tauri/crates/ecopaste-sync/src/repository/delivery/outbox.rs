use std::collections::HashSet;

use anyhow::{Context, Result};
use chrono::Utc;
use sqlx::{Row, SqliteConnection, SqlitePool};

use super::{cursors::rewind_push_cursors_on, StoredSyncItemMeta, SyncItemBlobRow};
use crate::model::{FieldVersion, StoredContentObject, SyncedItemSnapshot};

pub(super) async fn upsert_item_payload_on(
    connection: &mut SqliteConnection,
    sync_key: &str,
    nonce: &[u8],
    ciphertext: &[u8],
    now: chrono::DateTime<Utc>,
) -> Result<()> {
    sqlx::query(
        r#"
        INSERT INTO sync_item_payloads (sync_key, nonce, ciphertext, created_at, updated_at)
        VALUES (?, ?, ?, ?, ?)
        ON CONFLICT(sync_key) DO UPDATE SET
            nonce = excluded.nonce,
            ciphertext = excluded.ciphertext,
            updated_at = excluded.updated_at
        "#,
    )
    .bind(sync_key)
    .bind(nonce)
    .bind(ciphertext)
    .bind(now)
    .bind(now)
    .execute(&mut *connection)
    .await
    .context("upsert encrypted sync item payload")?;
    Ok(())
}

/// Loads one `sync_items` row with full CRDT version vectors and optional encrypted payload.
pub async fn load_sync_item_meta(
    pool: &SqlitePool,
    sync_key: &str,
) -> Result<Option<StoredSyncItemMeta>> {
    let row = sqlx::query(
        r#"
        SELECT s.sync_key, s.item_key, s.item_id, s.origin, s.source_revision,
               s.content_identity, s.kind, s.is_sensitive, s.deleted, s.protected,
               s.content_seq, s.content_device_id, s.presence_seq, s.presence_device_id,
               s.favorite_seq, s.favorite_device_id, s.pinned_seq, s.pinned_device_id,
               s.note_seq, s.note_device_id, s.is_present, s.is_favorite, s.is_pinned, s.note,
               s.local_seq, s.hub_rev, s.payload_updated_at_ms, s.prep_state, s.history_backfill,
               s.manual_share, p.nonce, p.ciphertext, s.local_state, s.remote_file_state,
               s.needs_blob_pull
        FROM sync_items s
        LEFT JOIN sync_item_payloads p ON p.sync_key = s.sync_key
        WHERE s.sync_key = ?
        "#,
    )
    .bind(sync_key)
    .fetch_optional(pool)
    .await
    .context("load sync_items metadata")?;
    row.map(meta_from_row).transpose()
}

pub async fn load_sync_item_meta_by_item_key(
    pool: &SqlitePool,
    item_key: &str,
) -> Result<Option<StoredSyncItemMeta>> {
    let row = sqlx::query(
        r#"
        SELECT s.sync_key, s.item_key, s.item_id, s.origin, s.source_revision,
               s.content_identity, s.kind, s.is_sensitive, s.deleted, s.protected,
               s.content_seq, s.content_device_id, s.presence_seq, s.presence_device_id,
               s.favorite_seq, s.favorite_device_id, s.pinned_seq, s.pinned_device_id,
               s.note_seq, s.note_device_id, s.is_present, s.is_favorite, s.is_pinned, s.note,
               s.local_seq, s.hub_rev, s.payload_updated_at_ms, s.prep_state, s.history_backfill,
               s.manual_share, p.nonce, p.ciphertext, s.local_state, s.remote_file_state,
               s.needs_blob_pull
        FROM sync_items s
        LEFT JOIN sync_item_payloads p ON p.sync_key = s.sync_key
        WHERE s.item_key = ?
        "#,
    )
    .bind(item_key)
    .fetch_optional(pool)
    .await
    .context("load sync_items metadata by item_key")?;
    row.map(meta_from_row).transpose()
}

pub async fn load_sync_item_meta_by_item_id(
    pool: &SqlitePool,
    item_id: &str,
) -> Result<Option<StoredSyncItemMeta>> {
    let row = sqlx::query(
        r#"
        SELECT s.sync_key, s.item_key, s.item_id, s.origin, s.source_revision,
               s.content_identity, s.kind, s.is_sensitive, s.deleted, s.protected,
               s.content_seq, s.content_device_id, s.presence_seq, s.presence_device_id,
               s.favorite_seq, s.favorite_device_id, s.pinned_seq, s.pinned_device_id,
               s.note_seq, s.note_device_id, s.is_present, s.is_favorite, s.is_pinned, s.note,
               s.local_seq, s.hub_rev, s.payload_updated_at_ms, s.prep_state, s.history_backfill,
               s.manual_share, p.nonce, p.ciphertext, s.local_state, s.remote_file_state,
               s.needs_blob_pull
        FROM sync_items s
        LEFT JOIN sync_item_payloads p ON p.sync_key = s.sync_key
        WHERE s.item_id = ?
        "#,
    )
    .bind(item_id)
    .fetch_optional(pool)
    .await
    .context("load sync_items metadata by item_id")?;
    row.map(meta_from_row).transpose()
}

pub(super) fn meta_from_row(row: sqlx::sqlite::SqliteRow) -> Result<StoredSyncItemMeta> {
    Ok(StoredSyncItemMeta {
        sync_key: row.try_get("sync_key")?,
        item_key: row.try_get("item_key")?,
        item_id: row.try_get("item_id")?,
        content_identity: row.try_get("content_identity")?,
        deleted: row.try_get("deleted")?,
        protected: row.try_get("protected")?,
        content_version: FieldVersion::new(
            u64::try_from(row.try_get::<i64, _>("content_seq")?).unwrap_or(0),
            row.try_get::<String, _>("content_device_id")?,
        ),
        presence_version: FieldVersion::new(
            u64::try_from(row.try_get::<i64, _>("presence_seq")?).unwrap_or(0),
            row.try_get::<String, _>("presence_device_id")?,
        ),
        favorite_version: FieldVersion::new(
            u64::try_from(row.try_get::<i64, _>("favorite_seq")?).unwrap_or(0),
            row.try_get::<String, _>("favorite_device_id")?,
        ),
        pinned_version: FieldVersion::new(
            u64::try_from(row.try_get::<i64, _>("pinned_seq")?).unwrap_or(0),
            row.try_get::<String, _>("pinned_device_id")?,
        ),
        note_version: FieldVersion::new(
            u64::try_from(row.try_get::<i64, _>("note_seq")?).unwrap_or(0),
            row.try_get::<String, _>("note_device_id")?,
        ),
        is_present: row.try_get("is_present")?,
        is_favorite: row.try_get("is_favorite")?,
        is_pinned: row.try_get("is_pinned")?,
        note: row.try_get("note")?,
        payload_updated_at_ms: row.try_get("payload_updated_at_ms")?,
        prep_state: row.try_get("prep_state")?,
        nonce: row.try_get("nonce")?,
        ciphertext: row.try_get("ciphertext")?,
        local_state: row.try_get("local_state")?,
        remote_file_state: row.try_get("remote_file_state")?,
        needs_blob_pull: row.try_get("needs_blob_pull")?,
    })
}

/// Parameters for atomically committing one encrypted per-item snapshot to `sync_items`.
pub struct PreparedItemCommit<'a> {
    pub sync_key: &'a str,
    pub item_key: &'a str,
    pub item_id: Option<&'a str>,
    pub expected_local_seq: i64,
    pub updated_by_device_id: &'a str,
    pub content_identity: Option<&'a str>,
    pub group_id: &'a str,
    pub snapshot: &'a SyncedItemSnapshot,
    pub nonce: &'a [u8],
    pub ciphertext: &'a [u8],
    pub blobs: &'a [SyncItemBlobRow],
    pub content_objects: &'a [StoredContentObject],
    /// `Some(policy)` sets/updates the cloud attachment upload policy; `None` preserves existing
    /// policy (used by metadata-only edits on deferred large files).
    pub cloud_blob_policy: Option<ecopaste_core::db::sync_items::CloudBlobPolicy>,
}

/// Commits an encrypted local snapshot if `local_seq` still matches, returning `true` when committed.
pub async fn commit_prepared_item(
    pool: &SqlitePool,
    commit: PreparedItemCommit<'_>,
) -> Result<bool> {
    let mut transaction = pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .context("begin committing prepared sync item")?;
    let current_seq: Option<i64> =
        sqlx::query_scalar("SELECT local_seq FROM sync_items WHERE sync_key = ?")
            .bind(commit.sync_key)
            .fetch_optional(&mut *transaction)
            .await
            .context("check sync item local_seq before commit")?;
    let Some(current_seq) = current_seq else {
        transaction.rollback().await.ok();
        return Ok(false);
    };
    if current_seq != commit.expected_local_seq {
        transaction.rollback().await.ok();
        return Ok(false);
    }

    let now = Utc::now();
    let snapshot = commit.snapshot;
    let deleted = snapshot.deleted();
    let protected = snapshot.protected();
    let snapshot_kind = snapshot.item.as_ref().map(|item| item.kind.as_str());
    let payload_updated_at_ms = snapshot.updated_at_ms();
    let requested_policy = commit
        .cloud_blob_policy
        .map(ecopaste_core::db::sync_items::CloudBlobPolicy::as_str);
    sqlx::query(
        r#"
        UPDATE sync_items
        SET item_key = ?,
            item_id = COALESCE(?, item_id),
            updated_by_device_id = ?,
            content_identity = COALESCE(?, content_identity),
            kind = COALESCE(?, kind),
            deleted = ?,
            protected = ?,
            content_seq = ?, content_device_id = ?,
            presence_seq = ?, presence_device_id = ?,
            favorite_seq = ?, favorite_device_id = ?,
            pinned_seq = ?, pinned_device_id = ?,
            note_seq = ?, note_device_id = ?,
            is_present = ?, is_favorite = ?, is_pinned = ?, note = ?,
            payload_updated_at_ms = CASE WHEN ? > 0 THEN MAX(payload_updated_at_ms, ?) ELSE payload_updated_at_ms END,
            cloud_blob_policy = COALESCE(?, cloud_blob_policy),
            prep_state = 'ready',
            prep_error = NULL,
            prep_attempts = 0,
            next_prep_at = NULL,
            has_payload = 1,
            needs_blob_pull = CASE WHEN ? = 1 THEN 0 ELSE needs_blob_pull END,
            updated_at = ?
        WHERE sync_key = ?
        "#,
    )
    .bind(commit.item_key)
    .bind(commit.item_id)
    .bind(commit.updated_by_device_id)
    .bind(commit.content_identity)
    .bind(snapshot_kind)
    .bind(deleted)
    .bind(protected)
    .bind(i64::try_from(snapshot.content_version.seq).unwrap_or(i64::MAX))
    .bind(&snapshot.content_version.device_id)
    .bind(i64::try_from(snapshot.presence_version.seq).unwrap_or(i64::MAX))
    .bind(&snapshot.presence_version.device_id)
    .bind(i64::try_from(snapshot.favorite_version.seq).unwrap_or(i64::MAX))
    .bind(&snapshot.favorite_version.device_id)
    .bind(i64::try_from(snapshot.pinned_version.seq).unwrap_or(i64::MAX))
    .bind(&snapshot.pinned_version.device_id)
    .bind(i64::try_from(snapshot.note_version.seq).unwrap_or(i64::MAX))
    .bind(&snapshot.note_version.device_id)
    .bind(snapshot.is_present)
    .bind(snapshot.is_favorite)
    .bind(snapshot.is_pinned)
    .bind(snapshot.note.as_deref())
    .bind(payload_updated_at_ms)
    .bind(payload_updated_at_ms)
    .bind(requested_policy)
    .bind(deleted)
    .bind(now)
    .bind(commit.sync_key)
    .execute(&mut *transaction)
    .await
    .context("commit encrypted sync item snapshot")?;
    upsert_item_payload_on(
        &mut transaction,
        commit.sync_key,
        commit.nonce,
        commit.ciphertext,
        now,
    )
    .await?;
    rewind_push_cursors_on(&mut transaction, None, current_seq, now).await?;

    // Preserve any existing `cloud_available` flags for unchanged blob_ids.
    let existing_cloud_blobs: HashSet<String> = sqlx::query_scalar(
        "SELECT blob_id FROM sync_item_blobs WHERE sync_key = ? AND cloud_available = 1",
    )
    .bind(commit.sync_key)
    .fetch_all(&mut *transaction)
    .await
    .context("read existing cloud blob availability")?
    .into_iter()
    .collect();

    sqlx::query("DELETE FROM sync_item_blobs WHERE sync_key = ?")
        .bind(commit.sync_key)
        .execute(&mut *transaction)
        .await
        .context("replace sync item blobs")?;
    for blob in commit.blobs {
        let cloud_available = blob.cloud_available || existing_cloud_blobs.contains(&blob.blob_id);
        sqlx::query(
            r#"
            INSERT INTO sync_item_blobs (
                sync_key, blob_id, role, optional, size, original_size,
                encrypted_path, source_path, source_is_directory, stream_nonce,
                stream_commitment, cloud_available, local_available, created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(commit.sync_key)
        .bind(&blob.blob_id)
        .bind(&blob.role)
        .bind(blob.optional)
        .bind(i64::try_from(blob.size).unwrap_or(i64::MAX))
        .bind(i64::try_from(blob.original_size).unwrap_or(i64::MAX))
        .bind(&blob.encrypted_path)
        .bind(blob.source_path.as_deref())
        .bind(blob.source_is_directory)
        .bind(blob.stream_nonce.as_deref())
        .bind(blob.stream_commitment)
        .bind(cloud_available)
        .bind(blob.local_available)
        .bind(now)
        .bind(now)
        .execute(&mut *transaction)
        .await
        .context("insert sync item blob row")?;
    }

    for object in commit.content_objects {
        sqlx::query(
            r#"
            INSERT INTO sync_content_objects (
                group_id, plaintext_hash, blob_id, stream_nonce,
                original_size, encrypted_size, created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(group_id, plaintext_hash) DO UPDATE SET
                blob_id = excluded.blob_id,
                stream_nonce = excluded.stream_nonce,
                original_size = excluded.original_size,
                encrypted_size = excluded.encrypted_size,
                updated_at = excluded.updated_at
            "#,
        )
        .bind(commit.group_id)
        .bind(&object.plaintext_hash)
        .bind(&object.blob_id)
        .bind(&object.stream_nonce)
        .bind(i64::try_from(object.original_size).unwrap_or(i64::MAX))
        .bind(i64::try_from(object.encrypted_size).unwrap_or(i64::MAX))
        .bind(now)
        .bind(now)
        .execute(&mut *transaction)
        .await
        .context("upsert sync content object")?;
    }

    // Do not pre-insert synthetic `cloud` or `peer:*` rows: pending outbound push is derived
    // mathematically from `s.local_seq > COALESCE(t.pushed_local_seq, 0)`. Only clear stale
    // errors on existing target rows when a fresh capture or explicit retry lands.
    if commit.cloud_blob_policy == Some(ecopaste_core::db::sync_items::CloudBlobPolicy::Requested) {
        sqlx::query(
            "UPDATE sync_item_targets SET last_error = NULL, updated_at = ? \
             WHERE sync_key = ? AND target_id = 'cloud' AND last_error IS NOT NULL",
        )
        .bind(now)
        .bind(commit.sync_key)
        .execute(&mut *transaction)
        .await
        .context("clear stale cloud error for explicitly requested sync item")?;
    }

    sqlx::query(
        "UPDATE sync_item_targets SET last_error = NULL, updated_at = ? \
         WHERE sync_key = ? AND target_id LIKE 'peer:%' AND last_error IS NOT NULL",
    )
    .bind(now)
    .bind(commit.sync_key)
    .execute(&mut *transaction)
    .await
    .context("clear stale peer errors for updated sync item")?;

    transaction
        .commit()
        .await
        .context("commit prepared sync item")?;
    Ok(true)
}
