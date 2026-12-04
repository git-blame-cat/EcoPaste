use anyhow::Context;
use chrono::Utc;
use sqlx::{SqliteConnection, SqlitePool};

use super::models::{CloudBlobPolicy, ContentSyncOptions};
use super::queries::{next_lamport_seq_on, next_local_seq_on};
use crate::core::Result;
use crate::db::models::{ClipboardItem, ClipboardKind};

/// Stages a locally captured or reused clipboard item into `sync_items` atomically.
pub async fn stage_content_on(
    connection: &mut SqliteConnection,
    item: &ClipboardItem,
    item_id: &str,
    sync_key: &str,
    source_revision: &str,
    options: ContentSyncOptions,
) -> Result<i64> {
    let local_seq = next_local_seq_on(connection).await?;
    let lamport = next_lamport_seq_on(connection).await? as i64;
    let now = Utc::now();
    let kind = match item.kind {
        ClipboardKind::Text => "text",
        ClipboardKind::Image => "image",
        ClipboardKind::Files => "files",
    };
    let protected = item.is_favorite || item.is_pinned;
    let payload_updated_at_ms = item.updated_at.timestamp_millis();
    let explicit_policy = if options.force_files {
        Some(CloudBlobPolicy::Requested)
    } else {
        options.cloud_blob_policy
    };
    let policy_str = explicit_policy.unwrap_or(CloudBlobPolicy::Auto).as_str();
    let preserve_existing_policy = explicit_policy.is_none();

    sqlx::query(
        r#"
        INSERT INTO sync_items (
            sync_key, item_id, origin, source_revision, kind, is_sensitive,
            deleted, protected,
            content_seq, content_device_id,
            presence_seq, presence_device_id,
            favorite_seq, favorite_device_id,
            pinned_seq, pinned_device_id,
            note_seq, note_device_id,
            is_present, is_favorite, is_pinned, note,
            local_seq, payload_updated_at_ms,
            prep_state, prep_error, prep_attempts, next_prep_at,
            history_backfill, manual_share, cloud_blob_policy,
            local_state, remote_file_state, needs_apply,
            created_at, updated_at
        ) VALUES (
            ?, ?, 'local', ?, ?, ?,
            0, ?,
            ?, '',
            ?, '',
            CASE WHEN ? <> 0 THEN ? ELSE 0 END, '',
            CASE WHEN ? <> 0 THEN ? ELSE 0 END, '',
            CASE WHEN ? IS NOT NULL THEN ? ELSE 0 END, '',
            1, ?, ?, ?,
            ?, ?,
            'pending_content', NULL, 0, NULL,
            ?, ?, ?,
            'managed', NULL, 0,
            ?, ?
        )
        ON CONFLICT(sync_key) DO UPDATE SET
            item_id = excluded.item_id,
            origin = CASE
                WHEN sync_items.remote_file_state IS NOT NULL THEN sync_items.origin
                ELSE 'local'
            END,
            source_revision = excluded.source_revision,
            kind = excluded.kind,
            is_sensitive = excluded.is_sensitive,
            deleted = CASE
                WHEN sync_items.has_payload = 0 THEN 0
                ELSE sync_items.deleted
            END,
            is_present = 1,
            protected = CASE
                WHEN sync_items.has_payload = 0 THEN (
                    MAX(sync_items.is_favorite, excluded.is_favorite)
                    OR MAX(sync_items.is_pinned, excluded.is_pinned)
                )
                ELSE sync_items.protected
            END,
            content_seq = excluded.content_seq,
            content_device_id = '',
            presence_seq = CASE
                WHEN sync_items.is_present = 0 OR sync_items.presence_seq = 0
                THEN excluded.presence_seq
                ELSE sync_items.presence_seq
            END,
            presence_device_id = CASE
                WHEN sync_items.is_present = 0 OR sync_items.presence_seq = 0
                THEN ''
                ELSE sync_items.presence_device_id
            END,
            local_seq = excluded.local_seq,
            payload_updated_at_ms = MAX(sync_items.payload_updated_at_ms, excluded.payload_updated_at_ms),
            prep_state = 'pending_content',
            prep_error = NULL,
            prep_attempts = 0,
            next_prep_at = NULL,
            history_backfill = MIN(sync_items.history_backfill, excluded.history_backfill),
            manual_share = MAX(sync_items.manual_share, excluded.manual_share),
            cloud_blob_policy = CASE
                WHEN excluded.cloud_blob_policy = 'requested' THEN 'requested'
                WHEN sync_items.remote_file_state IS NULL
                     AND (sync_items.origin = 'remote' OR sync_items.cloud_blob_policy IN ('canceled', 'blocked'))
                    THEN excluded.cloud_blob_policy
                WHEN ? <> 0 THEN sync_items.cloud_blob_policy
                ELSE excluded.cloud_blob_policy
            END,
            local_state = CASE
                WHEN sync_items.remote_file_state IS NOT NULL THEN sync_items.local_state
                ELSE 'managed'
            END,
            remote_file_state = CASE
                WHEN sync_items.remote_file_state IS NOT NULL THEN sync_items.remote_file_state
                ELSE NULL
            END,
            updated_at = excluded.updated_at
        "#,
    )
    .bind(sync_key)
    .bind(item_id)
    .bind(source_revision)
    .bind(kind)
    .bind(item.is_sensitive)
    .bind(protected)
    .bind(lamport)
    .bind(lamport)
    .bind(i64::from(item.is_favorite))
    .bind(lamport)
    .bind(i64::from(item.is_pinned))
    .bind(lamport)
    .bind(item.note.as_deref())
    .bind(lamport)
    .bind(item.is_favorite)
    .bind(item.is_pinned)
    .bind(item.note.as_deref())
    .bind(local_seq)
    .bind(payload_updated_at_ms)
    .bind(options.history_backfill)
    .bind(options.manual_share || options.force_files)
    .bind(policy_str)
    .bind(i64::from(preserve_existing_policy))
    .bind(now)
    .bind(now)
    .execute(&mut *connection)
    .await
    .context("stage clipboard content in sync_items")?;

    Ok(local_seq)
}

