use super::*;

const SERVING_CATCHUP_IDLE_RETENTION: Duration = Duration::from_secs(30);
pub(super) const REALTIME_TRANSFER_RECENCY_MS: i64 = 120_000;

/// Returns whether an attachment transfer should appear as an individual `TransferCenter` row:
/// all file transfers (realtime and backfill), plus realtime/manual images, while historical
/// images report through aggregate catch-up/backfill progress instead of flooding transfer history.
pub(super) fn tracks_individual_transfer(
    kind: &str,
    is_realtime: bool,
    manual_share: bool,
    payload_updated_at_ms: i64,
    now_ms: i64,
) -> bool {
    if kind == "files" {
        return true;
    }
    kind == "image"
        && (manual_share
            || (is_realtime
                && payload_updated_at_ms >= now_ms.saturating_sub(REALTIME_TRANSFER_RECENCY_MS)))
}

/// Applies a session-monotonic percentage floor while inbound metadata catch-up is active so
/// one faster channel completing never causes the combined progress to jump backward.
fn stabilize_metadata_progress(peak_bp: &AtomicU64, completed: u64, total: u64) -> (u64, u64) {
    if total == 0 {
        peak_bp.store(0, Ordering::Release);
        return (0, 0);
    }
    let raw_bp = u64::try_from((u128::from(completed) * 10_000 / u128::from(total)).min(10_000))
        .unwrap_or(10_000);
    let mut prev = peak_bp.load(Ordering::Acquire);
    let effective_bp = loop {
        if raw_bp <= prev {
            break prev;
        }
        match peak_bp.compare_exchange_weak(prev, raw_bp, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => break raw_bp,
            Err(actual) => prev = actual,
        }
    };
    if raw_bp >= effective_bp {
        return (completed.min(total), total);
    }
    let adjusted_completed =
        u64::try_from((u128::from(total) * u128::from(effective_bp)).div_ceil(10_000))
            .unwrap_or(total)
            .min(total);
    (adjusted_completed, total)
}

/// Combine completed inbound attachment pulls with remaining pending pulls.
fn combine_attachment_catchup_counts(completed: u64, remaining: u64) -> (u64, u64) {
    if remaining == 0 {
        (0, 0)
    } else {
        (completed, completed.saturating_add(remaining))
    }
}

fn retain_serving_catchup(
    now: Instant,
    entry: &runtime_state::ServingCatchupEntry,
    active_transfers: u64,
) -> bool {
    is_serving_catchup_active(entry, active_transfers)
        || now.saturating_duration_since(entry.last_activity) < SERVING_CATCHUP_IDLE_RETENTION
}

fn is_serving_catchup_active(
    entry: &runtime_state::ServingCatchupEntry,
    active_transfers: u64,
) -> bool {
    active_transfers > 0 || entry.in_flight_blobs > 0 || entry.active_window
}

impl SyncManager {
    /// Makes visible Android surfaces reread committed status without changing network state.
    #[cfg(target_os = "android")]
    pub fn notify_status_refresh(&self) {
        self.emit_updated();
    }

