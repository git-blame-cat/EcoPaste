use std::collections::HashMap;

use anyhow::{Context, Result};
use chrono::Utc;
use ecopaste_sync_protocol::{AcceptedItem, LanContentLevel, LanItemAck};
use sqlx::{SqliteConnection, SqlitePool};

use crate::repository::CLOUD_TARGET;

/// Per-target monotonic outbound push watermarks; zero unpushed ready items exist at or below
/// each cursor for its corresponding lane.
#[derive(Debug, Clone, Copy, Default)]
pub(in crate::repository) struct TargetPushCursors {
    pub realtime: i64,
    pub backfill: i64,
}

/// Reads the persisted outbound push watermarks for one target (`'cloud'` or `'peer:<id>'`).
pub(in crate::repository) async fn load_target_push_cursors(
    pool: &SqlitePool,
    target_id: &str,
) -> Result<TargetPushCursors> {
    let row: Option<(i64, i64)> = sqlx::query_as(
        "SELECT realtime_push_cursor, backfill_push_cursor FROM sync_target_cursors WHERE target_id = ?",
    )
    .bind(target_id)
    .fetch_optional(pool)
    .await
    .context("read sync target push cursors")?;
    Ok(row
        .map(|(realtime, backfill)| TargetPushCursors {
            realtime: realtime.max(0),
            backfill: backfill.max(0),
        })
        .unwrap_or_default())
}

/// Reads persisted outbound push watermarks for one target inside an active transaction.
async fn load_target_push_cursors_on(
    connection: &mut SqliteConnection,
    target_id: &str,
) -> Result<TargetPushCursors> {
    let row: Option<(i64, i64)> = sqlx::query_as(
        "SELECT realtime_push_cursor, backfill_push_cursor FROM sync_target_cursors WHERE target_id = ?",
    )
    .bind(target_id)
    .fetch_optional(&mut *connection)
    .await
    .context("read sync target push cursors in transaction")?;
    Ok(row
        .map(|(realtime, backfill)| TargetPushCursors {
            realtime: realtime.max(0),
            backfill: backfill.max(0),
        })
        .unwrap_or_default())
}

/// Rewinds cached push watermarks when an older `local_seq` becomes ready or is manually re-queued.
pub(super) async fn rewind_push_cursors_on(
    connection: &mut SqliteConnection,
    target_id: Option<&str>,
    local_seq: i64,
    now: chrono::DateTime<Utc>,
) -> Result<()> {
    if local_seq <= 0 {
        return Ok(());
    }
    let rewind_to = local_seq.saturating_sub(1);
    if let Some(target_id) = target_id {
        sqlx::query(
            r#"
            UPDATE sync_target_cursors
            SET realtime_push_cursor = MIN(realtime_push_cursor, ?),
                backfill_push_cursor = MIN(backfill_push_cursor, ?),
                updated_at = ?
            WHERE target_id = ?
              AND (realtime_push_cursor >= ? OR backfill_push_cursor >= ?)
            "#,
        )
        .bind(rewind_to)
        .bind(rewind_to)
        .bind(now)
        .bind(target_id)
        .bind(local_seq)
        .bind(local_seq)
        .execute(&mut *connection)
        .await
        .context("rewind single sync target push cursor")?;
    } else {
        sqlx::query(
            r#"
            UPDATE sync_target_cursors
            SET realtime_push_cursor = MIN(realtime_push_cursor, ?),
                backfill_push_cursor = MIN(backfill_push_cursor, ?),
                updated_at = ?
            WHERE realtime_push_cursor >= ? OR backfill_push_cursor >= ?
            "#,
        )
        .bind(rewind_to)
        .bind(rewind_to)
        .bind(now)
        .bind(local_seq)
        .bind(local_seq)
        .execute(&mut *connection)
        .await
        .context("rewind all sync target push cursors")?;
    }
    Ok(())
}

/// Advances one target's push watermark monotonically when a lane has drained past `new_cursor`.
async fn advance_target_push_cursor_on(
    connection: &mut SqliteConnection,
    target_id: &str,
    realtime_cursor: i64,
    backfill_cursor: i64,
    now: chrono::DateTime<Utc>,
) -> Result<()> {
    sqlx::query(
        r#"
        INSERT INTO sync_target_cursors (
            target_id, realtime_push_cursor, backfill_push_cursor, created_at, updated_at
        ) VALUES (?, ?, ?, ?, ?)
        ON CONFLICT(target_id) DO UPDATE SET
            realtime_push_cursor = MAX(sync_target_cursors.realtime_push_cursor, excluded.realtime_push_cursor),
            backfill_push_cursor = MAX(sync_target_cursors.backfill_push_cursor, excluded.backfill_push_cursor),
            updated_at = excluded.updated_at
        "#,
    )
    .bind(target_id)
    .bind(realtime_cursor.max(0))
    .bind(backfill_cursor.max(0))
    .bind(now)
    .bind(now)
    .execute(&mut *connection)
    .await
    .context("advance sync target push cursor")?;
    Ok(())
}

