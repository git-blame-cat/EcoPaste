use anyhow::Context;
use chrono::{DateTime, Duration, Utc};
use sqlx::{Row, SqliteConnection, SqlitePool};

use super::models::{
    CloudBlobPolicy, OutboxContentLane, OutboxContentScope, PendingContentPrep, PendingStatePrep,
};
use crate::core::Result;
use crate::db::models::ClipboardKind;

const MAX_PREP_RETRY_SECONDS: i64 = 300;
const LOCAL_SEQ_KEY: &str = "local_seq";
const LAMPORT_SEQ_KEY: &str = "origin_sequence";

/// Allocates the next strictly monotonic local sync sequence inside an open transaction.
pub async fn next_local_seq_on(connection: &mut SqliteConnection) -> Result<i64> {
    allocate_counter_on(connection, LOCAL_SEQ_KEY).await
}

/// Allocates the next Lamport clock value used for per-field CRDT versions.
pub async fn next_lamport_seq_on(connection: &mut SqliteConnection) -> Result<u64> {
    let value = allocate_counter_on(connection, LAMPORT_SEQ_KEY).await?;
    Ok(u64::try_from(value).unwrap_or(1))
}

/// Advances the local Lamport clock past a remotely observed field version.
pub async fn observe_lamport_seq_on(
    connection: &mut SqliteConnection,
    observed: u64,
) -> Result<()> {
    if observed == 0 {
        return Ok(());
    }
    let current = read_counter_on(connection, LAMPORT_SEQ_KEY).await?;
    let observed_i64 = i64::try_from(observed).unwrap_or(i64::MAX);
    if observed_i64 <= current {
        return Ok(());
    }
    write_counter_on(connection, LAMPORT_SEQ_KEY, observed_i64).await
}

async fn allocate_counter_on(connection: &mut SqliteConnection, key: &str) -> Result<i64> {
    let next = read_counter_on(connection, key).await?.saturating_add(1);
    write_counter_on(connection, key, next).await?;
    Ok(next)
}

async fn read_counter_on(connection: &mut SqliteConnection, key: &str) -> Result<i64> {
    let current: Option<String> = sqlx::query_scalar("SELECT value FROM sync_state WHERE key = ?")
        .bind(key)
        .fetch_optional(&mut *connection)
        .await
        .with_context(|| format!("read sync_state counter {key}"))?;
    Ok(current
        .as_deref()
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(0))
}

async fn write_counter_on(connection: &mut SqliteConnection, key: &str, value: i64) -> Result<()> {
    let now = Utc::now();
    sqlx::query(
        r#"
        INSERT INTO sync_state (key, value, created_at, updated_at)
        VALUES (?, ?, ?, ?)
        ON CONFLICT(key) DO UPDATE SET
            value = excluded.value,
            updated_at = excluded.updated_at
        "#,
    )
    .bind(key)
    .bind(value.to_string())
    .bind(now)
    .bind(now)
    .execute(&mut *connection)
    .await
    .with_context(|| format!("write sync_state counter {key}"))?;
    Ok(())
}