    pub async fn status(&self) -> Result<SyncStatus> {
        let settings = self.host.sync_settings();
        let identity = self.identity.snapshot();
        let pool = self.pool().await;
        let paired = identity.group.is_some();
        let cloud_active =
            settings.enabled && paired && settings.cloud_enabled && server_is_configured(&settings);
        let online_peers = if settings.enabled && paired && settings.lan_enabled {
            self.runtime_state.online_lan_peer_ids()
        } else {
            Vec::new()
        };
        let (pending_events, pending_manual_items, peer_count) =
            repository::status_counts(&pool, settings.sync_sensitive, cloud_active, &online_peers)
                .await?;
        let mut peers = repository::list_peer_statuses(&pool).await?;
        let mut lan = self
            .runtime_state
            .lan_status
            .read()
            .expect("LAN sync status poisoned")
            .clone();
        let mut cloud_transfer = self
            .runtime_state
            .cloud_status
            .read()
            .expect("cloud sync status poisoned")
            .clone();
        let mut cloud_watch = self
            .runtime_state
            .cloud_watch_status
            .read()
            .expect("cloud watch status poisoned")
            .clone();
        for peer in &mut peers {
            peer.relay_urls.clear();
            if peer.transport.as_deref() == Some("relay") {
                peer.state = SyncChannelState::Idle;
                peer.connected_address = None;
                peer.transport = None;
            }
            if let Some(connection) = self.cached_lan_connection(&peer.device_id) {
                let (connected_address, transport) = connection_path(&connection);
                peer.state = SyncChannelState::Online;
                peer.connected_address = connected_address;
                peer.transport = transport.map(str::to_owned);
            } else if peer.state == SyncChannelState::Online {
                peer.state = SyncChannelState::Idle;
                peer.connected_address = None;
                peer.transport = None;
            }
        }
        if !settings.enabled || identity.group.is_none() {
            lan = SyncChannelStatus::new(SyncChannelState::Disabled);
            cloud_transfer = SyncChannelStatus::new(SyncChannelState::Disabled);
            cloud_watch = SyncChannelStatus::new(SyncChannelState::Disabled);
            for peer in &mut peers {
                peer.state = SyncChannelState::Disabled;
            }
        } else {
            if !settings.lan_enabled {
                lan = SyncChannelStatus::new(SyncChannelState::Disabled);
                for peer in &mut peers {
                    peer.state = SyncChannelState::Disabled;
                }
            } else if peers
                .iter()
                .any(|peer| peer.state == SyncChannelState::Online)
            {
                lan.state = SyncChannelState::Online;
                lan.last_error = None;
            } else if lan.state == SyncChannelState::Online {
                lan.state = SyncChannelState::Idle;
                lan.last_error = None;
            }
            if !server_is_configured(&settings) {
                cloud_transfer = SyncChannelStatus::new(SyncChannelState::Disabled);
                cloud_watch = SyncChannelStatus::new(SyncChannelState::Disabled);
            }
        }
        for peer in &mut peers {
            if peer.state != SyncChannelState::Error {
                peer.last_error = None;
            }
        }
        peers.sort_by_key(|peer| peer.state != SyncChannelState::Online);
        let cloud = merge_cloud_status(&cloud_transfer, &cloud_watch);
        let cloud_path = self
            .runtime_state
            .cloud_path
            .read()
            .expect("cloud connection route poisoned")
            .clone();
        let (backfill, inbound_catchup, serving_catchups) =
            if settings.enabled && identity.group.is_some() {
                let backfill = repository::backfill_progress(
                    &pool,
                    settings.sync_sensitive,
                    cloud_active,
                    &online_peers,
                )
                .await?;
                let inbound_catchup = self
                    .inbound_catchup_progress(&pool, cloud_active, &online_peers)
                    .await?;
                let serving_catchups = self.serving_catchup_statuses();
                (backfill, inbound_catchup, serving_catchups)
            } else {
                (None, None, Vec::new())
            };
        Ok(SyncStatus {
            enabled: settings.enabled,
            lan_enabled: settings.lan_enabled,
            cloud_enabled: settings.cloud_enabled,
            cloud_relay_mode: settings.cloud_relay_mode,
            cloud_relay_auth_configured: identity.cloud_relay_auth_token.is_some(),
            paired: identity.group.is_some(),
            device_id: identity.device_id,
            device_name: identity.device_name,
            group_id: identity.group.map(|group| group.group_id),
            endpoint_id: self
                .identity
                .secret_key()
                .map(|key| key.public().to_string())
                .unwrap_or_default(),
            cloud_endpoint_id: settings.server_endpoint_id,
            cloud_direct_addresses: settings.server_direct_addresses,
            cloud_relay_urls: settings.server_relay_urls,
            pending_events,
            pending_manual_items,
            peer_count,
            last_success_at: repository::last_success(&pool).await?,
            lan,
            cloud,
            cloud_watch,
            cloud_connected_address: cloud_path.address,
            cloud_transport: cloud_path.transport,
            cloud_server_version: self
                .runtime_state
                .cloud_server_version
                .read()
                .expect("cloud server version poisoned")
                .clone(),
            backfill,
            inbound_catchup,
            serving_catchups,
            peers,
        })
    }

