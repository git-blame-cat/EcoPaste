use std::collections::{HashMap, HashSet};

use anyhow::{Context, Result};
use chrono::Utc;
use ecopaste_sync_protocol::SyncItemWrite;
use sqlx::{Row, SqlitePool};

use super::{
    blob_meta::{load_blob_ids_map, load_lan_available_blobs_map},
    cursors::{load_target_push_cursors, try_advance_target_cursors_after_ack_on},
    PendingOutboundBatch, BACKFILL_CONTROL_BATCH_LIMIT,
};
use crate::{model::StoredBlob, repository::CLOUD_TARGET};

/// Selects the highest-priority pending outbound item writes for `target_id` (Cloud or a LAN peer).
///
/// Realtime/manual items (`history_backfill = 0 || manual_share = 1`) are always dispatched in
/// their own dedicated batch without piggybacking historical backfill so fresh copies finish in
/// one fast round-trip; backfill items run in bounded 64-item slices for fast preemption.
pub async fn pending_outbound_writes(
    pool: &SqlitePool,
    target_id: &str,
    limit: u16,
) -> Result<PendingOutboundBatch> {
    let is_cloud = target_id == CLOUD_TARGET;
    let effective_limit = limit.max(1);
    let realtime_fetch_limit = i64::from(effective_limit) + 1;
    let cursors = load_target_push_cursors(pool, target_id).await?;

    let realtime_high: Option<i64> = sqlx::query_scalar(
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
    .bind(cursors.realtime)
    .fetch_one(pool)
    .await
    .context("probe max ready realtime local_seq")?;

    let mut rows = if realtime_high.is_some() {
        sqlx::query(
            r#"
            SELECT s.sync_key, s.item_key, s.hub_rev, s.local_seq,
                   COALESCE(s.updated_by_device_id, '') AS updated_by_device_id,
                   s.payload_updated_at_ms, s.deleted, s.protected,
                   p.nonce, p.ciphertext
            FROM sync_items s
            JOIN sync_item_payloads p ON p.sync_key = s.sync_key
            LEFT JOIN sync_item_targets t
              ON t.sync_key = s.sync_key AND t.target_id = ?
            WHERE s.prep_state = 'ready'
              AND s.has_payload = 1
              AND s.item_key IS NOT NULL
              AND s.local_seq > 0
              AND s.local_seq > ?
              AND (s.history_backfill = 0 OR s.manual_share = 1)
              AND (t.target_id IS NULL OR t.pushed_local_seq < s.local_seq)
            ORDER BY s.manual_share DESC,
                     s.payload_updated_at_ms DESC,
                     s.local_seq DESC
            LIMIT ?
            "#,
        )
        .bind(target_id)
        .bind(cursors.realtime)
        .bind(realtime_fetch_limit)
        .fetch_all(pool)
        .await
        .context("query pending realtime outbound sync item writes")?
    } else {
        Vec::new()
    };

    let mut should_reconcile_cursors = realtime_high.is_some() && rows.is_empty();
    let has_more = if !rows.is_empty() {
        let truncated = rows.len() > usize::from(effective_limit);
        rows.truncate(usize::from(effective_limit));
        if truncated {
            true
        } else {
            let backfill_high: Option<i64> = sqlx::query_scalar(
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
            .bind(cursors.backfill)
            .fetch_one(pool)
            .await
            .context("probe max ready backfill local_seq")?;
            if backfill_high.is_none() {
                false
            } else {
                let has_backfill = sqlx::query_scalar::<_, bool>(
                    r#"
                    SELECT EXISTS (
                        SELECT 1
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
                    )
                    "#,
                )
                .bind(target_id)
                .bind(cursors.backfill)
                .fetch_one(pool)
                .await
                .context("check remaining backfill outbound writes")?;
                if !has_backfill {
                    should_reconcile_cursors = true;
                }
                has_backfill
            }
        }
    } else {
        let backfill_high: Option<i64> = sqlx::query_scalar(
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
        .bind(cursors.backfill)
        .fetch_one(pool)
        .await
        .context("probe max ready backfill local_seq")?;

        let backfill_limit = effective_limit.min(BACKFILL_CONTROL_BATCH_LIMIT);
        if backfill_high.is_some() {
            let backfill_fetch_limit = i64::from(backfill_limit) + 1;
            rows = sqlx::query(
                r#"
                SELECT s.sync_key, s.item_key, s.hub_rev, s.local_seq,
                       COALESCE(s.updated_by_device_id, '') AS updated_by_device_id,
                       s.payload_updated_at_ms, s.deleted, s.protected,
                       p.nonce, p.ciphertext
                FROM sync_items s
                JOIN sync_item_payloads p ON p.sync_key = s.sync_key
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
                ORDER BY s.payload_updated_at_ms DESC,
                         s.local_seq DESC
                LIMIT ?
                "#,
            )
            .bind(target_id)
            .bind(cursors.backfill)
            .bind(backfill_fetch_limit)
            .fetch_all(pool)
            .await
            .context("query pending backfill outbound sync item writes")?;
            if rows.is_empty() {
                should_reconcile_cursors = true;
            }
        }
        let truncated = rows.len() > usize::from(backfill_limit);
        rows.truncate(usize::from(backfill_limit));
        truncated
    };

    if should_reconcile_cursors {
        let mut transaction = pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .context("begin advancing drained sync target push cursors")?;
        try_advance_target_cursors_after_ack_on(&mut transaction, target_id, Utc::now()).await?;
        transaction
            .commit()
            .await
            .context("commit drained sync target push cursors")?;
    }

    if rows.is_empty() {
        return Ok(PendingOutboundBatch {
            writes: Vec::new(),
            has_more: false,
        });
    }

    let sync_keys = rows
        .iter()
        .map(|row| row.try_get::<String, _>("sync_key"))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let blobs_map = if is_cloud {
        load_blob_ids_map(pool, &sync_keys).await?
    } else {
        load_lan_available_blobs_map(pool, &sync_keys)
            .await?
            .into_iter()
            .map(
                |(sync_key, (content_blobs, optional_blobs, available_blobs))| {
                    let available_set: HashSet<&str> =
                        available_blobs.iter().map(String::as_str).collect();
                    let local_content = content_blobs
                        .into_iter()
                        .filter(|blob_id| available_set.contains(blob_id.as_str()))
                        .collect::<Vec<_>>();
                    (sync_key, (local_content, optional_blobs))
                },
            )
            .collect()
    };

    let mut writes = Vec::with_capacity(rows.len());
    for row in rows {
        let sync_key: String = row.try_get("sync_key")?;
        let deleted: bool = row.try_get("deleted")?;
        let (blob_ids, optional_blob_ids) = if deleted {
            (Vec::new(), Vec::new())
        } else {
            blobs_map.get(&sync_key).cloned().unwrap_or_default()
        };
        writes.push(SyncItemWrite {
            item_key: row.try_get("item_key")?,
            expected_hub_rev: if is_cloud {
                u64::try_from(row.try_get::<i64, _>("hub_rev")?).unwrap_or(0)
            } else {
                0
            },
            local_seq: u64::try_from(row.try_get::<i64, _>("local_seq")?).unwrap_or(0),
            updated_by_device_id: row.try_get("updated_by_device_id")?,
            updated_at_ms: row.try_get("payload_updated_at_ms")?,
            deleted,
            protected: row.try_get("protected")?,
            nonce: row.try_get("nonce")?,
            ciphertext: row.try_get("ciphertext")?,
            blob_ids,
            optional_blob_ids,
            inline_blobs: Vec::new(),
        });
    }
    Ok(PendingOutboundBatch { writes, has_more })
}

/// Loads local single-image blob candidates eligible for 1-RTT LAN inline delivery.
pub async fn load_inline_image_candidates(
    pool: &SqlitePool,
    item_keys: &[String],
    max_bytes: usize,
) -> Result<HashMap<String, StoredBlob>> {
    if item_keys.is_empty() || max_bytes == 0 {
        return Ok(HashMap::new());
    }
    let mut query = sqlx::QueryBuilder::new(
        r#"
        SELECT s.item_key, b.blob_id, b.encrypted_path, b.size, b.source_path,
               b.source_is_directory, b.stream_nonce
        FROM sync_items s
        JOIN sync_item_blobs b ON b.sync_key = s.sync_key
        WHERE s.item_key IN (
        "#,
    );
    let mut separated = query.separated(", ");
    for item_key in item_keys {
        separated.push_bind(item_key);
    }
    query
        .push(
            r#"
        )
          AND s.kind = 'image'
          AND s.deleted = 0
          AND b.role = 'image'
          AND b.optional = 0
          AND b.local_available = 1
          AND b.stream_commitment = 0
          AND b.size > 0
          AND b.size <= 
        "#,
        )
        .push_bind(i64::try_from(max_bytes).unwrap_or(i64::MAX));

    let rows = query
        .build()
        .fetch_all(pool)
        .await
        .context("load inline LAN image blob candidates")?;
    let mut candidates = HashMap::with_capacity(rows.len());
    for row in rows {
        let item_key: String = row.try_get("item_key")?;
        let raw_encrypted_path: String = row.try_get("encrypted_path")?;
        let encrypted_path = if raw_encrypted_path.is_empty() {
            crate::manager::SYNC_STAGING_DIR.to_owned()
        } else {
            raw_encrypted_path
        };
        candidates.entry(item_key).or_insert(StoredBlob {
            blob_id: row.try_get("blob_id")?,
            encrypted_path,
            size: u64::try_from(row.try_get::<i64, _>("size")?).unwrap_or(0),
            source_path: row.try_get("source_path")?,
            source_is_directory: row.try_get("source_is_directory")?,
            stream_nonce: row.try_get("stream_nonce")?,
        });
    }
    Ok(candidates)
}

/// Counts ready historical backfill items still awaiting outbound control push or cloud blob
/// upload so local backfill preparation can apply simple watermark backpressure.
pub async fn count_ready_backfill_backlog(
    pool: &SqlitePool,
    cloud_enabled: bool,
    online_peer_ids: &[String],
) -> Result<(i64, i64)> {
    if cloud_enabled {
        let cloud_cursors = load_target_push_cursors(pool, CLOUD_TARGET).await?;
        let unpushed_items: i64 = sqlx::query_scalar(
            r#"
            SELECT COUNT(*)
            FROM sync_items s
            LEFT JOIN sync_item_targets t
              ON t.sync_key = s.sync_key AND t.target_id = 'cloud'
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
        .bind(cloud_cursors.backfill)
        .fetch_one(pool)
        .await
        .context("count ready unpushed cloud backfill items")?;

        let pending_blobs: i64 = sqlx::query_scalar(
            r#"
            SELECT COUNT(DISTINCT b.sync_key)
            FROM sync_item_blobs b
            CROSS JOIN sync_items s ON s.sync_key = b.sync_key
            WHERE b.optional = 0
              AND b.cloud_available = 0
              AND b.local_available = 1
              AND s.prep_state = 'ready'
              AND s.deleted = 0
              AND s.history_backfill = 1
              AND s.manual_share = 0
              AND (
                  (s.origin = 'local' AND s.cloud_blob_policy IN ('auto', 'requested'))
                  OR s.cloud_blob_policy = 'requested'
              )
            "#,
        )
        .fetch_one(pool)
        .await
        .context("count ready pending cloud backfill blobs")?;

        return Ok((unpushed_items, pending_blobs));
    }

    if !online_peer_ids.is_empty() {
        let mut min_backfill_cursor = i64::MAX;
        for peer_id in online_peer_ids {
            let target_id = format!("peer:{peer_id}");
            let cursors = load_target_push_cursors(pool, &target_id).await?;
            min_backfill_cursor = min_backfill_cursor.min(cursors.backfill);
        }
        let min_backfill_cursor = if min_backfill_cursor == i64::MAX {
            0
        } else {
            min_backfill_cursor
        };
        let mut query = sqlx::QueryBuilder::new(
            r#"
            SELECT COUNT(*)
            FROM sync_items s
            WHERE s.prep_state = 'ready'
              AND s.has_payload = 1
              AND s.item_key IS NOT NULL
              AND s.local_seq > 0
              AND s.local_seq > 
            "#,
        );
        query.push_bind(min_backfill_cursor).push(
            r#"
              AND s.history_backfill = 1
              AND s.manual_share = 0
              AND EXISTS (
                  SELECT 1
                  FROM sync_peers p
                  LEFT JOIN sync_item_targets t
                    ON t.sync_key = s.sync_key AND t.target_id = ('peer:' || p.device_id)
                  WHERE p.device_id IN (
            "#,
        );
        let mut separated = query.separated(", ");
        for peer_id in online_peer_ids {
            separated.push_bind(peer_id);
        }
        query.push(
            r#"
                  )
                    AND (t.target_id IS NULL OR t.pushed_local_seq < s.local_seq)
              )
            "#,
        );
        let unpushed_items: i64 = query
            .build_query_scalar()
            .fetch_one(pool)
            .await
            .context("count ready unpushed LAN backfill items")?;

        return Ok((unpushed_items, 0));
    }

    Ok((0, 0))
}
