use std::collections::HashMap;

use anyhow::{Context, Result};
use sqlx::{Row, SqlitePool};

use super::super::{delivery, ExternalDownloadSession, ExternalDownloadTarget};
use crate::{
    item_status::{derive_item_status, ContentLevel, ItemStatusFacts, TargetFact},
    model::{SyncBackfillProgress, SyncItemOrigin, SyncItemStatus, SyncLocalContentState},
};

pub async fn status_counts(
    pool: &SqlitePool,
    include_sensitive: bool,
    cloud_enabled: bool,
    online_peer_ids: &[String],
) -> Result<(u64, u64, u64)> {
    let mut pending_query = sqlx::QueryBuilder::new(
        r#"
        SELECT COUNT(DISTINCT sync_key) FROM (
            SELECT s.sync_key
            FROM sync_items s
            WHERE s.prep_state <> 'ready'
              AND (
        "#,
    );
    pending_query
        .push_bind(include_sensitive)
        .push(" OR s.is_sensitive = 0 OR s.manual_share = 1)");

    if cloud_enabled {
        let cloud_cursors = delivery::load_target_push_cursors(pool, "cloud").await?;
        pending_query
            .push(
                r#"
            UNION ALL
            SELECT s.sync_key
            FROM sync_items s
            LEFT JOIN sync_item_targets t
              ON t.sync_key = s.sync_key AND t.target_id = 'cloud'
            WHERE s.prep_state = 'ready'
              AND s.has_payload = 1
              AND s.item_key IS NOT NULL
              AND s.local_seq > 0
              AND s.local_seq > 
            "#,
            )
            .push_bind(cloud_cursors.realtime)
            .push(
                r#"
              AND (s.history_backfill = 0 OR s.manual_share = 1)
              AND (t.target_id IS NULL OR t.pushed_local_seq < s.local_seq)
            UNION ALL
            SELECT s.sync_key
            FROM sync_items s
            LEFT JOIN sync_item_targets t
              ON t.sync_key = s.sync_key AND t.target_id = 'cloud'
            WHERE s.prep_state = 'ready'
              AND s.has_payload = 1
              AND s.item_key IS NOT NULL
              AND s.local_seq > 0
              AND s.local_seq > 
            "#,
            )
            .push_bind(cloud_cursors.backfill)
            .push(
                r#"
              AND s.history_backfill = 1
              AND s.manual_share = 0
              AND (t.target_id IS NULL OR t.pushed_local_seq < s.local_seq)
            UNION ALL
            SELECT b.sync_key
            FROM sync_item_blobs b
            CROSS JOIN sync_items s ON s.sync_key = b.sync_key
            WHERE b.optional = 0
              AND b.cloud_available = 0
              AND b.local_available = 1
              AND s.prep_state = 'ready'
              AND s.has_payload = 1
              AND s.deleted = 0
              AND (
                  (s.origin = 'local' AND s.cloud_blob_policy IN ('auto', 'requested'))
                  OR s.cloud_blob_policy = 'requested'
              )
            "#,
            );
    }

    for peer_id in online_peer_ids {
        let target_id = format!("peer:{peer_id}");
        let peer_cursors = delivery::load_target_push_cursors(pool, &target_id).await?;
        pending_query
            .push(
                r#"
            UNION ALL
            SELECT s.sync_key
            FROM sync_items s
            LEFT JOIN sync_item_targets t
              ON t.sync_key = s.sync_key AND t.target_id = 
            "#,
            )
            .push_bind(target_id.clone())
            .push(
                r#"
            WHERE s.prep_state = 'ready'
              AND s.has_payload = 1
              AND s.item_key IS NOT NULL
              AND s.local_seq > 0
              AND s.local_seq > 
            "#,
            )
            .push_bind(peer_cursors.realtime)
            .push(
                r#"
              AND (s.history_backfill = 0 OR s.manual_share = 1)
              AND (t.target_id IS NULL OR t.pushed_local_seq < s.local_seq)
            UNION ALL
            SELECT s.sync_key
            FROM sync_items s
            LEFT JOIN sync_item_targets t
              ON t.sync_key = s.sync_key AND t.target_id = 
            "#,
            )
            .push_bind(target_id)
            .push(
                r#"
            WHERE s.prep_state = 'ready'
              AND s.has_payload = 1
              AND s.item_key IS NOT NULL
              AND s.local_seq > 0
              AND s.local_seq > 
            "#,
            )
            .push_bind(peer_cursors.backfill)
            .push(
                r#"
              AND s.history_backfill = 1
              AND s.manual_share = 0
              AND (t.target_id IS NULL OR t.pushed_local_seq < s.local_seq)
            "#,
            );
    }

    pending_query.push(")");

    let pending: i64 = pending_query
        .build_query_scalar()
        .fetch_one(pool)
        .await
        .context("count pending sync items")?;

    let manual: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(DISTINCT s.item_id)
        FROM sync_item_blobs b
        CROSS JOIN sync_items s ON s.sync_key = b.sync_key
        JOIN sync_item_targets t
          ON t.sync_key = s.sync_key
         AND t.target_id = 'cloud'
         AND t.confirmed_content = 'metadata'
        WHERE b.optional = 0
          AND b.cloud_available = 0
          AND s.origin = 'local'
          AND s.item_id IS NOT NULL
          AND s.cloud_blob_policy = 'defer'
        "#,
    )
    .fetch_one(pool)
    .await?;
    let peers: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sync_peers")
        .fetch_one(pool)
        .await?;
    Ok((
        pending.max(0) as u64,
        manual.max(0) as u64,
        peers.max(0) as u64,
    ))
}

/// Computes aggregate automatic history backfill progress without exposing per-item details.
/// Returns `None` once all staged historical backfill items have converged on the active routes.
pub async fn backfill_progress(
    pool: &SqlitePool,
    include_sensitive: bool,
    cloud_enabled: bool,
    online_peer_ids: &[String],
) -> Result<Option<SyncBackfillProgress>> {
    if !cloud_enabled && online_peer_ids.is_empty() {
        return Ok(None);
    }

    let mut remaining_query = sqlx::QueryBuilder::new(
        r#"
        SELECT COUNT(DISTINCT sync_key) FROM (
            SELECT s.sync_key
            FROM sync_items s
            WHERE s.prep_state <> 'ready'
              AND s.history_backfill = 1
              AND s.manual_share = 0
              AND s.deleted = 0
              AND (
        "#,
    );
    remaining_query
        .push_bind(include_sensitive)
        .push(" OR s.is_sensitive = 0)");

    if cloud_enabled {
        let cloud_cursors = delivery::load_target_push_cursors(pool, "cloud").await?;
        remaining_query
            .push(
                r#"
            UNION ALL
            SELECT s.sync_key
            FROM sync_items s
            LEFT JOIN sync_item_targets t
              ON t.sync_key = s.sync_key AND t.target_id = 'cloud'
            WHERE s.prep_state = 'ready'
              AND s.has_payload = 1
              AND s.item_key IS NOT NULL
              AND s.local_seq > 0
              AND s.local_seq > 
            "#,
            )
            .push_bind(cloud_cursors.backfill)
            .push(
                r#"
              AND s.history_backfill = 1
              AND s.manual_share = 0
              AND s.deleted = 0
              AND (
            "#,
            )
            .push_bind(include_sensitive)
            .push(
                r#"
                OR s.is_sensitive = 0)
              AND (t.target_id IS NULL OR t.pushed_local_seq < s.local_seq)
            "#,
            );
    } else {
        for peer_id in online_peer_ids {
            let target_id = format!("peer:{peer_id}");
            let peer_cursors = delivery::load_target_push_cursors(pool, &target_id).await?;
            remaining_query
                .push(
                    r#"
            UNION ALL
            SELECT s.sync_key
            FROM sync_items s
            LEFT JOIN sync_item_targets t
              ON t.sync_key = s.sync_key AND t.target_id = 
            "#,
                )
                .push_bind(target_id)
                .push(
                    r#"
            WHERE s.prep_state = 'ready'
              AND s.has_payload = 1
              AND s.item_key IS NOT NULL
              AND s.local_seq > 0
              AND s.local_seq > 
            "#,
                )
                .push_bind(peer_cursors.backfill)
                .push(
                    r#"
              AND s.history_backfill = 1
              AND s.manual_share = 0
              AND s.deleted = 0
              AND (
            "#,
                )
                .push_bind(include_sensitive)
                .push(
                    r#"
                OR s.is_sensitive = 0)
              AND (t.target_id IS NULL OR t.pushed_local_seq < s.local_seq)
            "#,
                );
        }
    }
    remaining_query.push(")");

    let remaining: i64 = remaining_query
        .build_query_scalar()
        .fetch_one(pool)
        .await
        .context("count remaining automatic history backfill items")?;
    if remaining <= 0 {
        return Ok(None);
    }

    let total: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(*)
        FROM sync_items s
        WHERE s.history_backfill = 1
          AND s.manual_share = 0
          AND s.deleted = 0
          AND (? OR s.is_sensitive = 0)
        "#,
    )
    .bind(include_sensitive)
    .fetch_one(pool)
    .await
    .context("count automatic history backfill items")?;
    if total <= 0 {
        return Ok(None);
    }

    let total_u64 = total as u64;
    let remaining_u64 = (remaining as u64).min(total_u64);
    Ok(Some(SyncBackfillProgress {
        completed: total_u64.saturating_sub(remaining_u64),
        total: total_u64,
    }))
}

/// Loads device-local external download destinations for the requested items.
pub async fn external_download_sessions(
    pool: &SqlitePool,
    item_ids: &[String],
) -> Result<Vec<ExternalDownloadSession>> {
    if item_ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut query = sqlx::QueryBuilder::new(
        "SELECT item_id, external_destinations_json FROM sync_items \
         WHERE local_state IN ('external', 'external_missing') \
           AND external_destinations_json IS NOT NULL \
           AND item_id IN (",
    );
    let mut ids = query.separated(", ");
    for item_id in item_ids {
        ids.push_bind(item_id);
    }
    query.push(")");
    let rows = query
        .build()
        .fetch_all(pool)
        .await
        .context("list external download receipts")?;
    let mut sessions = Vec::with_capacity(rows.len());
    for row in rows {
        let item_id: String = row.try_get("item_id")?;
        let json: String = row.try_get("external_destinations_json")?;
        let targets = serde_json::from_str::<Vec<ExternalDownloadTarget>>(&json)
            .context("decode external download destinations")?;
        sessions.push(ExternalDownloadSession { item_id, targets });
    }
    Ok(sessions)
}

/// Projects durable per-item sync state into the frontend card status contract in O(N) batch queries.
pub async fn item_statuses(
    pool: &SqlitePool,
    item_ids: &[String],
    cloud_enabled: bool,
    online_peer_ids: &[String],
    external_states: &HashMap<String, SyncLocalContentState>,
) -> Result<Vec<SyncItemStatus>> {
    if item_ids.is_empty() {
        return Ok(Vec::new());
    }

    let mut facts = item_ids
        .iter()
        .map(|id| {
            (
                id.clone(),
                ItemStatusFacts {
                    item_id: id.clone(),
                    origin: SyncItemOrigin::Local,
                    local_state: external_states
                        .get(id)
                        .copied()
                        .unwrap_or(SyncLocalContentState::Managed),
                    local_seq: 0,
                    prep_pending: false,
                    prep_error: None,
                    cloud_blob_policy: ecopaste_core::db::sync_items::CloudBlobPolicy::Auto,
                    has_pending_cloud_blobs: false,
                    cloud_enabled,
                    online_peer_ids: online_peer_ids.to_vec(),
                    remote_file_available: false,
                    deliveries: Vec::new(),
                },
            )
        })
        .collect::<HashMap<_, _>>();

    let mut item_query = sqlx::QueryBuilder::new(
        "SELECT sync_key, item_id, origin, local_state, local_seq, prep_state, prep_error, \
                cloud_blob_policy, remote_file_state, deleted, has_payload AS has_snapshot \
         FROM sync_items WHERE item_id IN (",
    );
    let mut separated = item_query.separated(", ");
    for item_id in item_ids {
        separated.push_bind(item_id);
    }
    item_query.push(")");

    let mut sync_key_to_item_id = HashMap::new();
    let mut active_sync_keys = Vec::new();
    for row in item_query.build().fetch_all(pool).await? {
        let sync_key: String = row.try_get("sync_key")?;
        let item_id: String = row.try_get("item_id")?;
        let origin: String = row.try_get("origin")?;
        let local_state: String = row.try_get("local_state")?;
        let local_seq: i64 = row.try_get("local_seq")?;
        let prep_state: String = row.try_get("prep_state")?;
        let prep_error: Option<String> = row.try_get("prep_error")?;
        let cloud_blob_policy: String = row.try_get("cloud_blob_policy")?;
        let remote_file_state: Option<String> = row.try_get("remote_file_state")?;
        let deleted: bool = row.try_get("deleted")?;
        let has_snapshot: bool = row.try_get("has_snapshot")?;

        sync_key_to_item_id.insert(sync_key.clone(), item_id.clone());
        if !deleted {
            active_sync_keys.push(sync_key.clone());
        }
        let Some(item_facts) = facts.get_mut(&item_id) else {
            continue;
        };
        let is_local = origin == "local";
        item_facts.origin = if is_local {
            SyncItemOrigin::Local
        } else {
            SyncItemOrigin::Remote
        };
        item_facts.local_state =
            external_states
                .get(&item_id)
                .copied()
                .unwrap_or(match local_state.as_str() {
                    "external" => SyncLocalContentState::External,
                    "external_missing" => SyncLocalContentState::ExternalMissing,
                    "managed" => SyncLocalContentState::Managed,
                    _ if is_local => SyncLocalContentState::Managed,
                    _ => SyncLocalContentState::Missing,
                });
        item_facts.cloud_blob_policy =
            ecopaste_core::db::sync_items::CloudBlobPolicy::parse(&cloud_blob_policy);
        item_facts.remote_file_available = remote_file_state.as_deref() == Some("available");
        item_facts.prep_error = prep_error;
        if prep_state != "ready" {
            item_facts.prep_pending = true;
            item_facts.local_seq = local_seq;
        } else {
            item_facts.local_seq = if has_snapshot { local_seq } else { 0 };
        }
    }

    if !active_sync_keys.is_empty() {
        let mut blob_query = sqlx::QueryBuilder::new(
            "SELECT DISTINCT sync_key FROM sync_item_blobs \
             WHERE optional = 0 AND cloud_available = 0 AND local_available = 1 AND sync_key IN (",
        );
        let mut separated = blob_query.separated(", ");
        for sync_key in &active_sync_keys {
            separated.push_bind(sync_key);
        }
        blob_query.push(")");
        let pending_blob_keys: Vec<String> = blob_query
            .build_query_scalar()
            .fetch_all(pool)
            .await
            .context("query items with pending cloud blobs")?;
        for sync_key in pending_blob_keys {
            if let Some(item_id) = sync_key_to_item_id.get(&sync_key) {
                if let Some(item_facts) = facts.get_mut(item_id) {
                    item_facts.has_pending_cloud_blobs = true;
                }
            }
        }
    }

    if !sync_key_to_item_id.is_empty() {
        let mut target_query = sqlx::QueryBuilder::new(
            "SELECT sync_key, target_id, confirmed_content, pushed_local_seq, last_error \
             FROM sync_item_targets WHERE sync_key IN (",
        );
        let mut separated = target_query.separated(", ");
        for sync_key in sync_key_to_item_id.keys() {
            separated.push_bind(sync_key);
        }
        target_query.push(")");

        for row in target_query.build().fetch_all(pool).await? {
            let sync_key: String = row.try_get("sync_key")?;
            let target_id: String = row.try_get("target_id")?;
            let confirmed = ContentLevel::parse(&row.try_get::<String, _>("confirmed_content")?);
            let pushed_local_seq: i64 = row.try_get("pushed_local_seq")?;
            let last_error: Option<String> = row.try_get("last_error")?;
            if let Some(item_id) = sync_key_to_item_id.get(&sync_key) {
                if let Some(item_facts) = facts.get_mut(item_id) {
                    item_facts.deliveries.push(TargetFact {
                        target_id,
                        confirmed,
                        pushed_local_seq,
                        last_error,
                    });
                }
            }
        }
    }

    Ok(item_ids
        .iter()
        .filter_map(|id| facts.remove(id))
        .map(derive_item_status)
        .collect())
}
