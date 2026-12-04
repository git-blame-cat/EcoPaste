use anyhow::{Context, Result};
use ecopaste_sync_protocol::SyncItemRecord;
use sqlx::{Row, SqlitePool};

use super::blob_meta::load_lan_available_blobs_map;
use crate::model::SyncInboundCatchupSources;

/// Serves one newest-first window of local ready items to a requesting LAN peer.
pub async fn list_items_window_for_peer(
    pool: &SqlitePool,
    after_seq: u64,
    before_seq: Option<u64>,
    limit: u16,
) -> Result<(Vec<SyncItemRecord>, u64, bool)> {
    let limit = limit.clamp(1, ecopaste_sync_protocol::MAX_ITEMS_PER_BATCH);
    let latest_seq_raw: Option<i64> = sqlx::query_scalar(
        "SELECT MAX(local_seq) FROM sync_items \
         WHERE prep_state = 'ready' AND item_key IS NOT NULL AND has_payload = 1 AND local_seq > 0",
    )
    .fetch_one(pool)
    .await
    .context("read latest local sync item seq")?;
    let latest_seq = latest_seq_raw
        .and_then(|value| u64::try_from(value).ok())
        .unwrap_or(0);

    let fetch_limit = i64::from(limit) + 1;
    let rows = sqlx::query(
        r#"
        SELECT s.sync_key, s.item_key, s.local_seq,
               COALESCE(s.updated_by_device_id, '') AS updated_by_device_id,
               s.payload_updated_at_ms, s.deleted, s.protected, p.nonce, p.ciphertext
        FROM sync_items s
        JOIN sync_item_payloads p ON p.sync_key = s.sync_key
        WHERE s.prep_state = 'ready'
          AND s.item_key IS NOT NULL
          AND s.has_payload = 1
          AND s.local_seq > 0
          AND s.local_seq > ?
          AND (? IS NULL OR s.local_seq < ?)
        ORDER BY s.local_seq DESC
        LIMIT ?
        "#,
    )
    .bind(i64::try_from(after_seq).unwrap_or(i64::MAX))
    .bind(before_seq.map(|value| i64::try_from(value).unwrap_or(i64::MAX)))
    .bind(before_seq.map(|value| i64::try_from(value).unwrap_or(i64::MAX)))
    .bind(fetch_limit)
    .fetch_all(pool)
    .await
    .context("list LAN sync item window")?;

    let had_more = rows.len() > usize::from(limit);
    let rows = rows
        .into_iter()
        .take(usize::from(limit))
        .collect::<Vec<_>>();
    let sync_keys = rows
        .iter()
        .map(|row| row.try_get::<String, _>("sync_key"))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let blobs_detail = load_lan_available_blobs_map(pool, &sync_keys).await?;

    let mut records = Vec::with_capacity(rows.len());
    for row in rows {
        let sync_key: String = row.try_get("sync_key")?;
        let deleted: bool = row.try_get("deleted")?;
        let (blob_ids, optional_blob_ids, available_blob_ids) = if deleted {
            (Vec::new(), Vec::new(), Vec::new())
        } else {
            blobs_detail.get(&sync_key).cloned().unwrap_or_default()
        };
        records.push(SyncItemRecord {
            seq: u64::try_from(row.try_get::<i64, _>("local_seq")?).unwrap_or(0),
            hub_rev: 0,
            item_key: row.try_get("item_key")?,
            updated_by_device_id: row.try_get("updated_by_device_id")?,
            updated_at_ms: row.try_get("payload_updated_at_ms")?,
            deleted,
            protected: row.try_get("protected")?,
            nonce: row.try_get("nonce")?,
            ciphertext: row.try_get("ciphertext")?,
            blob_ids,
            optional_blob_ids,
            available_blob_ids,
        });
    }
    Ok((records, latest_seq, had_more))
}

/// Counts remaining ready local items for an active LAN peer catch-up window (`after_seq < local_seq < before_seq`).
pub async fn count_items_remaining_for_peer(
    pool: &SqlitePool,
    after_seq: u64,
    before_seq: u64,
) -> Result<u64> {
    if before_seq <= after_seq {
        return Ok(0);
    }
    let count: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(*)
        FROM sync_items
        WHERE prep_state = 'ready'
          AND item_key IS NOT NULL
          AND has_payload = 1
          AND local_seq > 0
          AND local_seq > ?
          AND local_seq < ?
        "#,
    )
    .bind(i64::try_from(after_seq).unwrap_or(i64::MAX))
    .bind(i64::try_from(before_seq).unwrap_or(i64::MAX))
    .fetch_one(pool)
    .await
    .context("count remaining LAN sync items for peer")?;
    Ok(u64::try_from(count).unwrap_or(0))
}