/// Advances both realtime and backfill cursors for `target_id` inside the ack commit transaction
/// up to just below the lowest still-unpushed ready item (or the lane max when drained).
pub(super) async fn try_advance_target_cursors_after_ack_on(
    connection: &mut SqliteConnection,
    target_id: &str,
    now: chrono::DateTime<Utc>,
) -> Result<()> {
    let current = load_target_push_cursors_on(connection, target_id).await?;
    let next_realtime =
        compute_lane_cursor_on(connection, target_id, current.realtime, true).await?;
    let next_backfill =
        compute_lane_cursor_on(connection, target_id, current.backfill, false).await?;
    if next_realtime > current.realtime || next_backfill > current.backfill {
        advance_target_push_cursor_on(connection, target_id, next_realtime, next_backfill, now)
            .await?;
    }
    Ok(())
}

async fn compute_lane_cursor_on(
    connection: &mut SqliteConnection,
    target_id: &str,
    current_cursor: i64,
    realtime: bool,
) -> Result<i64> {
    let min_unpushed: Option<i64> = if realtime {
        sqlx::query_scalar(
            r#"
            SELECT MIN(s.local_seq)
            FROM sync_items s
            LEFT JOIN sync_item_targets t
              ON t.sync_key = s.sync_key AND t.target_id = ?
            WHERE s.prep_state = 'ready'
              AND s.has_payload = 1
              AND s.item_key IS NOT NULL
              AND s.local_seq > 0
              AND s.local_seq > ?
              AND (s.history_backfill = 0 OR s.manual_share = 1)
              AND (t.target_id IS NULL OR t.pushed_local_seq < s.local_seq)
            "#,
        )
        .bind(target_id)
        .bind(current_cursor)
        .fetch_one(&mut *connection)
        .await
        .context("check remaining unpushed realtime sync items")?
    } else {
        sqlx::query_scalar(
            r#"
            SELECT MIN(s.local_seq)
            FROM sync_items s
            LEFT JOIN sync_item_targets t
              ON t.sync_key = s.sync_key AND t.target_id = ?
            WHERE s.prep_state = 'ready'
              AND s.has_payload = 1
              AND s.item_key IS NOT NULL
              AND s.local_seq > 0
              AND s.local_seq > ?
              AND s.history_backfill = 1
              AND s.manual_share = 0
              AND (t.target_id IS NULL OR t.pushed_local_seq < s.local_seq)
            "#,
        )
        .bind(target_id)
        .bind(current_cursor)
        .fetch_one(&mut *connection)
        .await
        .context("check remaining unpushed backfill sync items")?
    };

    if let Some(min_seq) = min_unpushed {
        return Ok(current_cursor.max(min_seq.saturating_sub(1)));
    }

    let max_seq: Option<i64> = if realtime {
        sqlx::query_scalar(
            r#"
            SELECT MAX(local_seq)
            FROM sync_items
            WHERE prep_state = 'ready'
              AND has_payload = 1
              AND item_key IS NOT NULL
              AND local_seq > 0
              AND local_seq > ?
              AND (history_backfill = 0 OR manual_share = 1)
            "#,
        )
        .bind(current_cursor)
        .fetch_one(&mut *connection)
        .await
        .context("read max ready realtime local_seq")?
    } else {
        sqlx::query_scalar(
            r#"
            SELECT MAX(local_seq)
            FROM sync_items
            WHERE prep_state = 'ready'
              AND has_payload = 1
              AND item_key IS NOT NULL
              AND local_seq > 0
              AND local_seq > ?
              AND history_backfill = 1
              AND manual_share = 0
            "#,
        )
        .bind(current_cursor)
        .fetch_one(&mut *connection)
        .await
        .context("read max ready backfill local_seq")?
    };
    Ok(current_cursor.max(max_seq.unwrap_or(current_cursor)))
}

