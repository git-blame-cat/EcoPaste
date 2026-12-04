mod lan_peer;
mod membership;

use ecopaste_sync_protocol::MAX_ITEMS_PER_BATCH;

use super::*;

impl SyncManager {
    pub(super) async fn run_cloud_cycle(self: &Arc<Self>) -> Result<()> {
        let _guard = self.runtime_state.cloud_cycle_lock.lock().await;
        let result = self
            .run_cycle_locked(SyncTarget::Cloud, None, Duration::ZERO)
            .await;
        drop(_guard);
        notify_cleanup_ready(&self.runtime_state);
        result.map(|_| ())
    }

    /// Runs one actor-owned peer cycle and preserves the transport failure category.
    pub(super) async fn run_lan_peer_actor_cycle(
        self: &Arc<Self>,
        device_id: &str,
        connect_timeout: Duration,
    ) -> Result<LanPeerSyncOutcome> {
        let _guard = self.sync_activity_guard().await;
        self.run_cycle_locked(SyncTarget::Lan, Some(device_id), connect_timeout)
            .await?
            .context("LAN peer cycle produced no outcome")
    }

    fn spawn_history_backfill_if_needed(self: &Arc<Self>, group: GroupSecrets) {
        let manager = self.clone();
        tokio::spawn(async move {
            let Ok(_maintenance_guard) = manager.maintenance_lock.try_lock() else {
                return;
            };
            let _activity = manager.sync_activity_guard().await;
            if manager.is_storage_suspended() {
                return;
            }
            let pool = manager.pool().await;
            match repository::history_backfill_completed(&pool, &group.group_id).await {
                Ok(true) => return,
                Ok(false) => {}
                Err(error) => {
                    log::debug!("check history backfill status failed: {error:#}");
                    return;
                }
            }
            if let Err(error) = manager.backfill_local_history(&pool, &group).await {
                log::warn!("background local history backfill deferred: {error:#}");
                return;
            }
            manager.wake_transfer();
        });
    }

