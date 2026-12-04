use std::collections::{HashMap, HashSet};

use anyhow::{Context, Result};
use chrono::Utc;
use sqlx::{Row, SqlitePool};

use super::{
    cursors::rewind_push_cursors_on,
    outbox::{meta_from_row, upsert_item_payload_on},
    StoredSyncItemMeta,
};
use crate::{
    model::{BlobRole, SyncedItemSnapshot},
    repository::CLOUD_TARGET,
};

/// Persists a merged remote snapshot received from Cloud or a LAN peer.
///
/// If `re_push_required` is `true` (CRDT merge combined local-only edits with remote edits),
/// `local_seq` is incremented so outbound sync pushes the converged state back.
pub struct StoreMergedRemoteItem<'a> {
    pub sync_key: &'a str,
    pub item_key: &'a str,
    pub updated_by_device_id: &'a str,
    pub hub_rev: Option<u64>,
    pub remote_seq: u64,
    pub source_target_id: &'a str,
    pub snapshot: &'a SyncedItemSnapshot,
    pub nonce: &'a [u8],
    pub ciphertext: &'a [u8],
    pub available_blob_ids: &'a [String],
    pub needs_apply: bool,
    pub re_push_required: bool,
}

pub async fn store_merged_remote_item(
    pool: &SqlitePool,
    input: StoreMergedRemoteItem<'_>,
) -> Result<()> {
    let mut transaction = pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .context("begin storing merged remote sync item")?;
    let now = Utc::now();
    let snapshot = input.snapshot;
    let deleted = snapshot.deleted();
    let protected = snapshot.protected();
    let kind = snapshot
        .item
        .as_ref()
        .map(|item| item.kind.as_str())
        .unwrap_or("text");
    let is_sensitive = snapshot.item.as_ref().is_some_and(|item| item.is_sensitive);
    let source_revision = snapshot
        .item
        .as_ref()
        .and_then(|item| item.source_revision.as_deref());
    let payload_updated_at_ms = snapshot.updated_at_ms();
    let (local_seq, should_rewind_cursors) = if input.re_push_required {
        (
            ecopaste_core::db::sync_items::next_local_seq_on(&mut transaction).await?,
            true,
        )
    } else {
        let existing: Option<(i64, String, bool)> = sqlx::query_as(
            "SELECT local_seq, prep_state, (has_payload <> 0) FROM sync_items WHERE sync_key = ?",
        )
        .bind(input.sync_key)
        .fetch_optional(&mut *transaction)
        .await?;
        match existing {
            Some((seq, prev_prep_state, prev_has_payload)) => (
                seq,
                seq > 0 && (prev_prep_state != "ready" || !prev_has_payload),
            ),
            None => (0, false),
        }
    };
    ecopaste_core::db::sync_items::observe_lamport_seq_on(
        &mut transaction,
        snapshot.max_lamport_seq(),
    )
    .await?;

    let hub_rev = input
        .hub_rev
        .map(|value| i64::try_from(value).unwrap_or(i64::MAX));
    sqlx::query(
        r#"
        INSERT INTO sync_items (
            sync_key, item_key, origin, updated_by_device_id, source_revision,
            content_identity, kind, is_sensitive, deleted, protected,
            content_seq, content_device_id, presence_seq, presence_device_id,
            favorite_seq, favorite_device_id, pinned_seq, pinned_device_id,
            note_seq, note_device_id, is_present, is_favorite, is_pinned, note,
            local_seq, hub_rev, payload_updated_at_ms, prep_state, cloud_blob_policy,
            has_payload, local_state, needs_apply, created_at, updated_at
        ) VALUES (
            ?, ?, 'remote', ?, ?,
            ?, ?, ?, ?, ?,
            ?, ?, ?, ?,
            ?, ?, ?, ?,
            ?, ?, ?, ?, ?, ?,
            ?, COALESCE(?, 0), ?, 'ready', 'defer',
            1, CASE WHEN ? = 1 THEN 'managed' ELSE 'metadata' END, ?, ?, ?
        )
        ON CONFLICT(sync_key) DO UPDATE SET
            item_key = excluded.item_key,
            updated_by_device_id = COALESCE(excluded.updated_by_device_id, sync_items.updated_by_device_id),
            source_revision = COALESCE(excluded.source_revision, sync_items.source_revision),
            content_identity = COALESCE(excluded.content_identity, sync_items.content_identity),
            kind = CASE WHEN excluded.deleted = 0 THEN excluded.kind ELSE sync_items.kind END,
            is_sensitive = CASE WHEN excluded.deleted = 0 THEN excluded.is_sensitive ELSE sync_items.is_sensitive END,
            deleted = excluded.deleted,
            protected = excluded.protected,
            content_seq = excluded.content_seq,
            content_device_id = excluded.content_device_id,
            presence_seq = excluded.presence_seq,
            presence_device_id = excluded.presence_device_id,
            favorite_seq = excluded.favorite_seq,
            favorite_device_id = excluded.favorite_device_id,
            pinned_seq = excluded.pinned_seq,
            pinned_device_id = excluded.pinned_device_id,
            note_seq = excluded.note_seq,
            note_device_id = excluded.note_device_id,
            is_present = excluded.is_present,
            is_favorite = excluded.is_favorite,
            is_pinned = excluded.is_pinned,
            note = excluded.note,
            local_seq = MAX(sync_items.local_seq, excluded.local_seq),
            hub_rev = COALESCE(?, sync_items.hub_rev),
            payload_updated_at_ms = CASE
                WHEN excluded.payload_updated_at_ms > 0
                THEN MAX(sync_items.payload_updated_at_ms, excluded.payload_updated_at_ms)
                ELSE sync_items.payload_updated_at_ms
            END,
            prep_state = 'ready',
            prep_error = NULL,
            prep_attempts = 0,
            next_prep_at = NULL,
            cloud_blob_policy = CASE
                WHEN sync_items.origin = 'remote' AND sync_items.deleted = 1 AND excluded.deleted = 0
                THEN 'defer'
                ELSE sync_items.cloud_blob_policy
            END,
            has_payload = 1,
            needs_apply = MAX(sync_items.needs_apply, excluded.needs_apply),
            needs_blob_pull = CASE WHEN excluded.deleted = 1 THEN 0 ELSE sync_items.needs_blob_pull END,
            updated_at = excluded.updated_at
        "#,
    )
    .bind(input.sync_key)
    .bind(input.item_key)
    .bind(input.updated_by_device_id)
    .bind(source_revision)
    .bind(snapshot.content_identity.as_deref())
    .bind(kind)
    .bind(is_sensitive)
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
    .bind(local_seq)
    .bind(hub_rev)
    .bind(payload_updated_at_ms)
    .bind(i64::from(deleted || snapshot.blobs.is_empty()))
    .bind(input.needs_apply)
    .bind(now)
    .bind(now)
    .bind(hub_rev)
    .execute(&mut *transaction)
    .await
    .context("upsert merged remote sync item")?;
    upsert_item_payload_on(
        &mut transaction,
        input.sync_key,
        input.nonce,
        input.ciphertext,
        now,
    )
    .await?;
    if should_rewind_cursors && local_seq > 0 {
        rewind_push_cursors_on(&mut transaction, None, local_seq, now).await?;
    }

    let available_set: HashSet<&str> = input
        .available_blob_ids
        .iter()
        .map(String::as_str)
        .collect();
    let is_cloud = input.source_target_id == CLOUD_TARGET;
    struct ExistingBlobState {
        encrypted_path: String,
        source_path: Option<String>,
        stream_nonce: Option<Vec<u8>>,
        cloud_available: bool,
        local_available: bool,
    }
    let existing_blobs: HashMap<String, ExistingBlobState> = sqlx::query(
        "SELECT blob_id, encrypted_path, source_path, stream_nonce, cloud_available, local_available \
         FROM sync_item_blobs WHERE sync_key = ?",
    )
    .bind(input.sync_key)
    .fetch_all(&mut *transaction)
    .await?
    .into_iter()
    .map(|row| {
        Ok((
            row.try_get::<String, _>("blob_id")?,
            ExistingBlobState {
                encrypted_path: row.try_get("encrypted_path")?,
                source_path: row.try_get("source_path")?,
                stream_nonce: row.try_get("stream_nonce")?,
                cloud_available: row.try_get("cloud_available")?,
                local_available: row.try_get("local_available")?,
            },
        ))
    })
    .collect::<Result<_>>()?;

    sqlx::query("DELETE FROM sync_item_blobs WHERE sync_key = ?")
        .bind(input.sync_key)
        .execute(&mut *transaction)
        .await
        .context("refresh remote sync item blobs")?;
    if !deleted {
        for blob in &snapshot.blobs {
            let prev = existing_blobs.get(&blob.blob_id);
            let cloud_avail = (is_cloud && available_set.contains(blob.blob_id.as_str()))
                || prev.is_some_and(|p| p.cloud_available);
            let local_avail = prev.is_some_and(|p| p.local_available);
            let enc_path = prev.map(|p| p.encrypted_path.as_str()).unwrap_or("");
            let src_path = prev.and_then(|p| p.source_path.as_deref());
            let stream_nonce = prev.and_then(|p| p.stream_nonce.as_deref());
            let role = match blob.role {
                BlobRole::Image => "image",
                BlobRole::File => "file",
            };
            sqlx::query(
                r#"
                INSERT INTO sync_item_blobs (
                    sync_key, blob_id, role, optional, size, original_size,
                    encrypted_path, source_path, source_is_directory, stream_nonce,
                    stream_commitment, cloud_available, local_available, created_at, updated_at
                ) VALUES (?, ?, ?, 0, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                "#,
            )
            .bind(input.sync_key)
            .bind(&blob.blob_id)
            .bind(role)
            .bind(i64::try_from(blob.encrypted_size).unwrap_or(i64::MAX))
            .bind(i64::try_from(blob.original_size).unwrap_or(i64::MAX))
            .bind(enc_path)
            .bind(src_path)
            .bind(blob.is_directory_archive)
            .bind(stream_nonce)
            .bind(blob.stream_commitment)
            .bind(cloud_avail)
            .bind(local_avail)
            .bind(now)
            .bind(now)
            .execute(&mut *transaction)
            .await
            .context("insert remote sync item blob")?;
        }
        if let Some(icon) = snapshot
            .source_app
            .as_ref()
            .and_then(|source| source.icon.as_ref())
        {
            let prev = existing_blobs.get(&icon.blob_id);
            let cloud_avail = (is_cloud && available_set.contains(icon.blob_id.as_str()))
                || prev.is_some_and(|p| p.cloud_available);
            let local_avail = prev.is_some_and(|p| p.local_available);
            sqlx::query(
                r#"
                INSERT OR IGNORE INTO sync_item_blobs (
                    sync_key, blob_id, role, optional, size, original_size,
                    encrypted_path, source_path, source_is_directory, stream_nonce,
                    stream_commitment, cloud_available, local_available, created_at, updated_at
                ) VALUES (?, ?, 'source_icon', 1, ?, ?, '', NULL, 0, NULL, 0, ?, ?, ?, ?)
                "#,
            )
            .bind(input.sync_key)
            .bind(&icon.blob_id)
            .bind(i64::try_from(icon.encrypted_size).unwrap_or(i64::MAX))
            .bind(i64::try_from(icon.original_size).unwrap_or(i64::MAX))
            .bind(cloud_avail)
            .bind(local_avail)
            .bind(now)
            .bind(now)
            .execute(&mut *transaction)
            .await
            .context("insert remote source icon blob")?;
        }
    }

    // Record source route availability for card status & remote file download routing.
    let all_blobs_available_on_source = deleted
        || snapshot.blobs.is_empty()
        || snapshot
            .blobs
            .iter()
            .all(|blob| available_set.contains(blob.blob_id.as_str()));
    let source_level = if all_blobs_available_on_source {
        "complete"
    } else {
        "metadata"
    };
    let pushed_seq = if input.re_push_required { 0 } else { local_seq };
    let remote_seq = i64::try_from(input.remote_seq).unwrap_or(i64::MAX);
    sqlx::query(
        r#"
        INSERT INTO sync_item_targets (
            sync_key, target_id, confirmed_content,
            pushed_local_seq, remote_seq, last_error, created_at, updated_at
        ) VALUES (?, ?, ?, ?, ?, NULL, ?, ?)
        ON CONFLICT(sync_key, target_id) DO UPDATE SET
            confirmed_content = CASE
                WHEN excluded.confirmed_content = 'complete' THEN 'complete'
                WHEN excluded.confirmed_content = 'metadata'
                     AND sync_item_targets.confirmed_content = 'none'
                THEN 'metadata'
                ELSE sync_item_targets.confirmed_content
            END,
            pushed_local_seq = CASE
                WHEN ? <> 0 THEN sync_item_targets.pushed_local_seq
                ELSE MAX(sync_item_targets.pushed_local_seq, excluded.pushed_local_seq)
            END,
            remote_seq = MAX(sync_item_targets.remote_seq, excluded.remote_seq),
            updated_at = excluded.updated_at
        "#,
    )
    .bind(input.sync_key)
    .bind(input.source_target_id)
    .bind(source_level)
    .bind(pushed_seq)
    .bind(remote_seq)
    .bind(now)
    .bind(now)
    .bind(i64::from(input.re_push_required))
    .execute(&mut *transaction)
    .await
    .context("record source route target availability")?;

    transaction
        .commit()
        .await
        .context("commit merged remote sync item")?;
    Ok(())
}

/// Lists items needing local DB/clipboard application, newest-first so latest copies apply first.
pub async fn list_items_needing_apply(
    pool: &SqlitePool,
    limit: u16,
) -> Result<Vec<StoredSyncItemMeta>> {
    let rows = sqlx::query(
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
        JOIN sync_item_payloads p ON p.sync_key = s.sync_key
        WHERE s.needs_apply = 1
          AND s.item_key IS NOT NULL
          AND s.has_payload = 1
        ORDER BY s.payload_updated_at_ms DESC, s.local_seq DESC
        LIMIT ?
        "#,
    )
    .bind(i64::from(limit.max(1)))
    .fetch_all(pool)
    .await
    .context("list sync items needing local apply")?;
    rows.into_iter().map(meta_from_row).collect()
}

/// Lists items awaiting asynchronous Data-Plane blob downloads that are confirmed complete on
/// `target_id` (`'cloud'` or `'peer:<device_id>'`). When `min_updated_at_ms` is set, only fresh
/// realtime items are returned for the dedicated VIP download worker.
pub async fn list_blob_pull_items_for_source(
    pool: &SqlitePool,
    target_id: &str,
    min_updated_at_ms: Option<i64>,
    limit: u16,
) -> Result<Vec<StoredSyncItemMeta>> {
    let rows = sqlx::query(
        r#"
        SELECT s.sync_key, s.item_key, s.item_id, s.origin, s.source_revision,
               s.content_identity, s.kind, s.is_sensitive, s.deleted, s.protected,
               s.content_seq, s.content_device_id, s.presence_seq, s.presence_device_id,
               s.favorite_seq, s.favorite_device_id, s.pinned_seq, s.pinned_device_id,
               s.note_seq, s.note_device_id, s.is_present, s.is_favorite, s.is_pinned, s.note,
               s.local_seq, s.hub_rev, s.payload_updated_at_ms, s.prep_state, s.history_backfill,
               s.manual_share, p.nonce, p.ciphertext, s.local_state,
               s.remote_file_state, s.needs_blob_pull
        FROM sync_items s
        JOIN sync_item_payloads p ON p.sync_key = s.sync_key
        WHERE s.needs_blob_pull = 1
          AND s.deleted = 0
          AND s.item_key IS NOT NULL
          AND s.has_payload = 1
          AND (? IS NULL OR s.payload_updated_at_ms >= ?)
          AND EXISTS (
              SELECT 1 FROM sync_item_targets t
              WHERE t.sync_key = s.sync_key
                AND t.target_id = ?
                AND t.confirmed_content = 'complete'
          )
        ORDER BY s.payload_updated_at_ms DESC, s.local_seq DESC
        LIMIT ?
        "#,
    )
    .bind(min_updated_at_ms)
    .bind(min_updated_at_ms)
    .bind(target_id)
    .bind(i64::from(limit.max(1)))
    .fetch_all(pool)
    .await
    .context("list sync items awaiting remote blob pull")?;
    rows.into_iter().map(meta_from_row).collect()
}

pub async fn mark_item_applied(
    pool: &SqlitePool,
    sync_key: &str,
    item_id: Option<&str>,
    local_state: &str,
    remote_file_state: Option<&str>,
) -> Result<()> {
    sqlx::query(
        r#"
        UPDATE sync_items
        SET needs_apply = 0,
            needs_blob_pull = 0,
            item_id = COALESCE(?, item_id),
            local_state = ?,
            remote_file_state = ?,
            updated_at = ?
        WHERE sync_key = ?
        "#,
    )
    .bind(item_id)
    .bind(local_state)
    .bind(remote_file_state)
    .bind(Utc::now())
    .bind(sync_key)
    .execute(pool)
    .await
    .context("mark sync item applied")?;
    Ok(())
}

/// Completes inline application and hands the item off to the Data-Plane blob download workers.
pub async fn mark_item_needs_blob_pull(
    pool: &SqlitePool,
    sync_key: &str,
    item_id: Option<&str>,
    local_state: &str,
    remote_file_state: Option<&str>,
) -> Result<()> {
    sqlx::query(
        r#"
        UPDATE sync_items
        SET needs_apply = 0,
            needs_blob_pull = 1,
            item_id = COALESCE(?, item_id),
            local_state = ?,
            remote_file_state = ?,
            updated_at = ?
        WHERE sync_key = ?
        "#,
    )
    .bind(item_id)
    .bind(local_state)
    .bind(remote_file_state)
    .bind(Utc::now())
    .bind(sync_key)
    .execute(pool)
    .await
    .context("mark sync item awaiting remote blob pull")?;
    Ok(())
}

pub async fn clear_item_needs_apply(pool: &SqlitePool, sync_key: &str) -> Result<()> {
    sqlx::query(
        "UPDATE sync_items SET needs_apply = 0, needs_blob_pull = 0, updated_at = ? WHERE sync_key = ?",
    )
    .bind(Utc::now())
    .bind(sync_key)
    .execute(pool)
    .await
    .context("clear sync item needs_apply")?;
    Ok(())
}

/// Downgrades `target_id`'s availability to `'metadata'` after an explicit `NotFound` blob error
/// and clears `needs_blob_pull` when no other complete source remains, preventing poison-pill loops.
pub async fn downgrade_source_availability_on_missing_blob(
    pool: &SqlitePool,
    sync_key: &str,
    target_id: &str,
    missing_blob_id: &str,
) -> Result<bool> {
    let mut transaction = pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .context("begin downgrading missing remote blob source")?;
    let now = Utc::now();
    sqlx::query(
        r#"
        UPDATE sync_item_targets
        SET confirmed_content = CASE
                WHEN confirmed_content = 'complete' THEN 'metadata'
                ELSE confirmed_content
            END,
            updated_at = ?
        WHERE sync_key = ? AND target_id = ?
        "#,
    )
    .bind(now)
    .bind(sync_key)
    .bind(target_id)
    .execute(&mut *transaction)
    .await
    .context("downgrade target availability on missing blob")?;
    if target_id == CLOUD_TARGET {
        sqlx::query(
            "UPDATE sync_item_blobs SET cloud_available = 0, updated_at = ? \
             WHERE sync_key = ? AND blob_id = ?",
        )
        .bind(now)
        .bind(sync_key)
        .bind(missing_blob_id)
        .execute(&mut *transaction)
        .await
        .context("clear cloud_available for missing Hub blob")?;
    }
    let has_other_complete: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sync_item_targets \
         WHERE sync_key = ? AND confirmed_content = 'complete')",
    )
    .bind(sync_key)
    .fetch_one(&mut *transaction)
    .await
    .context("check remaining complete blob sources")?;
    if !has_other_complete {
        sqlx::query("UPDATE sync_items SET needs_blob_pull = 0, updated_at = ? WHERE sync_key = ?")
            .bind(now)
            .bind(sync_key)
            .execute(&mut *transaction)
            .await
            .context("clear needs_blob_pull when no complete source remains")?;
    }
    transaction
        .commit()
        .await
        .context("commit missing blob source downgrade")?;
    Ok(!has_other_complete)
}

/// Returns `(peer_device_id, remote_seq)` pairs for LAN peers that sent or served `sync_key`.
pub async fn lan_remote_seqs_for_item(
    pool: &SqlitePool,
    sync_key: &str,
) -> Result<Vec<(String, u64)>> {
    let rows: Vec<(String, i64)> = sqlx::query_as(
        "SELECT target_id, remote_seq FROM sync_item_targets \
         WHERE sync_key = ? AND target_id LIKE 'peer:%' AND remote_seq > 0",
    )
    .bind(sync_key)
    .fetch_all(pool)
    .await
    .context("list LAN remote sequences for sync item")?;
    Ok(rows
        .into_iter()
        .filter_map(|(target_id, remote_seq)| {
            let device_id = target_id.strip_prefix("peer:")?.to_owned();
            let seq = u64::try_from(remote_seq).ok().filter(|&v| v > 0)?;
            Some((device_id, seq))
        })
        .collect())
}