/// Stages an already persisted local item for synchronization (used by Android file share & backfill).
pub async fn stage_existing_content(
    pool: &SqlitePool,
    item: &ClipboardItem,
    options: ContentSyncOptions,
) -> Result<i64> {
    let mut transaction = pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .context("begin staging existing sync item")?;
    let local_seq = stage_content_on(
        &mut transaction,
        item,
        &item.id,
        &item.sync_key,
        &item.source_revision,
        options,
    )
    .await?;
    transaction
        .commit()
        .await
        .context("commit staging existing sync item")?;
    Ok(local_seq)
}

/// Cancels a staged content preparation matching `local_seq` without disturbing newer captures.
pub async fn cancel_content_prep(pool: &SqlitePool, local_seq: i64) -> Result<()> {
    let now = Utc::now();
    let mut tx = pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .context("begin cancel pending sync item preparation")?;
    sqlx::query(
        r#"
        DELETE FROM sync_items
        WHERE local_seq = ?
          AND prep_state = 'pending_content'
          AND has_payload = 0
        "#,
    )
    .bind(local_seq)
    .execute(&mut *tx)
    .await
    .context("delete canceled never-prepared sync item")?;
    sqlx::query(
        r#"
        UPDATE sync_items
        SET prep_state = 'ready',
            manual_share = 0,
            prep_error = NULL,
            next_prep_at = NULL,
            updated_at = ?
        WHERE local_seq = ? AND prep_state = 'pending_content'
        "#,
    )
    .bind(now)
    .bind(local_seq)
    .execute(&mut *tx)
    .await
    .context("cancel pending sync item preparation")?;
    tx.commit()
        .await
        .context("commit cancel pending sync item preparation")?;
    Ok(())
}

/// Cancels an unmaterialized file/directory preparation matching `source_revision` when
/// asynchronous size calculation discovers the path vanished or could not be persisted.
pub async fn cancel_content_prep_for_item(
    pool: &SqlitePool,
    item_id: &str,
    source_revision: &str,
) -> Result<()> {
    let now = Utc::now();
    let mut tx = pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .context("begin cancel pending item preparation by item_id")?;
    sqlx::query(
        r#"
        DELETE FROM sync_items
        WHERE item_id = ?
          AND source_revision = ?
          AND prep_state = 'pending_content'
          AND has_payload = 0
        "#,
    )
    .bind(item_id)
    .bind(source_revision)
    .execute(&mut *tx)
    .await
    .context("delete never-prepared sync item with missing size")?;
    sqlx::query(
        r#"
        UPDATE sync_items
        SET prep_state = 'ready',
            manual_share = 0,
            prep_error = NULL,
            next_prep_at = NULL,
            updated_at = ?
        WHERE item_id = ?
          AND source_revision = ?
          AND prep_state = 'pending_content'
        "#,
    )
    .bind(now)
    .bind(item_id)
    .bind(source_revision)
    .execute(&mut *tx)
    .await
    .context("cancel pending sync item preparation by item_id")?;
    tx.commit()
        .await
        .context("commit cancel pending item preparation by item_id")?;
    Ok(())
}