    pub(super) async fn run_cycle_locked(
        self: &Arc<Self>,
        target: SyncTarget,
        peer_device_id: Option<&str>,
        lan_connect_timeout: Duration,
    ) -> Result<Option<LanPeerSyncOutcome>> {
        let settings = self.host.sync_settings();
        let identity = self.identity.snapshot();
        if !settings.enabled {
            self.set_channel_status(SyncTarget::Lan, SyncChannelState::Disabled, None, false);
            self.set_channel_status(SyncTarget::Cloud, SyncChannelState::Disabled, None, false);
            self.stop_runtime().await?;
            return Ok(None);
        }
        let Some(group) = identity.group else {
            self.set_channel_status(SyncTarget::Lan, SyncChannelState::Disabled, None, false);
            self.set_channel_status(SyncTarget::Cloud, SyncChannelState::Disabled, None, false);
            self.stop_runtime().await?;
            return Ok(None);
        };
        if !settings.lan_enabled {
            self.set_channel_status(SyncTarget::Lan, SyncChannelState::Disabled, None, false);
        }
        if !settings.lan_enabled && !server_is_configured(&settings) {
            self.set_channel_status(SyncTarget::Cloud, SyncChannelState::Disabled, None, false);
            self.stop_runtime().await?;
            self.emit_updated();
            if target == SyncTarget::Cloud {
                bail!("云端同步未配置");
            }
            return Ok(None);
        }
        let endpoint = self.ensure_endpoint(&settings).await?;
        let pool = self.pool().await;
        let cycle = SyncCycleContext {
            target,
            settings: settings.clone(),
            device_id: identity.device_id.clone(),
            device: self.device_announcement_for(
                &endpoint,
                &identity.device_id,
                &identity.device_name,
            ),
            group: group.clone(),
            endpoint: endpoint.clone(),
            pool: pool.clone(),
        };

        // Kick off one-time local history backfill in background without blocking realtime sync.
        self.spawn_history_backfill_if_needed(group.clone());

        let mut lan_succeeded = false;
        let mut lan_transfer_error = None;
        let mut lan_connection_error = None;
        let mut lan_attempted = false;
        let mut lan_failed = false;
        let mut requested_lan_outcome = None;
        if settings.lan_enabled && cycle.target != SyncTarget::Cloud {
            let peers = repository::list_peers(&pool)
                .await?
                .into_iter()
                .filter(|peer| peer.announcement.device_id != identity.device_id)
                .filter(|peer| {
                    peer_device_id.is_none_or(|device_id| peer.announcement.device_id == device_id)
                })
                .collect::<Vec<_>>();
            if peer_device_id.is_some() && peers.is_empty() {
                bail!("未找到指定的已配对设备");
            }
            let has_live_connection = peers.iter().any(|peer| {
                self.cached_lan_connection(&peer.announcement.device_id)
                    .is_some()
            });
            if peers.is_empty() {
                self.set_channel_status(SyncTarget::Lan, SyncChannelState::Idle, None, false);
            } else if !has_live_connection {
                self.set_channel_status(SyncTarget::Lan, SyncChannelState::Connecting, None, false);
            }
            lan_attempted = !peers.is_empty();
            let mut tasks = tokio::task::JoinSet::new();
            for peer in peers {
                tasks.spawn(
                    self.clone()
                        .sync_lan_peer(cycle.clone(), peer, lan_connect_timeout),
                );
            }
            while let Some(result) = tasks.join_next().await {
                let outcome = result.context("LAN peer sync task failed")??;
                if peer_device_id.is_some() {
                    requested_lan_outcome = Some(outcome.clone());
                }
                match outcome {
                    LanPeerSyncOutcome::Succeeded => lan_succeeded = true,
                    LanPeerSyncOutcome::ConnectionFailed(message) => {
                        lan_failed = true;
                        lan_connection_error.get_or_insert(message);
                    }
                    LanPeerSyncOutcome::TransferFailed(message) => {
                        lan_failed = true;
                        lan_transfer_error = Some(message);
                    }
                }
            }
            let any_peer_online = repository::list_peer_statuses(&pool)
                .await?
                .into_iter()
                .any(|peer| peer.state == SyncChannelState::Online);
            if lan_succeeded || any_peer_online {
                self.set_channel_status(SyncTarget::Lan, SyncChannelState::Online, None, true);
            } else if let Some(error) = lan_transfer_error.as_deref() {
                self.set_channel_status(
                    SyncTarget::Lan,
                    SyncChannelState::Error,
                    Some(error),
                    false,
                );
            } else {
                self.set_channel_status(SyncTarget::Lan, SyncChannelState::Idle, None, false);
            }
        }

        let mut cloud_succeeded = false;
        let mut cloud_superseded = false;
        let mut cloud_error = None;
        if cycle.target != SyncTarget::Lan {
            let cloud_cycle_started_at = Instant::now();
            match self.configured_cloud_connection(&settings) {
                Ok(Some(connection)) => {
                    let group_started_at = Instant::now();
                    let result = async {
                        let initialized_group =
                            self.ensure_cloud_group(&connection, &group).await?;
                        let group_elapsed = group_started_at.elapsed();
                        let transfer_started_at = Instant::now();
                        let latest = self.sync_cloud_control(&connection, &cycle).await?;
                        if latest.has_more {
                            self.wake_cloud_transfer();
                        }
                        Ok::<_, anyhow::Error>((
                            initialized_group,
                            group_elapsed,
                            transfer_started_at.elapsed(),
                        ))
                    }
                    .await;
                    match result {
                        Ok((initialized_group, group_elapsed, transfer_elapsed)) => {
                            self.set_cloud_path(&connection);
                            cloud_succeeded = true;
                            log::info!(
                                "cloud sync cycle completed: initializedGroup={initialized_group} groupMs={} transferMs={} totalMs={}",
                                group_elapsed.as_millis(),
                                transfer_elapsed.as_millis(),
                                cloud_cycle_started_at.elapsed().as_millis()
                            );
                        }
                        Err(error)
                            if error.downcast_ref::<CloudConnectionSuperseded>().is_some()
                                || is_locally_closed_cloud_connection(&connection) =>
                        {
                            cloud_superseded = true;
                            log::debug!(
                                "cloud sync cycle superseded by local connection replacement: connectionId={}",
                                connection.stable_id()
                            );
                            if self.cached_cloud_connection().is_some_and(|current| {
                                current.stable_id() != connection.stable_id()
                            }) {
                                self.wake_cloud_transfer();
                            }
                        }
                        Err(error) => {
                            log::warn!(
                                "cloud sync cycle failed: connectionId={} error={error:#}",
                                connection.stable_id(),
                            );
                            if should_invalidate_cloud_connection(&connection, &error) {
                                self.invalidate_cloud_connection(connection.stable_id());
                                self.runtime_state.watch_wake.notify_one();
                            }
                            cloud_error = Some(error.to_string());
                        }
                    }
                    if cloud_succeeded {
                        self.set_channel_status(
                            SyncTarget::Cloud,
                            SyncChannelState::Online,
                            None,
                            true,
                        );
                    } else if !cloud_superseded {
                        let pending = repository::pending_outbound_writes(
                            &pool,
                            CLOUD_TARGET,
                            MAX_ITEMS_PER_BATCH,
                        )
                        .await?
                        .writes;
                        if let Some(error) = cloud_error.as_deref() {
                            let mut sync_keys = Vec::with_capacity(pending.len());
                            for write in pending {
                                if let Some(meta) = repository::load_sync_item_meta_by_item_key(
                                    &pool,
                                    &write.item_key,
                                )
                                .await?
                                {
                                    sync_keys.push(meta.sync_key);
                                }
                            }
                            if !sync_keys.is_empty() {
                                self.delivery
                                    .failed(&pool, CLOUD_TARGET, &sync_keys, error)
                                    .await?;
                            }
                        }
                        self.set_channel_status(
                            SyncTarget::Cloud,
                            SyncChannelState::Error,
                            cloud_error.as_deref(),
                            false,
                        );
                    }
                }
                Ok(None) => self.set_channel_status(
                    SyncTarget::Cloud,
                    SyncChannelState::Disabled,
                    None,
                    false,
                ),
                Err(error) => {
                    cloud_error = Some(error.to_string());
                    self.set_channel_status(
                        SyncTarget::Cloud,
                        SyncChannelState::Error,
                        cloud_error.as_deref(),
                        false,
                    );
                }
            }
        }

        if lan_succeeded || cloud_succeeded {
            repository::mark_success(&pool).await?;
        }
        self.emit_updated();
        if requested_lan_outcome.is_some() {
            return Ok(requested_lan_outcome);
        }
        if settings.lan_enabled && cycle.target == SyncTarget::Lan && !lan_succeeded {
            bail!(
                "{}",
                lan_transfer_error
                    .or(lan_connection_error)
                    .unwrap_or_else(|| "当前没有可用的局域网设备".to_owned())
            );
        }
        if cycle.target == SyncTarget::Cloud && !cloud_succeeded && !cloud_superseded {
            bail!(
                "{}",
                cloud_error.unwrap_or_else(|| "云端同步未配置".to_owned())
            );
        }
        if cycle.target != SyncTarget::Lan
            && server_is_configured(&settings)
            && !cloud_succeeded
            && !cloud_superseded
        {
            bail!(
                "{}",
                cloud_error.unwrap_or_else(|| "云端同步失败".to_owned())
            );
        }
        if settings.lan_enabled && lan_attempted && lan_failed {
            if let Some(error) = lan_transfer_error.or(lan_connection_error) {
                bail!(error);
            }
        }
        if !lan_succeeded && !cloud_succeeded {
            if let Some(error) = cloud_error {
                bail!(error);
            }
        }
        Ok(None)
    }
}