/// Applies accepted Hub CAS writes, advancing `hub_rev` and immediately confirming inline items.
pub async fn record_cloud_accepted(
    pool: &SqlitePool,
    accepted: &[AcceptedItem],
    pushed_local_seqs: &HashMap<String, u64>,
) -> Result<()> {
    if accepted.is_empty() {
        return Ok(());
    }
    let mut transaction = pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .context("begin recording cloud accepted items")?;
    let now = Utc::now();
    for item in accepted {
        let pushed_seq = pushed_local_seqs.get(&item.item_key).copied().unwrap_or(0);
        let row: Option<(String, bool)> =
            sqlx::query_as("SELECT sync_key, deleted FROM sync_items WHERE item_key = ?")
                .bind(&item.item_key)
                .fetch_optional(&mut *transaction)
                .await
                .context("lookup accepted sync item")?;
        let Some((sync_key, deleted)) = row else {
            continue;
        };
        sqlx::query("UPDATE sync_items SET hub_rev = ?, updated_at = ? WHERE sync_key = ?")
            .bind(i64::try_from(item.hub_rev).unwrap_or(i64::MAX))
            .bind(now)
            .bind(&sync_key)
            .execute(&mut *transaction)
            .await
            .context("update item hub_rev")?;

        if !deleted && !item.available_blob_ids.is_empty() {
            let mut mark = sqlx::QueryBuilder::new(
                "UPDATE sync_item_blobs SET cloud_available = 1, updated_at = ",
            );
            mark.push_bind(now)
                .push(" WHERE sync_key = ")
                .push_bind(&sync_key)
                .push(" AND blob_id IN (");
            let mut separated = mark.separated(", ");
            for blob_id in &item.available_blob_ids {
                separated.push_bind(blob_id);
            }
            mark.push(")");
            mark.build()
                .execute(&mut *transaction)
                .await
                .context("mark already-stored cloud blobs available on acceptance")?;
        }

        let missing_cloud_blobs: i64 = if deleted {
            0
        } else {
            sqlx::query_scalar(
                "SELECT COUNT(*) FROM sync_item_blobs WHERE sync_key = ? AND optional = 0 AND cloud_available = 0",
            )
            .bind(&sync_key)
            .fetch_one(&mut *transaction)
            .await
            .context("count unuploaded cloud blobs")?
        };
        let confirmed_content = if missing_cloud_blobs == 0 {
            "complete"
        } else {
            "metadata"
        };
        let pushed_i64 = i64::try_from(pushed_seq).unwrap_or(i64::MAX);
        sqlx::query(
            r#"
            INSERT INTO sync_item_targets (
                sync_key, target_id, confirmed_content,
                pushed_local_seq, last_error, created_at, updated_at
            ) VALUES (?, 'cloud', ?, ?, NULL, ?, ?)
            ON CONFLICT(sync_key, target_id) DO UPDATE SET
                confirmed_content = CASE
                    WHEN excluded.confirmed_content = 'complete' THEN 'complete'
                    WHEN sync_item_targets.confirmed_content = 'complete' AND excluded.confirmed_content = 'metadata'
                    THEN 'metadata'
                    ELSE excluded.confirmed_content
                END,
                pushed_local_seq = MAX(sync_item_targets.pushed_local_seq, excluded.pushed_local_seq),
                last_error = NULL,
                updated_at = excluded.updated_at
            "#,
        )
        .bind(&sync_key)
        .bind(confirmed_content)
        .bind(pushed_i64)
        .bind(now)
        .bind(now)
        .execute(&mut *transaction)
        .await
        .context("update cloud target after accepted write")?;
    }
    try_advance_target_cursors_after_ack_on(&mut transaction, CLOUD_TARGET, now).await?;
    transaction
        .commit()
        .await
        .context("commit cloud accepted items")?;
    Ok(())
}

/// Applies LAN peer acknowledgements (inline from `LanSynced` or async from `AckLanItems`).
pub async fn record_lan_acks(
    pool: &SqlitePool,
    target_id: &str,
    acks: &[LanItemAck],
) -> Result<()> {
    if acks.is_empty() {
        return Ok(());
    }
    let mut transaction = pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .context("begin recording LAN acks")?;
    let now = Utc::now();
    for ack in acks {
        let sync_key: Option<String> =
            sqlx::query_scalar("SELECT sync_key FROM sync_items WHERE item_key = ?")
                .bind(&ack.item_key)
                .fetch_optional(&mut *transaction)
                .await
                .context("lookup acked LAN sync item")?;
        let Some(sync_key) = sync_key else {
            continue;
        };
        let ack_seq = i64::try_from(ack.local_seq).unwrap_or(i64::MAX);
        let confirmed_content = match ack.level {
            LanContentLevel::Complete => "complete",
            LanContentLevel::Metadata => "metadata",
        };
        sqlx::query(
            r#"
            INSERT INTO sync_item_targets (
                sync_key, target_id, confirmed_content,
                pushed_local_seq, last_error, created_at, updated_at
            ) VALUES (?, ?, ?, ?, NULL, ?, ?)
            ON CONFLICT(sync_key, target_id) DO UPDATE SET
                confirmed_content = CASE
                    WHEN excluded.confirmed_content = 'complete' THEN 'complete'
                    WHEN sync_item_targets.confirmed_content = 'complete'
                         AND sync_item_targets.pushed_local_seq >= excluded.pushed_local_seq
                    THEN 'complete'
                    ELSE excluded.confirmed_content
                END,
                pushed_local_seq = MAX(sync_item_targets.pushed_local_seq, excluded.pushed_local_seq),
                last_error = NULL,
                updated_at = excluded.updated_at
            "#,
        )
        .bind(&sync_key)
        .bind(target_id)
        .bind(confirmed_content)
        .bind(ack_seq)
        .bind(now)
        .bind(now)
        .execute(&mut *transaction)
        .await
        .context("update LAN peer target ack")?;
    }
    try_advance_target_cursors_after_ack_on(&mut transaction, target_id, now).await?;
    transaction.commit().await.context("commit LAN acks")?;
    Ok(())
}
