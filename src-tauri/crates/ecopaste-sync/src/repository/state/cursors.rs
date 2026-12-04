use std::collections::HashSet;

use anyhow::{Context, Result};
use chrono::Utc;
use sqlx::SqlitePool;

use super::super::{
    set_state_value, set_state_value_on, state_value, CLOUD_CATCHUP_BEFORE_KEY, CLOUD_CURSOR_KEY,
    CLOUD_WINDOW_HIGH_KEY, HISTORY_BACKFILL_GROUP_KEY, HISTORY_BACKFILL_VERSION, LAST_SUCCESS_KEY,
};
use crate::model::SyncWindowCursor;

pub async fn cloud_window_cursor(pool: &SqlitePool) -> Result<SyncWindowCursor> {
    let synced_seq = state_value(pool, CLOUD_CURSOR_KEY)
        .await?
        .as_deref()
        .unwrap_or("0")
        .parse()
        .context("invalid cloud synced_seq")?;
    let catchup_before = state_value(pool, CLOUD_CATCHUP_BEFORE_KEY)
        .await?
        .filter(|value| !value.is_empty())
        .map(|value| value.parse().context("invalid cloud catchup_before"))
        .transpose()?;
    let window_high: u64 = state_value(pool, CLOUD_WINDOW_HIGH_KEY)
        .await?
        .as_deref()
        .unwrap_or("0")
        .parse()
        .context("invalid cloud window_high")?;
    Ok(SyncWindowCursor {
        synced_seq,
        catchup_before,
        window_high: window_high.max(synced_seq),
    })
}

pub async fn update_cloud_window_cursor(pool: &SqlitePool, window: SyncWindowCursor) -> Result<()> {
    let mut transaction = pool.begin().await.context("begin updating cloud window")?;
    set_state_value_on(
        &mut transaction,
        CLOUD_CURSOR_KEY,
        &window.synced_seq.to_string(),
    )
    .await?;
    set_state_value_on(
        &mut transaction,
        CLOUD_WINDOW_HIGH_KEY,
        &window.window_high.to_string(),
    )
    .await?;
    match window.catchup_before {
        Some(before) => {
            set_state_value_on(
                &mut transaction,
                CLOUD_CATCHUP_BEFORE_KEY,
                &before.to_string(),
            )
            .await?;
        }
        None => {
            sqlx::query("DELETE FROM sync_state WHERE key = ?")
                .bind(CLOUD_CATCHUP_BEFORE_KEY)
                .execute(&mut *transaction)
                .await
                .context("clear cloud catchup_before")?;
        }
    }
    transaction
        .commit()
        .await
        .context("commit cloud window update")?;
    Ok(())
}

/// Returns whether this sync space has completed its one-time local history backfill.
pub async fn history_backfill_completed(pool: &SqlitePool, group_id: &str) -> Result<bool> {
    let expected = format!("{HISTORY_BACKFILL_VERSION}:{group_id}");
    Ok(state_value(pool, HISTORY_BACKFILL_GROUP_KEY)
        .await?
        .as_deref()
        == Some(expected.as_str()))
}

/// Marks the one-time local history backfill complete for the current sync space.
pub async fn mark_history_backfill_completed(pool: &SqlitePool, group_id: &str) -> Result<()> {
    set_state_value(
        pool,
        HISTORY_BACKFILL_GROUP_KEY,
        &format!("{HISTORY_BACKFILL_VERSION}:{group_id}"),
    )
    .await
}

pub async fn mark_success(pool: &SqlitePool) -> Result<()> {
    set_state_value(pool, LAST_SUCCESS_KEY, &Utc::now().to_rfc3339()).await
}

pub async fn last_success(pool: &SqlitePool) -> Result<Option<String>> {
    state_value(pool, LAST_SUCCESS_KEY).await
}

