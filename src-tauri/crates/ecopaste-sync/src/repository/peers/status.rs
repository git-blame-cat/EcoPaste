use std::net::SocketAddr;

use anyhow::{Context, Result};
use chrono::{TimeZone, Utc};
use ecopaste_sync_protocol::PeerAnnouncement;
use sqlx::{Row, SqlitePool};

use crate::{
    identity::is_lan_ip,
    model::{SyncChannelState, SyncPeer, SyncPeerStatus, SyncWindowCursor},
};

/// Refreshes the volatile routes of a paired endpoint discovered on the local network.
pub async fn update_peer_routes(
    pool: &SqlitePool,
    endpoint_id: &str,
    direct_addresses: &[String],
    refresh_presence: bool,
) -> Result<bool> {
    let now = Utc::now();
    let direct_addresses = serde_json::to_string(&lan_direct_addresses(direct_addresses))?;
    let result = sqlx::query(
        r#"
        UPDATE sync_peers
        SET direct_addresses = CASE WHEN ? = '[]' THEN direct_addresses ELSE ? END,
            relay_urls = '[]',
            last_seen_ms = ?, updated_at = ?
        WHERE endpoint_id = ?
          AND ((? != '[]' AND direct_addresses != ?)
            OR relay_urls != '[]')
        "#,
    )
    .bind(&direct_addresses)
    .bind(&direct_addresses)
    .bind(now.timestamp_millis())
    .bind(now)
    .bind(endpoint_id)
    .bind(&direct_addresses)
    .bind(&direct_addresses)
    .execute(pool)
    .await
    .context("refresh discovered peer routes")?;
    let routes_changed = result.rows_affected() > 0;
    if !routes_changed && refresh_presence {
        sqlx::query("UPDATE sync_peers SET last_seen_ms = ?, updated_at = ? WHERE endpoint_id = ?")
            .bind(now.timestamp_millis())
            .bind(now)
            .bind(endpoint_id)
            .execute(pool)
            .await
            .context("refresh discovered peer presence")?;
    }
    Ok(routes_changed)
}

/// Resolves a paired device from its stable Iroh endpoint identity.
pub async fn peer_device_id_by_endpoint(
    pool: &SqlitePool,
    endpoint_id: &str,
) -> Result<Option<String>> {
    sqlx::query_scalar("SELECT device_id FROM sync_peers WHERE endpoint_id = ?")
        .bind(endpoint_id)
        .fetch_optional(pool)
        .await
        .context("find peer by endpoint")
}

pub(super) fn lan_direct_addresses(addresses: &[String]) -> Vec<String> {
    addresses
        .iter()
        .filter_map(|value| value.parse::<SocketAddr>().ok())
        .filter(|address| is_lan_ip(address.ip()))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .map(|address| address.to_string())
        .collect()
}

pub async fn list_peers(pool: &SqlitePool) -> Result<Vec<SyncPeer>> {
    let rows = sqlx::query(
        r#"
        SELECT device_id, device_name, platform, endpoint_id, direct_addresses,
               relay_urls, last_seen_ms
        FROM sync_peers
        ORDER BY last_seen_ms DESC
        "#,
    )
    .fetch_all(pool)
    .await
    .context("list sync peers")?;
    rows.into_iter()
        .map(|row| {
            let direct: String = row.try_get("direct_addresses")?;
            let relays: String = row.try_get("relay_urls")?;
            Ok(SyncPeer {
                announcement: PeerAnnouncement {
                    device_id: row.try_get("device_id")?,
                    device_name: row.try_get("device_name")?,
                    platform: row.try_get("platform")?,
                    endpoint_id: row.try_get("endpoint_id")?,
                    direct_addresses: serde_json::from_str(&direct)
                        .context("invalid peer direct addresses")?,
                    relay_urls: serde_json::from_str(&relays).context("invalid peer relay URLs")?,
                    last_seen_ms: row.try_get("last_seen_ms")?,
                },
            })
        })
        .collect()
}