/// Records a local favorite toggle atomically alongside `clipboard_items`.
pub async fn mark_local_favorite_on(
    connection: &mut SqliteConnection,
    sync_key: &str,
    item_id: &str,
    kind: &str,
    is_sensitive: bool,
    is_favorite: bool,
    is_pinned: bool,
) -> Result<()> {
    let local_seq = next_local_seq_on(connection).await?;
    let lamport = next_lamport_seq_on(connection).await? as i64;
    let now = Utc::now();
    sqlx::query(
        r#"
        INSERT INTO sync_items (
            sync_key, item_id, origin, kind, is_sensitive, deleted, protected,
            favorite_seq, favorite_device_id, is_favorite, is_pinned,
            local_seq, payload_updated_at_ms, prep_state, created_at, updated_at
        ) VALUES (?, ?, 'local', ?, ?, 0, ?, ?, '', ?, ?, ?, ?, 'pending_state', ?, ?)
        ON CONFLICT(sync_key) DO UPDATE SET
            item_id = COALESCE(sync_items.item_id, excluded.item_id),
            kind = excluded.kind,
            is_sensitive = excluded.is_sensitive,
            is_favorite = excluded.is_favorite,
            protected = CASE
                WHEN sync_items.has_payload = 0 AND sync_items.is_present <> 0
                THEN (excluded.is_favorite OR sync_items.is_pinned)
                ELSE sync_items.protected
            END,
            favorite_seq = excluded.favorite_seq,
            favorite_device_id = '',
            local_seq = excluded.local_seq,
            prep_state = CASE
                WHEN sync_items.prep_state = 'pending_content' THEN 'pending_content'
                ELSE 'pending_state'
            END,
            prep_error = NULL,
            prep_attempts = 0,
            next_prep_at = NULL,
            updated_at = excluded.updated_at
        "#,
    )
    .bind(sync_key)
    .bind(item_id)
    .bind(kind)
    .bind(is_sensitive)
    .bind(is_favorite || is_pinned)
    .bind(lamport)
    .bind(is_favorite)
    .bind(is_pinned)
    .bind(local_seq)
    .bind(now.timestamp_millis())
    .bind(now)
    .bind(now)
    .execute(&mut *connection)
    .await
    .context("stage local favorite mutation")?;
    Ok(())
}

/// Records a local pin toggle atomically alongside `clipboard_items`.
pub async fn mark_local_pinned_on(
    connection: &mut SqliteConnection,
    sync_key: &str,
    item_id: &str,
    kind: &str,
    is_sensitive: bool,
    is_favorite: bool,
    is_pinned: bool,
) -> Result<()> {
    let local_seq = next_local_seq_on(connection).await?;
    let lamport = next_lamport_seq_on(connection).await? as i64;
    let now = Utc::now();
    sqlx::query(
        r#"
        INSERT INTO sync_items (
            sync_key, item_id, origin, kind, is_sensitive, deleted, protected,
            pinned_seq, pinned_device_id, is_favorite, is_pinned,
            local_seq, payload_updated_at_ms, prep_state, created_at, updated_at
        ) VALUES (?, ?, 'local', ?, ?, 0, ?, ?, '', ?, ?, ?, ?, 'pending_state', ?, ?)
        ON CONFLICT(sync_key) DO UPDATE SET
            item_id = COALESCE(sync_items.item_id, excluded.item_id),
            kind = excluded.kind,
            is_sensitive = excluded.is_sensitive,
            is_pinned = excluded.is_pinned,
            protected = CASE
                WHEN sync_items.has_payload = 0 AND sync_items.is_present <> 0
                THEN (sync_items.is_favorite OR excluded.is_pinned)
                ELSE sync_items.protected
            END,
            pinned_seq = excluded.pinned_seq,
            pinned_device_id = '',
            local_seq = excluded.local_seq,
            prep_state = CASE
                WHEN sync_items.prep_state = 'pending_content' THEN 'pending_content'
                ELSE 'pending_state'
            END,
            prep_error = NULL,
            prep_attempts = 0,
            next_prep_at = NULL,
            updated_at = excluded.updated_at
        "#,
    )
    .bind(sync_key)
    .bind(item_id)
    .bind(kind)
    .bind(is_sensitive)
    .bind(is_favorite || is_pinned)
    .bind(lamport)
    .bind(is_favorite)
    .bind(is_pinned)
    .bind(local_seq)
    .bind(now.timestamp_millis())
    .bind(now)
    .bind(now)
    .execute(&mut *connection)
    .await
    .context("stage local pin mutation")?;
    Ok(())
}