/// Returns the highest-priority pending content item ready for encryption/blob preparation.
///
/// Always prioritizes realtime/manual items (`history_backfill = 0`) and newest timestamps first
/// so historical catch-up never blocks freshly copied text, images, or files.
pub async fn next_pending_content(
    pool: &SqlitePool,
    include_sensitive: bool,
    lane: Option<OutboxContentLane>,
    scope: OutboxContentScope,
) -> Result<Option<PendingContentPrep>> {
    let now = Utc::now();
    let lane_kind = lane.map(|lane| match lane {
        OutboxContentLane::Text => "text",
        OutboxContentLane::Image => "image",
        OutboxContentLane::Files => "files",
    });
    let scope_code = scope.sql_code();
    let row = sqlx::query(
        r#"
        SELECT s.sync_key, s.item_id, s.source_revision, s.kind, s.local_seq,
               s.history_backfill, s.manual_share, s.cloud_blob_policy, s.prep_error
        FROM sync_items s
        JOIN clipboard_items c ON c.id = s.item_id
        WHERE s.prep_state <> 'ready'
          AND s.prep_state = 'pending_content'
          AND s.is_present = 1
          AND (s.next_prep_at IS NULL OR s.next_prep_at <= ?)
          AND (? OR s.is_sensitive = 0 OR s.manual_share = 1)
          AND (? IS NULL OR s.kind = ?)
          AND (
              ? = 0
              OR (? = 1 AND (s.history_backfill = 0 OR s.manual_share = 1))
              OR (? = 2 AND s.history_backfill = 1 AND s.manual_share = 0)
          )
          AND (c.kind <> 'files' OR c.size IS NOT NULL)
        ORDER BY s.manual_share DESC,
                 s.history_backfill ASC,
                 s.payload_updated_at_ms DESC,
                 s.local_seq DESC
        LIMIT 1
        "#,
    )
    .bind(now)
    .bind(include_sensitive)
    .bind(lane_kind)
    .bind(lane_kind)
    .bind(scope_code)
    .bind(scope_code)
    .bind(scope_code)
    .fetch_optional(pool)
    .await
    .context("query next pending content sync item")?;

    let Some(row) = row else {
        return Ok(None);
    };
    let parsed: anyhow::Result<PendingContentPrep> = (|| {
        let kind = match row.try_get::<String, _>("kind")?.as_str() {
            "image" => ClipboardKind::Image,
            "files" => ClipboardKind::Files,
            _ => ClipboardKind::Text,
        };
        let manual_share = row.try_get::<bool, _>("manual_share")?;
        let policy_raw: String = row.try_get("cloud_blob_policy")?;
        let cloud_blob_policy = CloudBlobPolicy::parse(&policy_raw);
        Ok(PendingContentPrep {
            sync_key: row.try_get("sync_key")?,
            item_id: row.try_get("item_id")?,
            source_revision: row
                .try_get::<Option<String>, _>("source_revision")?
                .unwrap_or_default(),
            kind,
            local_seq: row.try_get("local_seq")?,
            history_backfill: row.try_get("history_backfill")?,
            manual_share,
            force_files: cloud_blob_policy == CloudBlobPolicy::Requested,
            cloud_blob_policy,
            last_error: row.try_get("prep_error")?,
        })
    })();
    Ok(Some(parsed?))
}

/// Returns the earliest retry timestamp among deferred content items in `lane`.
pub async fn next_content_retry_at(
    pool: &SqlitePool,
    include_sensitive: bool,
    lane: OutboxContentLane,
    scope: OutboxContentScope,
) -> Result<Option<DateTime<Utc>>> {
    let lane_kind = match lane {
        OutboxContentLane::Text => "text",
        OutboxContentLane::Image => "image",
        OutboxContentLane::Files => "files",
    };
    let scope_code = scope.sql_code();
    let value: Option<DateTime<Utc>> = sqlx::query_scalar(
        r#"
        SELECT MIN(s.next_prep_at)
        FROM sync_items s
        JOIN clipboard_items c ON c.id = s.item_id
        WHERE s.prep_state <> 'ready'
          AND s.prep_state = 'pending_content'
          AND s.is_present = 1
          AND s.next_prep_at IS NOT NULL
          AND (? OR s.is_sensitive = 0 OR s.manual_share = 1)
          AND s.kind = ?
          AND (
              ? = 0
              OR (? = 1 AND (s.history_backfill = 0 OR s.manual_share = 1))
              OR (? = 2 AND s.history_backfill = 1 AND s.manual_share = 0)
          )
          AND (c.kind <> 'files' OR c.size IS NOT NULL)
        "#,
    )
    .bind(include_sensitive)
    .bind(lane_kind)
    .bind(scope_code)
    .bind(scope_code)
    .bind(scope_code)
    .fetch_one(pool)
    .await
    .context("query next content prep retry time")?;
    Ok(value)
}