pub async fn peer_window_cursor(pool: &SqlitePool, device_id: &str) -> Result<SyncWindowCursor> {
    let row = sqlx::query(
        "SELECT pull_cursor, catchup_before_seq, window_high_seq FROM sync_peers WHERE device_id = ?",
    )
    .bind(device_id)
    .fetch_optional(pool)
    .await
    .context("read peer sliding window cursor")?;
    let Some(row) = row else {
        return Ok(SyncWindowCursor::default());
    };
    let synced_seq: i64 = row.try_get("pull_cursor")?;
    let catchup_before: Option<i64> = row.try_get("catchup_before_seq")?;
    let window_high: i64 = row.try_get("window_high_seq")?;
    Ok(SyncWindowCursor {
        synced_seq: u64::try_from(synced_seq).unwrap_or(0),
        catchup_before: catchup_before.and_then(|value| u64::try_from(value).ok()),
        window_high: u64::try_from(window_high).unwrap_or(0),
    })
}

pub async fn update_peer_window_cursor(
    pool: &SqlitePool,
    device_id: &str,
    window: SyncWindowCursor,
) -> Result<()> {
    sqlx::query(
        r#"
        UPDATE sync_peers
        SET pull_cursor = ?, catchup_before_seq = ?, window_high_seq = ?, updated_at = ?
        WHERE device_id = ?
        "#,
    )
    .bind(i64::try_from(window.synced_seq).unwrap_or(i64::MAX))
    .bind(
        window
            .catchup_before
            .map(|value| i64::try_from(value).unwrap_or(i64::MAX)),
    )
    .bind(i64::try_from(window.window_high).unwrap_or(i64::MAX))
    .bind(Utc::now())
    .bind(device_id)
    .execute(pool)
    .await
    .context("update peer sliding window cursor")?;
    Ok(())
}

/// Advances a peer's `pull_cursor` across contiguous pushed sequences when no catch-up window is
/// open, avoiding redundant re-pulls of items already pushed directly over LAN.
pub async fn advance_peer_pull_cursor_contiguous(
    pool: &SqlitePool,
    device_id: &str,
    received_seqs: &[u64],
) -> Result<()> {
    if received_seqs.is_empty() {
        return Ok(());
    }
    let mut seqs = received_seqs
        .iter()
        .copied()
        .filter(|seq| *seq > 0)
        .collect::<Vec<_>>();
    if seqs.is_empty() {
        return Ok(());
    }
    seqs.sort_unstable();
    seqs.dedup();

    let mut transaction = pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .context("begin advancing peer pull cursor")?;
    let row = sqlx::query(
        "SELECT pull_cursor, catchup_before_seq, window_high_seq FROM sync_peers WHERE device_id = ?",
    )
    .bind(device_id)
    .fetch_optional(&mut *transaction)
    .await
    .context("read peer pull cursor for contiguous advance")?;
    let Some(row) = row else {
        transaction.rollback().await.ok();
        return Ok(());
    };
    let catchup_before: Option<i64> = row.try_get("catchup_before_seq")?;
    if catchup_before.is_some() {
        transaction.rollback().await.ok();
        return Ok(());
    }
    let current_cursor = u64::try_from(row.try_get::<i64, _>("pull_cursor")?).unwrap_or(0);
    let current_high = u64::try_from(row.try_get::<i64, _>("window_high_seq")?).unwrap_or(0);
    let mut next_cursor = current_cursor;
    for seq in seqs {
        if seq == next_cursor.saturating_add(1) {
            next_cursor = seq;
        }
    }
    if next_cursor == current_cursor {
        transaction.rollback().await.ok();
        return Ok(());
    }
    let next_high = current_high.max(next_cursor);
    sqlx::query(
        "UPDATE sync_peers SET pull_cursor = ?, window_high_seq = ?, updated_at = ? WHERE device_id = ?",
    )
    .bind(i64::try_from(next_cursor).unwrap_or(i64::MAX))
    .bind(i64::try_from(next_high).unwrap_or(i64::MAX))
    .bind(Utc::now())
    .bind(device_id)
    .execute(&mut *transaction)
    .await
    .context("advance peer contiguous pull cursor")?;
    transaction
        .commit()
        .await
        .context("commit peer contiguous pull cursor")?;
    Ok(())
}