pub async fn live_sync_blob_ids(pool: &SqlitePool) -> Result<HashSet<String>> {
    let ids = sqlx::query_scalar::<_, String>(
        r#"
        SELECT blob_id FROM sync_item_blobs
        WHERE encrypted_path <> '' AND (source_path IS NULL OR stream_nonce IS NULL)
        UNION
        SELECT blob_id FROM sync_source_icon_uploads
        WHERE source_path IS NULL OR stream_nonce IS NULL
        "#,
    )
    .fetch_all(pool)
    .await
    .context("list live local sync staging references")?;
    Ok(ids.into_iter().collect())
}

/// Drops non-deleted sync metadata rows whose local clipboard record was evicted and that are
/// no longer needed for outbound delivery. Tombstones stay so deletion propagates across devices.
pub async fn prune_released_items(
    pool: &SqlitePool,
    cloud_enabled: bool,
    limit: u32,
) -> Result<u64> {
    let rows = sqlx::query_scalar::<_, String>(
        r#"
        SELECT s.sync_key
        FROM sync_items s
        WHERE s.item_id IS NULL
          AND s.deleted = 0
          AND s.is_present = 1
          AND s.prep_state = 'ready'
          AND s.needs_apply = 0
          AND s.needs_blob_pull = 0
          AND NOT (
              s.origin = 'local'
              AND julianday(s.updated_at) > julianday('now', '-24 hours')
              AND (
                  (
                      ?
                      AND (
                          (
                              s.local_seq > 0
                              AND NOT EXISTS (
                                  SELECT 1 FROM sync_item_targets t
                                  WHERE t.sync_key = s.sync_key
                                    AND t.target_id = 'cloud'
                                    AND t.pushed_local_seq >= s.local_seq
                              )
                          )
                          OR (
                              s.cloud_blob_policy IN ('auto', 'requested')
                              AND EXISTS (
                                  SELECT 1 FROM sync_item_blobs b
                                  WHERE b.sync_key = s.sync_key
                                    AND b.optional = 0
                                    AND b.cloud_available = 0
                                    AND b.local_available = 1
                              )
                          )
                      )
                  )
                  OR (
                      s.local_seq > 0
                      AND EXISTS (
                          SELECT 1 FROM sync_peers p
                          LEFT JOIN sync_item_targets t
                            ON t.sync_key = s.sync_key AND t.target_id = ('peer:' || p.device_id)
                          WHERE t.target_id IS NULL OR t.pushed_local_seq < s.local_seq
                      )
                  )
              )
          )
        ORDER BY s.updated_at ASC
        LIMIT ?
        "#,
    )
    .bind(cloud_enabled)
    .bind(i64::from(limit.max(1)))
    .fetch_all(pool)
    .await
    .context("list released sync items")?;
    if rows.is_empty() {
        return Ok(0);
    }
    let mut query = sqlx::QueryBuilder::new("DELETE FROM sync_items WHERE sync_key IN (");
    let mut separated = query.separated(", ");
    for sync_key in &rows {
        separated.push_bind(sync_key);
    }
    query.push(")");
    let result = query
        .build()
        .execute(pool)
        .await
        .context("delete released sync items")?;
    Ok(result.rows_affected())
}

pub async fn clear_group_state(pool: &SqlitePool) -> Result<()> {
    let mut transaction = pool.begin().await.context("begin clearing sync state")?;
    // Remove un-downloaded remote file placeholders before dropping sync_items.
    sqlx::query(
        "DELETE FROM clipboard_items \
         WHERE id IN (SELECT item_id FROM sync_items WHERE remote_file_state IS NOT NULL)",
    )
    .execute(&mut *transaction)
    .await
    .context("remove remote file placeholders before clearing sync state")?;
    clear_group_runtime_on(&mut transaction).await?;
    transaction
        .commit()
        .await
        .context("commit clearing sync state")?;
    Ok(())
}