/// Defers a failed content preparation with bounded exponential backoff.
pub async fn defer_content_prep(pool: &SqlitePool, sync_key: &str, error: &str) -> Result<()> {
    let attempts: i64 =
        sqlx::query_scalar("SELECT prep_attempts FROM sync_items WHERE sync_key = ?")
            .bind(sync_key)
            .fetch_optional(pool)
            .await
            .context("read sync item prep attempts")?
            .unwrap_or(0);
    let next_attempts = attempts.saturating_add(1);
    let delay_secs = (2_i64.saturating_pow(u32::try_from(next_attempts.min(8)).unwrap_or(8)))
        .min(MAX_PREP_RETRY_SECONDS);
    let now = Utc::now();
    let next_at = now + Duration::seconds(delay_secs);
    sqlx::query(
        r#"
        UPDATE sync_items
        SET prep_attempts = ?, prep_error = ?, next_prep_at = ?, updated_at = ?
        WHERE sync_key = ? AND prep_state = 'pending_content'
        "#,
    )
    .bind(next_attempts)
    .bind(error)
    .bind(next_at)
    .bind(now)
    .bind(sync_key)
    .execute(pool)
    .await
    .context("defer sync item content preparation")?;
    Ok(())
}

/// Returns the next item with pending metadata/tombstone state awaiting snapshot re-encryption.
pub async fn next_pending_state(
    pool: &SqlitePool,
    include_sensitive: bool,
) -> Result<Option<PendingStatePrep>> {
    let row = sqlx::query(
        r#"
        SELECT sync_key, item_id, is_sensitive, deleted, is_present,
               is_favorite, is_pinned, note, local_seq
        FROM sync_items
        WHERE prep_state <> 'ready'
          AND prep_state = 'pending_state'
          AND (? OR is_sensitive = 0)
        ORDER BY payload_updated_at_ms DESC, local_seq DESC
        LIMIT 1
        "#,
    )
    .bind(include_sensitive)
    .fetch_optional(pool)
    .await
    .context("query next pending sync state item")?;

    let Some(row) = row else {
        return Ok(None);
    };
    let parsed: anyhow::Result<PendingStatePrep> = (|| {
        let is_present: bool = row.try_get("is_present")?;
        Ok(PendingStatePrep {
            sync_key: row.try_get("sync_key")?,
            item_id: row.try_get("item_id")?,
            is_sensitive: row.try_get("is_sensitive")?,
            deleted: !is_present,
            is_present,
            is_favorite: row.try_get("is_favorite")?,
            is_pinned: row.try_get("is_pinned")?,
            note: row.try_get("note")?,
            local_seq: row.try_get("local_seq")?,
        })
    })();
    Ok(Some(parsed?))
}

/// Resets `next_prep_at` so deferred preparations retry immediately on wake or manual sync.
pub async fn reset_prep_backoff(pool: &SqlitePool) -> Result<()> {
    sqlx::query(
        "UPDATE sync_items SET next_prep_at = NULL WHERE prep_state <> 'ready' AND next_prep_at IS NOT NULL",
    )
    .execute(pool)
    .await
    .context("reset sync item prep backoff")?;
    Ok(())
}

/// Returns whether any realtime/manual item is ready for state or content preparation right now.
pub async fn has_pending_realtime_outbox(
    pool: &SqlitePool,
    include_sensitive: bool,
) -> Result<bool> {
    let now = Utc::now();
    let exists: i64 = sqlx::query_scalar(
        r#"
        SELECT EXISTS (
            SELECT 1
            FROM sync_items s
            WHERE s.prep_state <> 'ready'
              AND s.prep_state = 'pending_state'
              AND (? OR s.is_sensitive = 0)
            UNION ALL
            SELECT 1
            FROM sync_items s
            JOIN clipboard_items c ON c.id = s.item_id
            WHERE s.prep_state <> 'ready'
              AND s.prep_state = 'pending_content'
              AND s.is_present = 1
              AND (s.history_backfill = 0 OR s.manual_share = 1)
              AND (s.next_prep_at IS NULL OR s.next_prep_at <= ?)
              AND (? OR s.is_sensitive = 0 OR s.manual_share = 1)
              AND (c.kind <> 'files' OR c.size IS NOT NULL)
        )
        "#,
    )
    .bind(include_sensitive)
    .bind(now)
    .bind(include_sensitive)
    .fetch_one(pool)
    .await
    .context("check pending realtime sync outbox")?;
    Ok(exists != 0)
}