/// Resets stale persisted peer connection states to `offline` on runtime startup.
pub async fn reset_peer_connections_offline(pool: &SqlitePool) -> Result<()> {
    sqlx::query(
        r#"
        UPDATE sync_peer_connections
        SET state = 'offline', connected_address = NULL, transport = NULL, updated_at = ?
        WHERE state <> 'offline'
        "#,
    )
    .bind(Utc::now())
    .execute(pool)
    .await
    .context("reset stale sync peer connections offline")?;
    Ok(())
}

pub async fn mark_peer_connecting(pool: &SqlitePool, device_id: &str) -> Result<()> {
    set_peer_connection(pool, device_id, "connecting", None, None, None, false).await
}

pub async fn mark_peer_offline(
    pool: &SqlitePool,
    device_id: &str,
    error: Option<&str>,
) -> Result<()> {
    set_peer_connection(pool, device_id, "offline", None, None, error, false).await
}

pub async fn mark_peer_error(pool: &SqlitePool, device_id: &str, error: &str) -> Result<()> {
    set_peer_connection(pool, device_id, "error", None, None, Some(error), false).await
}

pub async fn mark_peer_online(
    pool: &SqlitePool,
    device_id: &str,
    connected_address: Option<&str>,
    transport: Option<&str>,
) -> Result<()> {
    set_peer_connection(
        pool,
        device_id,
        "online",
        connected_address,
        transport,
        None,
        true,
    )
    .await
}

