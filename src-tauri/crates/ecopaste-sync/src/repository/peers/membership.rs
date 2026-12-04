use std::collections::HashSet;

use anyhow::{Context, Result};
use chrono::Utc;
use ecopaste_sync_protocol::{PeerAnnouncement, RemovedDevice};
use sqlx::{Row, SqliteConnection, SqlitePool};

use super::status::lan_direct_addresses;

/// Updates peer identity without importing routes announced outside local discovery.
pub async fn upsert_peer_identity(pool: &SqlitePool, peer: &PeerAnnouncement) -> Result<()> {
    let mut transaction = pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .context("begin sync peer identity transaction")?;
    let previous_endpoint: Option<String> =
        sqlx::query_scalar("SELECT endpoint_id FROM sync_peers WHERE device_id = ?")
            .bind(&peer.device_id)
            .fetch_optional(&mut *transaction)
            .await
            .context("read existing sync peer identity")?;
    let endpoint_changed = previous_endpoint
        .as_deref()
        .is_some_and(|endpoint_id| endpoint_id != peer.endpoint_id);
    let now = Utc::now();
    sqlx::query(
        r#"
        INSERT INTO sync_peers (
            device_id, device_name, platform, endpoint_id, direct_addresses,
            relay_urls, pull_cursor, last_seen_ms, created_at, updated_at
        )
        SELECT ?, ?, ?, ?, '[]', '[]', 0, ?, ?, ?
        WHERE NOT EXISTS (
            SELECT 1 FROM sync_removed_peers
            WHERE (device_id = ? OR endpoint_id = ?)
              AND (restored_at_ms IS NULL OR removed_at_ms > restored_at_ms)
        )
        ON CONFLICT(device_id) DO UPDATE SET
            device_name = excluded.device_name,
            platform = excluded.platform,
            endpoint_id = excluded.endpoint_id,
            direct_addresses = CASE
                WHEN sync_peers.endpoint_id = excluded.endpoint_id
                THEN sync_peers.direct_addresses
                ELSE excluded.direct_addresses
            END,
            relay_urls = CASE
                WHEN sync_peers.endpoint_id = excluded.endpoint_id
                THEN sync_peers.relay_urls
                ELSE excluded.relay_urls
            END,
            last_seen_ms = CASE
                WHEN sync_peers.endpoint_id = excluded.endpoint_id
                THEN sync_peers.last_seen_ms
                ELSE excluded.last_seen_ms
            END,
            updated_at = excluded.updated_at
        "#,
    )
    .bind(&peer.device_id)
    .bind(&peer.device_name)
    .bind(&peer.platform)
    .bind(&peer.endpoint_id)
    .bind(peer.last_seen_ms)
    .bind(now)
    .bind(now)
    .bind(&peer.device_id)
    .bind(&peer.endpoint_id)
    .execute(&mut *transaction)
    .await
    .context("upsert sync peer identity")?;

    if endpoint_changed {
        sqlx::query(
            r#"
            UPDATE sync_peer_connections
            SET state = 'offline', connected_address = NULL, transport = NULL,
                last_error = NULL, updated_at = ?
            WHERE device_id = ?
            "#,
        )
        .bind(now)
        .bind(&peer.device_id)
        .execute(&mut *transaction)
        .await
        .context("invalidate routes for changed sync peer identity")?;
    }

    transaction
        .commit()
        .await
        .context("commit sync peer identity")?;
    Ok(())
}

async fn upsert_peer_on(connection: &mut SqliteConnection, peer: &PeerAnnouncement) -> Result<()> {
    let now = Utc::now();
    let direct_addresses = lan_direct_addresses(&peer.direct_addresses);
    sqlx::query(
        r#"
        INSERT INTO sync_peers (
            device_id, device_name, platform, endpoint_id, direct_addresses,
            relay_urls, pull_cursor, last_seen_ms, created_at, updated_at
        )
        SELECT ?, ?, ?, ?, ?, ?, 0, ?, ?, ?
        WHERE NOT EXISTS (
            SELECT 1 FROM sync_removed_peers
            WHERE (device_id = ? OR endpoint_id = ?)
              AND (restored_at_ms IS NULL OR removed_at_ms > restored_at_ms)
        )
        ON CONFLICT(device_id) DO UPDATE SET
            device_name = excluded.device_name,
            platform = excluded.platform,
            endpoint_id = excluded.endpoint_id,
            direct_addresses = excluded.direct_addresses,
            relay_urls = excluded.relay_urls,
            last_seen_ms = excluded.last_seen_ms,
            updated_at = excluded.updated_at
        "#,
    )
    .bind(&peer.device_id)
    .bind(&peer.device_name)
    .bind(&peer.platform)
    .bind(&peer.endpoint_id)
    .bind(serde_json::to_string(&direct_addresses)?)
    .bind("[]")
    .bind(peer.last_seen_ms)
    .bind(now)
    .bind(now)
    .bind(&peer.device_id)
    .bind(&peer.endpoint_id)
    .execute(connection)
    .await
    .context("upsert sync peer")?;
    Ok(())
}