/// Drops transport state restored from a history backup while retaining materialized local data.
pub async fn clear_imported_group_state(
    pool: &SqlitePool,
    current_origin_sequence: Option<u64>,
) -> Result<u64> {
    let mut transaction = pool
        .begin()
        .await
        .context("begin clearing imported sync state")?;
    let removed_remote_items = sqlx::query(
        "DELETE FROM clipboard_items \
         WHERE id IN (SELECT item_id FROM sync_items WHERE remote_file_state IS NOT NULL)",
    )
    .execute(&mut *transaction)
    .await
    .context("remove imported remote file metadata")?
    .rows_affected();
    clear_group_runtime_on(&mut transaction).await?;
    if let Some(sequence) = current_origin_sequence {
        set_state_value_on(&mut transaction, "origin_sequence", &sequence.to_string()).await?;
    } else {
        sqlx::query("DELETE FROM sync_state WHERE key = 'origin_sequence'")
            .execute(&mut *transaction)
            .await
            .context("clear imported sync origin sequence")?;
    }
    transaction
        .commit()
        .await
        .context("commit clearing imported sync state")?;
    Ok(removed_remote_items)
}

async fn clear_group_runtime_on(
    transaction: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
) -> Result<()> {
    for statement in [
        "DELETE FROM source_app_sync_aliases",
        "DELETE FROM sync_source_icon_uploads",
        "DELETE FROM sync_active_transfers",
        "DELETE FROM sync_peer_connections",
        "DELETE FROM sync_target_cursors",
        "DELETE FROM sync_item_targets",
        "DELETE FROM sync_item_blobs",
        "DELETE FROM sync_item_payloads",
        "DELETE FROM sync_items",
        "DELETE FROM sync_content_objects",
        "DELETE FROM sync_peers",
        "DELETE FROM sync_removed_peers",
        "DELETE FROM sync_state WHERE key <> 'origin_sequence'",
    ] {
        sqlx::query(statement)
            .execute(&mut **transaction)
            .await
            .with_context(|| format!("run {statement}"))?;
    }
    Ok(())
}

fn rewrite_resource_path(
    raw: &str,
    old_resources: &std::path::Path,
    new_resources: &std::path::Path,
) -> Option<String> {
    let relative = std::path::Path::new(raw).strip_prefix(old_resources).ok()?;
    Some(new_resources.join(relative).to_string_lossy().into_owned())
}

/// Rewrites queued sync blob and source-path prefixes after moving the local storage directory.
pub async fn rebase_sync_resource_paths(
    pool: &SqlitePool,
    old_resources: &std::path::Path,
    new_resources: &std::path::Path,
) -> Result<()> {
    let mut transaction = pool
        .begin()
        .await
        .context("begin rebasing sync resource paths")?;
    let now = Utc::now();
    for (select_sql, update_sql) in [
        (
            "SELECT rowid, encrypted_path, source_path FROM sync_item_blobs",
            "UPDATE sync_item_blobs SET encrypted_path = ?, source_path = ?, updated_at = ? WHERE rowid = ?",
        ),
        (
            "SELECT rowid, encrypted_path, source_path FROM sync_source_icon_uploads",
            "UPDATE sync_source_icon_uploads SET encrypted_path = ?, source_path = ?, updated_at = ? WHERE rowid = ?",
        ),
    ] {
        let rows = sqlx::query_as::<_, (i64, String, Option<String>)>(select_sql)
            .fetch_all(&mut *transaction)
            .await
            .context("list queued sync resource paths")?;
        for (rowid, encrypted_path, source_path) in rows {
            let next_encrypted =
                rewrite_resource_path(&encrypted_path, old_resources, new_resources);
            let next_source = source_path
                .as_deref()
                .and_then(|value| rewrite_resource_path(value, old_resources, new_resources));
            if next_encrypted.is_none() && next_source.is_none() {
                continue;
            }
            sqlx::query(update_sql)
                .bind(next_encrypted.as_deref().unwrap_or(&encrypted_path))
                .bind(next_source.as_deref().or(source_path.as_deref()))
                .bind(now)
                .bind(rowid)
                .execute(&mut *transaction)
                .await
                .context("rebase queued sync resource paths")?;
        }
    }
    transaction
        .commit()
        .await
        .context("commit rebasing sync resource paths")?;
    Ok(())
}