async fn set_peer_connection(
    pool: &SqlitePool,
    device_id: &str,
    state: &str,
    connected_address: Option<&str>,
    transport: Option<&str>,
    error: Option<&str>,
    succeeded: bool,
) -> Result<()> {
    let now = Utc::now();
    let success = succeeded.then_some(now);
    sqlx::query(
        r#"
        INSERT INTO sync_peer_connections (
            device_id, state, connected_address, transport, last_attempt_at,
            last_success_at, last_error, created_at, updated_at
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
        ON CONFLICT(device_id) DO UPDATE SET
            state = excluded.state,
            connected_address = COALESCE(excluded.connected_address, sync_peer_connections.connected_address),
            transport = COALESCE(excluded.transport, sync_peer_connections.transport),
            last_attempt_at = excluded.last_attempt_at,
            last_success_at = COALESCE(excluded.last_success_at, sync_peer_connections.last_success_at),
            last_error = excluded.last_error,
            updated_at = excluded.updated_at
        "#,
    )
    .bind(device_id)
    .bind(state)
    .bind(connected_address)
    .bind(transport)
    .bind(now)
    .bind(success)
    .bind(error)
    .bind(now)
    .bind(now)
    .execute(pool)
    .await
    .context("update sync peer connection")?;
    Ok(())
}

pub async fn list_peer_statuses(pool: &SqlitePool) -> Result<Vec<SyncPeerStatus>> {
    let rows = sqlx::query(
        r#"
        SELECT p.device_id, p.device_name, p.platform, p.endpoint_id,
               p.direct_addresses, p.relay_urls, p.last_seen_ms,
               c.state, c.connected_address, c.transport, c.last_attempt_at,
               c.last_success_at, c.last_error
        FROM sync_peers p
        LEFT JOIN sync_peer_connections c ON c.device_id = p.device_id
        ORDER BY p.last_seen_ms DESC
        "#,
    )
    .fetch_all(pool)
    .await
    .context("list sync peer statuses")?;
    rows.into_iter()
        .map(|row| {
            let direct: String = row.try_get("direct_addresses")?;
            let relays: String = row.try_get("relay_urls")?;
            let state: Option<String> = row.try_get("state")?;
            let last_seen_ms: i64 = row.try_get("last_seen_ms")?;
            Ok(SyncPeerStatus {
                device_id: row.try_get("device_id")?,
                device_name: row.try_get("device_name")?,
                platform: row.try_get("platform")?,
                endpoint_id: row.try_get("endpoint_id")?,
                direct_addresses: serde_json::from_str(&direct)
                    .context("invalid peer direct addresses")?,
                relay_urls: serde_json::from_str(&relays).context("invalid peer relay URLs")?,
                state: channel_state(state.as_deref()),
                connected_address: row.try_get("connected_address")?,
                transport: row.try_get("transport")?,
                last_seen_at: Utc
                    .timestamp_millis_opt(last_seen_ms)
                    .single()
                    .map(|value| value.to_rfc3339()),
                last_attempt_at: row.try_get("last_attempt_at")?,
                last_success_at: row.try_get("last_success_at")?,
                last_error: row.try_get("last_error")?,
            })
        })
        .collect()
}

fn channel_state(value: Option<&str>) -> SyncChannelState {
    match value {
        Some("connecting") => SyncChannelState::Connecting,
        Some("online") => SyncChannelState::Online,
        Some("error") => SyncChannelState::Error,
        _ => SyncChannelState::Idle,
    }
}

/// Resolves a paired LAN peer's `(device_id, device_name)` from its QUIC endpoint identity.
pub async fn peer_by_endpoint_id(
    pool: &SqlitePool,
    endpoint_id: &str,
) -> Result<Option<(String, String)>> {
    sqlx::query_as("SELECT device_id, device_name FROM sync_peers WHERE endpoint_id = ? LIMIT 1")
        .bind(endpoint_id)
        .fetch_optional(pool)
        .await
        .context("lookup sync peer by endpoint id")
}

/// Sums `(completed, total)` sequence progress across online LAN peers currently running catch-up,
/// along with deduplicated display names of active peers.
///
/// Collapses sparse sequence gaps above `catchup_before_seq` to the actual count of pulled items
/// recorded in `sync_item_targets` when available so historical sequence holes do not inflate the
/// initial catch-up percentage.
pub async fn inbound_lan_catchup_window(
    pool: &SqlitePool,
    online_peer_ids: &[String],
) -> Result<(u64, u64, Vec<String>)> {
    if online_peer_ids.is_empty() {
        return Ok((0, 0, Vec::new()));
    }
    let mut query = sqlx::QueryBuilder::new(
        r#"
        SELECT p.device_name, p.pull_cursor, p.catchup_before_seq, p.window_high_seq,
               (
                   SELECT COUNT(*)
                   FROM sync_item_targets t
                   WHERE t.target_id = ('peer:' || p.device_id)
                     AND t.remote_seq >= p.catchup_before_seq
               ) AS pulled_in_window
        FROM sync_peers p
        WHERE p.catchup_before_seq IS NOT NULL
          AND p.device_id IN (
        "#,
    );
    let mut separated = query.separated(", ");
    for peer_id in online_peer_ids {
        separated.push_bind(peer_id);
    }
    query.push(") ORDER BY p.device_name ASC, p.device_id ASC");
    let rows = query
        .build()
        .fetch_all(pool)
        .await
        .context("read inbound LAN peer catchup cursors")?;

    let mut completed = 0_u64;
    let mut total = 0_u64;
    let mut peer_names = Vec::new();
    for row in rows {
        let device_name: String = row.try_get("device_name")?;
        let synced = u64::try_from(row.try_get::<i64, _>("pull_cursor")?).unwrap_or(0);
        let before = row
            .try_get::<Option<i64>, _>("catchup_before_seq")?
            .and_then(|value| u64::try_from(value).ok());
        let high = u64::try_from(row.try_get::<i64, _>("window_high_seq")?).unwrap_or(0);
        let pulled = u64::try_from(row.try_get::<i64, _>("pulled_in_window")?).unwrap_or(0);
        let cursor = SyncWindowCursor {
            synced_seq: synced,
            catchup_before: before,
            window_high: high,
        };
        let (peer_completed, peer_total) = cursor.catchup_counts(pulled);
        completed = completed.saturating_add(peer_completed);
        total = total.saturating_add(peer_total);
        let trimmed = device_name.trim();
        if peer_total > 0 && !trimmed.is_empty() && !peer_names.iter().any(|name| name == trimmed) {
            peer_names.push(trimmed.to_owned());
        }
    }
    Ok((completed, total, peer_names))
}
