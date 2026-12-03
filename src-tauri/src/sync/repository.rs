use std::{
    collections::{HashMap, HashSet},
    net::SocketAddr,
};

use anyhow::{Context, Result};
use chrono::{TimeZone, Utc};
use ecopaste_sync_protocol::{PeerAnnouncement, RemovedDevice};
use serde::{Deserialize, Serialize};
use sqlx::{Row, SqliteConnection, SqlitePool};

use super::{
    identity::is_lan_ip,
    item_status::{ContentLevel, ItemStatusFacts, TargetFact},
    model::{
        StoredBlob, StoredContentObject, SyncChannelState, SyncItemOrigin, SyncItemStatus,
        SyncLocalContentState, SyncPeer, SyncPeerStatus, SyncWindowCursor,
    },
};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalDownloadTarget {
    pub destination_kind: String,
    pub destination: String,
    pub expected_size: u64,
    pub is_directory: bool,
}

#[derive(Clone, Debug)]
pub struct ExternalDownloadSession {
    pub item_id: String,
    pub targets: Vec<ExternalDownloadTarget>,
}

mod delivery;
mod peers;
mod state;

pub use delivery::*;
pub use peers::*;
pub use state::*;

const CLOUD_CURSOR_KEY: &str = "cloud_synced_seq";
const CLOUD_CATCHUP_BEFORE_KEY: &str = "cloud_catchup_before";
const CLOUD_WINDOW_HIGH_KEY: &str = "cloud_window_high";
const CLOUD_TARGET: &str = "cloud";
const HISTORY_BACKFILL_GROUP_KEY: &str = "history_backfill_group_id";
const HISTORY_BACKFILL_VERSION: u8 = 4;
const LAST_SUCCESS_KEY: &str = "last_success_at";

async fn state_value(pool: &SqlitePool, key: &str) -> Result<Option<String>> {
    sqlx::query_scalar("SELECT value FROM sync_state WHERE key = ?")
        .bind(key)
        .fetch_optional(pool)
        .await
        .with_context(|| format!("read sync state {key}"))
}

async fn set_state_value(pool: &SqlitePool, key: &str, value: &str) -> Result<()> {
    let mut connection = pool
        .acquire()
        .await
        .context("acquire sync state connection")?;
    set_state_value_on(&mut connection, key, value).await
}

async fn set_state_value_on(
    connection: &mut SqliteConnection,
    key: &str,
    value: &str,
) -> Result<()> {
    let now = Utc::now();
    sqlx::query(
        r#"
        INSERT INTO sync_state (key, value, created_at, updated_at)
        VALUES (?, ?, ?, ?)
        ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at
        "#,
    )
    .bind(key)
    .bind(value)
    .bind(now)
    .bind(now)
    .execute(connection)
    .await
    .with_context(|| format!("write sync state {key}"))?;
    Ok(())
}