/// Records a local note update atomically alongside `clipboard_items`.
pub async fn mark_local_note_on(
    connection: &mut SqliteConnection,
    sync_key: &str,
    item_id: &str,
    kind: &str,
    is_sensitive: bool,
    note: Option<&str>,
) -> Result<()> {
    let local_seq = next_local_seq_on(connection).await?;
    let lamport = next_lamport_seq_on(connection).await? as i64;
    let now = Utc::now();
    sqlx::query(
        r#"
        INSERT INTO sync_items (
            sync_key, item_id, origin, kind, is_sensitive, deleted,
            note_seq, note_device_id, note,
            local_seq, payload_updated_at_ms, prep_state, created_at, updated_at
        ) VALUES (?, ?, 'local', ?, ?, 0, ?, '', ?, ?, ?, 'pending_state', ?, ?)
        ON CONFLICT(sync_key) DO UPDATE SET
            item_id = COALESCE(sync_items.item_id, excluded.item_id),
            kind = excluded.kind,
            is_sensitive = excluded.is_sensitive,
            note = excluded.note,
            note_seq = excluded.note_seq,
            note_device_id = '',
            local_seq = excluded.local_seq,
            prep_state = CASE
                WHEN sync_items.prep_state = 'pending_content' THEN 'pending_content'
                ELSE 'pending_state'
            END,
            prep_error = NULL,
            prep_attempts = 0,
            next_prep_at = NULL,
            updated_at = excluded.updated_at
        "#,
    )
    .bind(sync_key)
    .bind(item_id)
    .bind(kind)
    .bind(is_sensitive)
    .bind(lamport)
    .bind(note)
    .bind(local_seq)
    .bind(now.timestamp_millis())
    .bind(now)
    .bind(now)
    .execute(&mut *connection)
    .await
    .context("stage local note mutation")?;
    Ok(())
}

/// Records a local deletion tombstone atomically alongside `clipboard_items` deletion.
pub async fn mark_local_deleted_on(
    connection: &mut SqliteConnection,
    sync_key: &str,
    is_sensitive: bool,
) -> Result<()> {
    let local_seq = next_local_seq_on(connection).await?;
    let lamport = next_lamport_seq_on(connection).await? as i64;
    let now = Utc::now();
    sqlx::query(
        r#"
        INSERT INTO sync_items (
            sync_key, item_id, origin, is_sensitive, deleted, protected,
            presence_seq, presence_device_id, is_present,
            local_seq, payload_updated_at_ms, prep_state,
            manual_share, remote_file_state,
            created_at, updated_at
        ) VALUES (?, NULL, 'local', ?, 1, 0, ?, '', 0, ?, ?, 'pending_state', 0, NULL, ?, ?)
        ON CONFLICT(sync_key) DO UPDATE SET
            item_id = NULL,
            is_sensitive = excluded.is_sensitive,
            deleted = CASE
                WHEN sync_items.has_payload = 0 THEN 1
                ELSE sync_items.deleted
            END,
            protected = CASE
                WHEN sync_items.has_payload = 0 THEN 0
                ELSE sync_items.protected
            END,
            is_present = 0,
            presence_seq = excluded.presence_seq,
            presence_device_id = '',
            local_seq = excluded.local_seq,
            payload_updated_at_ms = excluded.payload_updated_at_ms,
            prep_state = 'pending_state',
            prep_error = NULL,
            prep_attempts = 0,
            next_prep_at = NULL,
            history_backfill = 0,
            manual_share = 0,
            cloud_blob_policy = CASE
                WHEN sync_items.origin = 'remote' THEN 'defer'
                ELSE 'auto'
            END,
            remote_file_state = NULL,
            needs_blob_pull = 0,
            updated_at = excluded.updated_at
        "#,
    )
    .bind(sync_key)
    .bind(is_sensitive)
    .bind(lamport)
    .bind(local_seq)
    .bind(now.timestamp_millis())
    .bind(now)
    .bind(now)
    .execute(&mut *connection)
    .await
    .context("stage local deletion tombstone")?;
    sqlx::query("DELETE FROM sync_item_blobs WHERE sync_key = ?")
        .bind(sync_key)
        .execute(&mut *connection)
        .await
        .context("clear blobs for deleted sync item")?;
    Ok(())
}