async fn restore_peer_on(
    connection: &mut SqliteConnection,
    device_id: &str,
    endpoint_id: &str,
) -> Result<()> {
    let now = Utc::now();
    sqlx::query("DELETE FROM sync_removed_peers WHERE endpoint_id = ? AND device_id <> ?")
        .bind(endpoint_id)
        .bind(device_id)
        .execute(&mut *connection)
        .await
        .context("remove stale endpoint membership")?;
    sqlx::query(
        r#"
        INSERT INTO sync_removed_peers (
            device_id, endpoint_id, removed_at_ms, restored_at_ms, created_at, updated_at
        ) VALUES (?, ?, 0, ?, ?, ?)
        ON CONFLICT(device_id) DO UPDATE SET
            endpoint_id = excluded.endpoint_id,
            restored_at_ms = MAX(COALESCE(sync_removed_peers.restored_at_ms, 0), excluded.restored_at_ms),
            updated_at = excluded.updated_at
        "#,
    )
    .bind(device_id)
    .bind(endpoint_id)
    .bind(now.timestamp_millis())
    .bind(now)
    .bind(now)
    .execute(connection)
    .await
    .context("restore removed sync peer")?;
    Ok(())
}

/// Restores a removed member and stores its current route as one membership transaction.
pub async fn restore_and_upsert_peer(pool: &SqlitePool, peer: &PeerAnnouncement) -> Result<()> {
    let mut transaction = pool.begin().await.context("begin approving sync peer")?;
    restore_peer_on(&mut transaction, &peer.device_id, &peer.endpoint_id).await?;
    upsert_peer_on(&mut transaction, peer).await?;
    transaction
        .commit()
        .await
        .context("commit approved sync peer")?;
    Ok(())
}

pub async fn is_peer_removed(
    pool: &SqlitePool,
    device_id: &str,
    endpoint_id: &str,
) -> Result<bool> {
    let removed: i64 = sqlx::query_scalar(
        r#"
        SELECT EXISTS(
            SELECT 1 FROM sync_removed_peers
            WHERE (device_id = ? OR endpoint_id = ?)
              AND (restored_at_ms IS NULL OR removed_at_ms > restored_at_ms)
        )
        "#,
    )
    .bind(device_id)
    .bind(endpoint_id)
    .fetch_one(pool)
    .await
    .context("check removed sync peer")?;
    Ok(removed != 0)
}

pub async fn removed_peer_ids(pool: &SqlitePool) -> Result<HashSet<String>> {
    let rows = sqlx::query_scalar(
        r#"
        SELECT device_id FROM sync_removed_peers
        WHERE restored_at_ms IS NULL OR removed_at_ms > restored_at_ms
        "#,
    )
    .fetch_all(pool)
    .await
    .context("list removed sync peers")?;
    Ok(rows.into_iter().collect())
}

pub async fn removed_devices(pool: &SqlitePool) -> Result<Vec<RemovedDevice>> {
    let rows = sqlx::query(
        r#"
        SELECT device_id, endpoint_id, removed_at_ms, restored_at_ms
        FROM sync_removed_peers
        WHERE endpoint_id NOT LIKE 'legacy:%'
        ORDER BY removed_at_ms ASC
        "#,
    )
    .fetch_all(pool)
    .await
    .context("list removed sync devices")?;
    rows.into_iter()
        .map(|row| {
            Ok(RemovedDevice {
                device_id: row.try_get("device_id")?,
                endpoint_id: row.try_get("endpoint_id")?,
                removed_at_ms: row.try_get("removed_at_ms")?,
                restored_at_ms: row.try_get("restored_at_ms")?,
            })
        })
        .collect()
}

pub async fn latest_removed_at_ms(pool: &SqlitePool) -> Result<i64> {
    let value: Option<i64> = sqlx::query_scalar(
        r#"
        SELECT MAX(MAX(removed_at_ms, COALESCE(restored_at_ms, 0)))
        FROM sync_removed_peers WHERE endpoint_id NOT LIKE 'legacy:%'
        "#,
    )
    .fetch_one(pool)
    .await
    .context("read latest removed device timestamp")?;
    Ok(value.unwrap_or(0))
}