/// Counts items pulled from `target_id` within the active catch-up range (`remote_seq >= min_remote_seq`).
pub async fn count_pulled_items_in_window(
    pool: &SqlitePool,
    target_id: &str,
    min_remote_seq: u64,
) -> Result<u64> {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sync_item_targets WHERE target_id = ? AND remote_seq >= ?",
    )
    .bind(target_id)
    .bind(i64::try_from(min_remote_seq).unwrap_or(i64::MAX))
    .fetch_one(pool)
    .await
    .context("count pulled items in active catchup window")?;
    Ok(u64::try_from(count).unwrap_or(0))
}

/// Counts remote items awaiting automatic attachment pull from currently reachable sources.
pub async fn count_reachable_pending_blob_pulls(
    pool: &SqlitePool,
    cloud_enabled: bool,
    online_peer_ids: &[String],
) -> Result<u64> {
    if !cloud_enabled && online_peer_ids.is_empty() {
        return Ok(0);
    }
    let mut query = sqlx::QueryBuilder::new(
        r#"
        SELECT COUNT(*)
        FROM sync_items s
        WHERE s.needs_blob_pull = 1
          AND s.deleted = 0
          AND s.item_key IS NOT NULL
          AND s.has_payload = 1
          AND EXISTS (
              SELECT 1
              FROM sync_item_targets t
              WHERE t.sync_key = s.sync_key
                AND t.confirmed_content = 'complete'
                AND (
        "#,
    );
    let mut has_clause = false;
    if cloud_enabled {
        query.push("t.target_id = 'cloud'");
        has_clause = true;
    }
    if !online_peer_ids.is_empty() {
        if has_clause {
            query.push(" OR ");
        }
        query.push("t.target_id IN (");
        let mut separated = query.separated(", ");
        for peer_id in online_peer_ids {
            separated.push_bind(format!("peer:{peer_id}"));
        }
        query.push(")");
    }
    query.push("))");
    let count: i64 = query
        .build_query_scalar()
        .fetch_one(pool)
        .await
        .context("count reachable pending remote blob pulls")?;
    Ok(u64::try_from(count).unwrap_or(0))
}

/// Summarizes reachable pending automatic attachment pulls alongside the active source routes
/// that can satisfy them (`attachment_worker` prefers online LAN peers before Cloud).
pub async fn reachable_pending_blob_pull_summary(
    pool: &SqlitePool,
    cloud_enabled: bool,
    online_peer_ids: &[String],
) -> Result<(u64, SyncInboundCatchupSources)> {
    let remaining =
        count_reachable_pending_blob_pulls(pool, cloud_enabled, online_peer_ids).await?;
    if remaining == 0 {
        return Ok((0, SyncInboundCatchupSources::default()));
    }

    let mut sources = SyncInboundCatchupSources::default();
    if !online_peer_ids.is_empty() {
        let mut query = sqlx::QueryBuilder::new(
            r#"
            SELECT DISTINCT p.device_name
            FROM sync_peers p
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
              AND EXISTS (
                  SELECT 1
                  FROM sync_items s
                  JOIN sync_item_targets t ON t.sync_key = s.sync_key
                  WHERE s.needs_blob_pull = 1
                    AND s.deleted = 0
                    AND s.item_key IS NOT NULL
                    AND s.has_payload = 1
                    AND t.target_id = ('peer:' || p.device_id)
                    AND t.confirmed_content = 'complete'
              )
            ORDER BY p.device_name ASC, p.device_id ASC
            "#,
        );
        let rows: Vec<String> = query
            .build_query_scalar()
            .fetch_all(pool)
            .await
            .context("list LAN sources for pending blob pulls")?;
        for name in rows {
            let trimmed = name.trim();
            if !trimmed.is_empty() && !sources.peers.iter().any(|existing| existing == trimmed) {
                sources.peers.push(trimmed.to_owned());
            }
        }
    }

    if cloud_enabled {
        let mut query = sqlx::QueryBuilder::new(
            r#"
            SELECT EXISTS(
                SELECT 1
                FROM sync_items s
                JOIN sync_item_targets t ON t.sync_key = s.sync_key
                WHERE s.needs_blob_pull = 1
                  AND s.deleted = 0
                  AND s.item_key IS NOT NULL
                  AND s.has_payload = 1
                  AND t.target_id = 'cloud'
                  AND t.confirmed_content = 'complete'
            "#,
        );
        if !online_peer_ids.is_empty() {
            query.push(
                r#"
                  AND NOT EXISTS (
                      SELECT 1
                      FROM sync_item_targets tp
                      WHERE tp.sync_key = s.sync_key
                        AND tp.confirmed_content = 'complete'
                        AND tp.target_id IN (
                "#,
            );
            let mut separated = query.separated(", ");
            for peer_id in online_peer_ids {
                separated.push_bind(format!("peer:{peer_id}"));
            }
            query.push("))");
        }
        query.push(")");
        let needs_cloud: i64 = query
            .build_query_scalar()
            .fetch_one(pool)
            .await
            .context("check Cloud source for pending blob pulls")?;
        sources.cloud = needs_cloud != 0;
    }

    Ok((remaining, sources))
}
