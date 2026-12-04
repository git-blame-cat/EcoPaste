use anyhow::{Context, Result};
use chrono::Utc;
use sqlx::SqlitePool;

use super::cursors::rewind_push_cursors_on;
use crate::repository::CLOUD_TARGET;

/// Returns whether this item has an unpushed control-plane change or terminal prep error.
pub async fn has_pending_control_delivery(
    pool: &SqlitePool,
    sync_key: &str,
    cloud: bool,
    online_peer_ids: &[String],
) -> Result<bool> {
    let Some((local_seq, has_snapshot, has_prep_error)): Option<(i64, bool, bool)> =
        sqlx::query_as(
            "SELECT local_seq, (has_payload <> 0), (prep_error IS NOT NULL) \
             FROM sync_items WHERE sync_key = ?",
        )
        .bind(sync_key)
        .fetch_optional(pool)
        .await
        .context("read sync item local_seq for manual control check")?
    else {
        return Ok(false);
    };
    if has_prep_error {
        return Ok(true);
    }
    if !has_snapshot || local_seq <= 0 {
        return Ok(false);
    }
    if cloud {
        let pushed: i64 = sqlx::query_scalar(
            "SELECT COALESCE(pushed_local_seq, 0) FROM sync_item_targets \
             WHERE sync_key = ? AND target_id = 'cloud'",
        )
        .bind(sync_key)
        .fetch_optional(pool)
        .await?
        .unwrap_or(0);
        return Ok(pushed < local_seq);
    }
    if online_peer_ids.is_empty() {
        return Ok(false);
    }
    for peer_id in online_peer_ids {
        let target_id = format!("peer:{peer_id}");
        let pushed: i64 = sqlx::query_scalar(
            "SELECT COALESCE(pushed_local_seq, 0) FROM sync_item_targets \
             WHERE sync_key = ? AND target_id = ?",
        )
        .bind(sync_key)
        .bind(&target_id)
        .fetch_optional(pool)
        .await?
        .unwrap_or(0);
        if pushed < local_seq {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Promotes an item for manual delivery, sets `cloud_blob_policy = 'requested'` for Cloud
/// attachment requests, ensures a positive `local_seq` when Control-Plane metadata still needs
/// pushing, and clears target errors.
pub async fn request_item_delivery(
    pool: &SqlitePool,
    item_id: &str,
    cloud: bool,
    request_blobs: bool,
) -> Result<bool> {
    let mut transaction = pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .context("begin manual item delivery request")?;
    let Some((sync_key, current_local_seq, has_prep_error)): Option<(String, i64, bool)> =
        sqlx::query_as(
            "SELECT sync_key, local_seq, (prep_error IS NOT NULL) \
             FROM sync_items WHERE item_id = ?",
        )
        .bind(item_id)
        .fetch_optional(&mut *transaction)
        .await
        .context("find sync_key for manual delivery")?
    else {
        transaction.rollback().await.ok();
        return Ok(false);
    };
    let now = Utc::now();

    if has_prep_error {
        let local_seq = ecopaste_core::db::sync_items::next_local_seq_on(&mut transaction).await?;
        sqlx::query(
            r#"
            UPDATE sync_items
            SET local_seq = ?,
                history_backfill = 0,
                manual_share = MAX(manual_share, ?),
                cloud_blob_policy = CASE
                    WHEN ? <> 0 THEN 'requested'
                    ELSE cloud_blob_policy
                END,
                prep_state = CASE
                    WHEN prep_state = 'pending_content' THEN 'pending_content'
                    ELSE 'pending_state'
                END,
                prep_error = NULL,
                prep_attempts = 0,
                next_prep_at = NULL,
                updated_at = ?
            WHERE sync_key = ?
            "#,
        )
        .bind(local_seq)
        .bind(request_blobs)
        .bind(i64::from(cloud && request_blobs))
        .bind(now)
        .bind(&sync_key)
        .execute(&mut *transaction)
        .await
        .context("requeue item after terminal prep error")?;
        transaction
            .commit()
            .await
            .context("commit manual prep retry request")?;
        return Ok(true);
    }

    if cloud {
        let existing_cloud: Option<(String, i64)> = sqlx::query_as(
            "SELECT confirmed_content, pushed_local_seq FROM sync_item_targets \
             WHERE sync_key = ? AND target_id = 'cloud'",
        )
        .bind(&sync_key)
        .fetch_optional(&mut *transaction)
        .await
        .context("check existing cloud target for manual delivery")?;

        let cloud_metadata_current = existing_cloud
            .as_ref()
            .is_some_and(|(confirmed, pushed)| confirmed != "none" && *pushed >= current_local_seq);
        let local_seq = if cloud_metadata_current || current_local_seq > 0 {
            current_local_seq
        } else {
            ecopaste_core::db::sync_items::next_local_seq_on(&mut transaction).await?
        };
        if request_blobs {
            sqlx::query(
                "UPDATE sync_items SET local_seq = ?, history_backfill = 0, manual_share = 1, \
                 cloud_blob_policy = 'requested', updated_at = ? WHERE sync_key = ?",
            )
            .bind(local_seq)
            .bind(now)
            .bind(&sync_key)
            .execute(&mut *transaction)
            .await
            .context("promote item priority for manual cloud delivery")?;
        } else {
            sqlx::query(
                "UPDATE sync_items SET local_seq = ?, history_backfill = 0, updated_at = ? \
                 WHERE sync_key = ?",
            )
            .bind(local_seq)
            .bind(now)
            .bind(&sync_key)
            .execute(&mut *transaction)
            .await
            .context("promote item priority for manual cloud metadata retry")?;
        }

        if cloud_metadata_current {
            sqlx::query(
                "UPDATE sync_item_targets SET last_error = NULL, updated_at = ? \
                 WHERE sync_key = ? AND target_id = 'cloud'",
            )
            .bind(now)
            .bind(&sync_key)
            .execute(&mut *transaction)
            .await
            .context("clear cloud error for metadata-confirmed manual delivery")?;
        } else {
            sqlx::query(
                r#"
                UPDATE sync_item_targets
                SET pushed_local_seq = CASE
                        WHEN confirmed_content = 'complete' AND ? <> 0 THEN pushed_local_seq
                        ELSE 0
                    END,
                    last_error = NULL,
                    updated_at = ?
                WHERE sync_key = ? AND target_id = 'cloud'
                "#,
            )
            .bind(i64::from(request_blobs))
            .bind(now)
            .bind(&sync_key)
            .execute(&mut *transaction)
            .await
            .context("reset cloud target push watermark for manual delivery")?;
        }
        rewind_push_cursors_on(&mut transaction, None, local_seq, now).await?;
    } else {
        let local_seq = if current_local_seq > 0 {
            current_local_seq
        } else {
            ecopaste_core::db::sync_items::next_local_seq_on(&mut transaction).await?
        };
        sqlx::query(
            "UPDATE sync_items SET local_seq = ?, history_backfill = 0, manual_share = MAX(manual_share, ?), \
             updated_at = ? WHERE sync_key = ?",
        )
        .bind(local_seq)
        .bind(request_blobs)
        .bind(now)
        .bind(&sync_key)
        .execute(&mut *transaction)
        .await
        .context("promote item priority for manual LAN delivery")?;

        sqlx::query(
            r#"
            UPDATE sync_item_targets
            SET pushed_local_seq = CASE
                    WHEN confirmed_content = 'complete' AND ? <> 0 THEN pushed_local_seq
                    ELSE 0
                END,
                last_error = NULL,
                updated_at = ?
            WHERE sync_key = ?
              AND target_id LIKE 'peer:%'
            "#,
        )
        .bind(i64::from(request_blobs))
        .bind(now)
        .bind(&sync_key)
        .execute(&mut *transaction)
        .await
        .context("requeue LAN peers for manual delivery")?;
        rewind_push_cursors_on(&mut transaction, None, local_seq, now).await?;
    }

    transaction
        .commit()
        .await
        .context("commit manual item delivery request")?;
    Ok(true)
}

pub async fn cancel_delivery(pool: &SqlitePool, target_id: &str, sync_key: &str) -> Result<()> {
    set_terminal_delivery_policy(pool, target_id, sync_key, "canceled", "transfer canceled").await
}

pub async fn block_delivery(
    pool: &SqlitePool,
    target_id: &str,
    sync_key: &str,
    error: &str,
) -> Result<()> {
    set_terminal_delivery_policy(pool, target_id, sync_key, "blocked", error).await
}

/// Records a terminal local snapshot preparation error (such as exceeding `MAX_FRAME_BYTES`) on
/// `sync_items` without forging `sync_item_targets.pushed_local_seq` or blocking subsequent items.
///
/// When `reset_local_seq_to_zero` is `false` (caught before overwriting a previously committed
/// snapshot), `local_seq` falls back to the highest already-pushed sequence so healthy earlier
/// snapshots stay reachable while unpushed oversized edits exit the outbound queue. When `true`
/// (fallback for a persisted oversized ciphertext), `local_seq` is cleared to `0`.
pub async fn record_terminal_prep_error(
    pool: &SqlitePool,
    sync_key: &str,
    expected_local_seq: Option<i64>,
    error: &str,
    reset_local_seq_to_zero: bool,
) -> Result<bool> {
    let mut transaction = pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .context("begin recording terminal sync prep error")?;
    let current_seq: Option<i64> =
        sqlx::query_scalar("SELECT local_seq FROM sync_items WHERE sync_key = ?")
            .bind(sync_key)
            .fetch_optional(&mut *transaction)
            .await
            .context("read local_seq before recording terminal sync prep error")?;
    let Some(current_seq) = current_seq else {
        transaction.rollback().await.ok();
        return Ok(false);
    };
    if expected_local_seq.is_some_and(|expected| current_seq != expected) {
        transaction.rollback().await.ok();
        return Ok(false);
    }

    let fallback_seq = if reset_local_seq_to_zero {
        0
    } else {
        let max_pushed: i64 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(pushed_local_seq), 0) FROM sync_item_targets WHERE sync_key = ?",
        )
        .bind(sync_key)
        .fetch_one(&mut *transaction)
        .await
        .context("read max pushed_local_seq for terminal sync prep error")?;
        current_seq.min(max_pushed)
    };
    let now = Utc::now();
    sqlx::query(
        r#"
        UPDATE sync_items
        SET prep_state = 'ready',
            prep_error = ?,
            prep_attempts = 0,
            next_prep_at = NULL,
            manual_share = 0,
            local_seq = ?,
            updated_at = ?
        WHERE sync_key = ?
        "#,
    )
    .bind(error)
    .bind(fallback_seq)
    .bind(now)
    .bind(sync_key)
    .execute(&mut *transaction)
    .await
    .context("record terminal sync prep error")?;
    transaction
        .commit()
        .await
        .context("commit terminal sync prep error")?;
    Ok(true)
}

async fn set_terminal_delivery_policy(
    pool: &SqlitePool,
    target_id: &str,
    sync_key: &str,
    policy: &str,
    error: &str,
) -> Result<()> {
    let mut transaction = pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .context("begin updating terminal sync delivery policy")?;
    let now = Utc::now();
    let existing_confirmed: Option<String> = sqlx::query_scalar(
        "SELECT confirmed_content FROM sync_item_targets WHERE sync_key = ? AND target_id = ?",
    )
    .bind(sync_key)
    .bind(target_id)
    .fetch_optional(&mut *transaction)
    .await
    .context("read confirmed content before updating terminal delivery policy")?;
    if existing_confirmed.as_deref() == Some("complete") {
        sqlx::query(
            "UPDATE sync_item_targets SET last_error = NULL, updated_at = ? \
             WHERE sync_key = ? AND target_id = ?",
        )
        .bind(now)
        .bind(sync_key)
        .bind(target_id)
        .execute(&mut *transaction)
        .await
        .context("clear error on already-complete sync target")?;
        transaction
            .commit()
            .await
            .context("commit already-complete sync target cleanup")?;
        return Ok(());
    }

    if target_id == CLOUD_TARGET {
        sqlx::query(
            "UPDATE sync_items SET cloud_blob_policy = ?, manual_share = 0, updated_at = ? \
             WHERE sync_key = ?",
        )
        .bind(policy)
        .bind(now)
        .bind(sync_key)
        .execute(&mut *transaction)
        .await
        .context("update sync item cloud_blob_policy")?;
    }

    sqlx::query(
        r#"
        INSERT INTO sync_item_targets (
            sync_key, target_id, confirmed_content,
            last_error, created_at, updated_at
        ) VALUES (?, ?, 'none', ?, ?, ?)
        ON CONFLICT(sync_key, target_id) DO UPDATE SET
            last_error = excluded.last_error,
            updated_at = excluded.updated_at
        "#,
    )
    .bind(sync_key)
    .bind(target_id)
    .bind(error)
    .bind(now)
    .bind(now)
    .execute(&mut *transaction)
    .await
    .context("record terminal sync delivery error")?;
    transaction
        .commit()
        .await
        .context("commit terminal sync delivery policy")?;
    Ok(())
}

pub async fn mark_delivery_error(
    pool: &SqlitePool,
    target_id: &str,
    sync_keys: &[String],
    error: &str,
) -> Result<()> {
    if sync_keys.is_empty() {
        return Ok(());
    }
    let now = Utc::now();
    for sync_key in sync_keys {
        sqlx::query(
            r#"
            INSERT INTO sync_item_targets (
                sync_key, target_id, confirmed_content,
                last_error, attempts, last_attempt_at, created_at, updated_at
            ) VALUES (?, ?, 'none', ?, 1, ?, ?, ?)
            ON CONFLICT(sync_key, target_id) DO UPDATE SET
                last_error = excluded.last_error,
                attempts = sync_item_targets.attempts + 1,
                last_attempt_at = excluded.last_attempt_at,
                updated_at = excluded.updated_at
            "#,
        )
        .bind(sync_key)
        .bind(target_id)
        .bind(error)
        .bind(now)
        .bind(now)
        .bind(now)
        .execute(pool)
        .await
        .context("record sync delivery error")?;
    }
    Ok(())
}

pub async fn is_delivery_canceled(
    pool: &SqlitePool,
    target_id: &str,
    sync_key: &str,
) -> Result<bool> {
    if target_id != CLOUD_TARGET {
        return Ok(false);
    }
    let canceled: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sync_items WHERE sync_key = ? AND cloud_blob_policy IN ('canceled', 'blocked'))",
    )
    .bind(sync_key)
    .fetch_one(pool)
    .await
    .context("check canceled sync delivery")?;
    Ok(canceled)
}