/// 合并其他设备或 Hub 传来的删除标记，并清掉对应路由和投递状态。
pub async fn merge_removed_devices(pool: &SqlitePool, devices: &[RemovedDevice]) -> Result<bool> {
    let mut transaction = pool
        .begin()
        .await
        .context("begin merging removed sync devices")?;
    let mut changed = false;
    for device in devices {
        let now = Utc::now();
        let merged = sqlx::query(
            r#"
            INSERT INTO sync_removed_peers (
                device_id, endpoint_id, removed_at_ms, restored_at_ms, created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?)
            ON CONFLICT(device_id) DO UPDATE SET
                endpoint_id = excluded.endpoint_id,
                removed_at_ms = MAX(sync_removed_peers.removed_at_ms, excluded.removed_at_ms),
                restored_at_ms = CASE
                    WHEN excluded.restored_at_ms IS NULL THEN sync_removed_peers.restored_at_ms
                    ELSE MAX(COALESCE(sync_removed_peers.restored_at_ms, 0), excluded.restored_at_ms)
                END,
                updated_at = excluded.updated_at
            WHERE sync_removed_peers.endpoint_id <> excluded.endpoint_id
               OR sync_removed_peers.removed_at_ms < excluded.removed_at_ms
               OR (
                   excluded.restored_at_ms IS NOT NULL
                   AND COALESCE(sync_removed_peers.restored_at_ms, 0) < excluded.restored_at_ms
               )
            "#,
        )
        .bind(&device.device_id)
        .bind(&device.endpoint_id)
        .bind(device.removed_at_ms)
        .bind(device.restored_at_ms)
        .bind(now)
        .bind(now)
        .execute(&mut *transaction)
        .await
        .context("merge removed sync device")?;
        changed |= merged.rows_affected() > 0;

        let (stored_removed_at_ms, stored_restored_at_ms): (i64, Option<i64>) = sqlx::query_as(
            "SELECT removed_at_ms, restored_at_ms FROM sync_removed_peers WHERE device_id = ?",
        )
        .bind(&device.device_id)
        .fetch_one(&mut *transaction)
        .await
        .context("read merged sync device membership")?;
        let effectively_removed = stored_restored_at_ms
            .is_none_or(|restored_at_ms| stored_removed_at_ms > restored_at_ms);
        if effectively_removed {
            let target_id = format!("peer:{}", device.device_id);
            let deliveries = sqlx::query("DELETE FROM sync_item_targets WHERE target_id = ?")
                .bind(&target_id)
                .execute(&mut *transaction)
                .await
                .context("clear removed peer deliveries")?;
            sqlx::query("DELETE FROM sync_target_cursors WHERE target_id = ?")
                .bind(&target_id)
                .execute(&mut *transaction)
                .await
                .context("clear removed peer push cursor")?;
            let peers =
                sqlx::query("DELETE FROM sync_peers WHERE device_id = ? OR endpoint_id = ?")
                    .bind(&device.device_id)
                    .bind(&device.endpoint_id)
                    .execute(&mut *transaction)
                    .await
                    .context("purge removed sync peer route")?;
            changed |= deliveries.rows_affected() > 0 || peers.rows_affected() > 0;
        }
    }
    transaction
        .commit()
        .await
        .context("commit removed sync devices")?;
    Ok(changed)
}

/// 忘记单个对端及其投递状态，并阻止发现与 Hub 设备列表将它自动加回。
pub async fn remove_peer(pool: &SqlitePool, device_id: &str) -> Result<Option<RemovedDevice>> {
    let mut transaction = pool.begin().await.context("begin removing sync peer")?;
    let endpoint_id: Option<String> =
        sqlx::query_scalar("SELECT endpoint_id FROM sync_peers WHERE device_id = ?")
            .bind(device_id)
            .fetch_optional(&mut *transaction)
            .await
            .context("find sync peer to remove")?;
    let Some(endpoint_id) = endpoint_id else {
        transaction
            .rollback()
            .await
            .context("rollback missing sync peer removal")?;
        return Ok(None);
    };

    let now = Utc::now();
    let removed = RemovedDevice {
        device_id: device_id.to_owned(),
        endpoint_id,
        removed_at_ms: now.timestamp_millis(),
        restored_at_ms: None,
    };
    sqlx::query(
        r#"
        INSERT INTO sync_removed_peers (
            device_id, endpoint_id, removed_at_ms, created_at, updated_at
        ) VALUES (?, ?, ?, ?, ?)
        ON CONFLICT(device_id) DO UPDATE SET
            endpoint_id = excluded.endpoint_id,
            removed_at_ms = excluded.removed_at_ms,
            updated_at = excluded.updated_at
        "#,
    )
    .bind(&removed.device_id)
    .bind(&removed.endpoint_id)
    .bind(removed.removed_at_ms)
    .bind(now)
    .bind(now)
    .execute(&mut *transaction)
    .await
    .context("remember removed sync peer")?;

    let target_id = format!("peer:{device_id}");
    sqlx::query("DELETE FROM sync_item_targets WHERE target_id = ?")
        .bind(&target_id)
        .execute(&mut *transaction)
        .await
        .context("clear forgotten peer deliveries")?;
    sqlx::query("DELETE FROM sync_target_cursors WHERE target_id = ?")
        .bind(&target_id)
        .execute(&mut *transaction)
        .await
        .context("clear forgotten peer push cursor")?;
    sqlx::query("DELETE FROM sync_peers WHERE device_id = ?")
        .bind(device_id)
        .execute(&mut *transaction)
        .await
        .context("delete sync peer")?;
    transaction
        .commit()
        .await
        .context("commit removing sync peer")?;
    Ok(Some(removed))
}