    async fn inbound_catchup_progress(
        &self,
        pool: &SqlitePool,
        cloud_enabled: bool,
        online_peer_ids: &[String],
    ) -> Result<Option<SyncInboundCatchupProgress>> {
        let mut metadata_completed = 0_u64;
        let mut metadata_total = 0_u64;
        let mut metadata_sources = SyncInboundCatchupSources::default();
        if cloud_enabled {
            let cursor = repository::cloud_window_cursor(pool).await?;
            if let Some(before) = cursor.catchup_before {
                let pulled =
                    repository::count_pulled_items_in_window(pool, CLOUD_TARGET, before).await?;
                let (cloud_completed, cloud_total) = cursor.catchup_counts(pulled);
                metadata_completed = metadata_completed.saturating_add(cloud_completed);
                metadata_total = metadata_total.saturating_add(cloud_total);
                if cloud_total > 0 {
                    metadata_sources.cloud = true;
                }
            }
        }
        if !online_peer_ids.is_empty() {
            let (lan_completed, lan_total, lan_peers) =
                repository::inbound_lan_catchup_window(pool, online_peer_ids).await?;
            metadata_completed = metadata_completed.saturating_add(lan_completed);
            metadata_total = metadata_total.saturating_add(lan_total);
            metadata_sources.peers = lan_peers;
        }
        let (metadata_completed, metadata_total) = stabilize_metadata_progress(
            &self.runtime_state.inbound_metadata_peak_bp,
            metadata_completed,
            metadata_total,
        );
        if metadata_total == 0 {
            metadata_sources = SyncInboundCatchupSources::default();
        }

        let (remaining_attachments, attachment_sources) =
            repository::reachable_pending_blob_pull_summary(pool, cloud_enabled, online_peer_ids)
                .await?;
        let attachment_completed = self
            .runtime_state
            .inbound_attachment_completed
            .load(Ordering::Acquire);
        if metadata_total == 0 && remaining_attachments == 0 {
            if attachment_completed > 0 {
                self.runtime_state
                    .inbound_attachment_completed
                    .store(0, Ordering::Release);
            }
            return Ok(None);
        }
        let (attachment_completed, attachment_total) =
            combine_attachment_catchup_counts(attachment_completed, remaining_attachments);

        Ok(Some(SyncInboundCatchupProgress {
            metadata_completed,
            metadata_total,
            metadata_sources,
            attachment_completed,
            attachment_total,
            attachment_sources,
        }))
    }

    pub(super) fn record_peer_catchup_serve(
        &self,
        device_id: &str,
        device_name: &str,
        served_count: u64,
        remaining_count: u64,
        has_more: bool,
    ) {
        let now = Instant::now();
        let mut sessions = self
            .runtime_state
            .serving_catchup_sessions
            .write()
            .expect("serving catchup sessions poisoned");
        sessions.retain(|_, entry| retain_serving_catchup(now, entry, 0));
        if !has_more && served_count < 8 {
            if let Some(existing) = sessions.get_mut(device_id) {
                existing.served_items = existing.served_items.saturating_add(served_count);
                existing.remaining_items = 0;
                existing.active_window = false;
                existing.last_activity = now;
            }
            return;
        }
        let entry = sessions.entry(device_id.to_owned()).or_insert_with(|| {
            runtime_state::ServingCatchupEntry {
                device_id: device_id.to_owned(),
                device_name: device_name.to_owned(),
                served_items: 0,
                remaining_items: 0,
                served_attachments: 0,
                in_flight_blobs: 0,
                active_window: has_more,
                last_activity: now,
            }
        });
        entry.device_name = device_name.to_owned();
        entry.served_items = entry.served_items.saturating_add(served_count);
        entry.remaining_items = if has_more { remaining_count.max(1) } else { 0 };
        entry.active_window = has_more;
        entry.last_activity = now;
    }

    /// Marks a `GetBlob` serve in flight for an existing peer catch-up session.
    pub(super) fn begin_peer_catchup_blob(
        &self,
        device_id: &str,
        device_name: &str,
    ) -> Option<PeerCatchupBlobGuard<'_>> {
        let now = Instant::now();
        let mut sessions = self
            .runtime_state
            .serving_catchup_sessions
            .write()
            .expect("serving catchup sessions poisoned");
        let entry = sessions.get_mut(device_id)?;
        entry.device_name = device_name.to_owned();
        entry.in_flight_blobs = entry.in_flight_blobs.saturating_add(1);
        entry.last_activity = now;
        Some(PeerCatchupBlobGuard {
            manager: self,
            device_id: device_id.to_owned(),
            device_name: device_name.to_owned(),
            finished: false,
        })
    }

    fn serving_catchup_statuses(&self) -> Vec<SyncPeerCatchupStatus> {
        let now = Instant::now();
        let mut active_by_target: HashMap<String, u64> = HashMap::new();
        for task in self.delivery.tasks() {
            if task.direction != super::super::progress::TransferDirection::Serve {
                continue;
            }
            let active = !matches!(
                task.phase,
                super::super::progress::TransferPhase::Available
                    | super::super::progress::TransferPhase::Completed
                    | super::super::progress::TransferPhase::Failed
                    | super::super::progress::TransferPhase::Canceled
            );
            if active {
                let entry = active_by_target.entry(task.target).or_insert(0);
                *entry = entry.saturating_add(1);
            }
        }

        let mut sessions = self
            .runtime_state
            .serving_catchup_sessions
            .write()
            .expect("serving catchup sessions poisoned");
        sessions.retain(|device_id, entry| {
            let target = format!("peer:{device_id}");
            let active_transfers = active_by_target.get(&target).copied().unwrap_or(0);
            retain_serving_catchup(now, entry, active_transfers)
        });
        sessions
            .values()
            .filter_map(|entry| {
                let target = format!("peer:{}", entry.device_id);
                let active_transfers = active_by_target.get(&target).copied().unwrap_or(0);
                if !is_serving_catchup_active(entry, active_transfers) {
                    return None;
                }
                Some(SyncPeerCatchupStatus {
                    device_id: entry.device_id.clone(),
                    device_name: entry.device_name.clone(),
                    served_items: entry.served_items,
                    remaining_items: entry.remaining_items,
                    served_attachments: entry.served_attachments,
                    active_transfers: active_transfers.max(entry.in_flight_blobs),
                })
            })
            .collect()
    }
}

pub(super) fn update_channel_status(
    lock: &RwLock<SyncChannelStatus>,
    state: SyncChannelState,
    error: Option<&str>,
    succeeded: bool,
    next_retry_at: Option<&str>,
) {
    let mut status = lock.write().expect("sync channel status poisoned");
    if state == SyncChannelState::Disabled {
        *status = SyncChannelStatus::new(state);
        return;
    }
    let now = Utc::now().to_rfc3339();
    status.state = state;
    if matches!(
        state,
        SyncChannelState::Connecting | SyncChannelState::Online | SyncChannelState::Error
    ) {
        status.last_attempt_at = Some(now.clone());
    }
    if succeeded {
        status.last_success_at = Some(now);
    }
    status.last_error = error.map(str::to_owned);
    status.next_retry_at = next_retry_at.map(str::to_owned);
}

fn merge_cloud_status(
    transfer: &SyncChannelStatus,
    watch: &SyncChannelStatus,
) -> SyncChannelStatus {
    if transfer.state == SyncChannelState::Disabled && watch.state == SyncChannelState::Disabled {
        return SyncChannelStatus::new(SyncChannelState::Disabled);
    }
    let transfer_healthy = transfer.state == SyncChannelState::Online;
    let watch_healthy = watch.state == SyncChannelState::Online;
    let state = match (transfer_healthy, watch_healthy) {
        (true, true) => SyncChannelState::Online,
        (true, false) if watch.state == SyncChannelState::Error => SyncChannelState::Degraded,
        (false, true) if transfer.state == SyncChannelState::Error => SyncChannelState::Degraded,
        (true, false) | (false, true) => SyncChannelState::Online,
        (false, false)
            if transfer.state == SyncChannelState::Connecting
                || watch.state == SyncChannelState::Connecting =>
        {
            SyncChannelState::Connecting
        }
        (false, false)
            if transfer.state == SyncChannelState::Error
                || watch.state == SyncChannelState::Error =>
        {
            SyncChannelState::Error
        }
        _ => SyncChannelState::Idle,
    };
    SyncChannelStatus {
        state,
        last_attempt_at: latest_timestamp(
            transfer.last_attempt_at.as_ref(),
            watch.last_attempt_at.as_ref(),
        ),
        last_success_at: latest_timestamp(
            transfer.last_success_at.as_ref(),
            watch.last_success_at.as_ref(),
        ),
        last_error: if transfer_healthy && !watch_healthy {
            watch.last_error.clone()
        } else if watch_healthy && !transfer_healthy {
            transfer.last_error.clone()
        } else {
            transfer
                .last_error
                .clone()
                .or_else(|| watch.last_error.clone())
        },
        next_retry_at: earliest_timestamp(
            transfer.next_retry_at.as_ref(),
            watch.next_retry_at.as_ref(),
        ),
    }
}

fn latest_timestamp(left: Option<&String>, right: Option<&String>) -> Option<String> {
    match (left, right) {
        (Some(left), Some(right)) => Some(left.max(right).clone()),
        (Some(value), None) | (None, Some(value)) => Some(value.clone()),
        (None, None) => None,
    }
}

fn earliest_timestamp(left: Option<&String>, right: Option<&String>) -> Option<String> {
    match (left, right) {
        (Some(left), Some(right)) => Some(left.min(right).clone()),
        (Some(value), None) | (None, Some(value)) => Some(value.clone()),
        (None, None) => None,
    }
}
