use super::super::*;
use super::retry_delay;

/// Publishes and downloads optional source icons without delaying clipboard synchronization.
pub(in crate::manager) async fn source_asset_worker(manager: Arc<SyncManager>) {
    let mut upload_failure_count = 0_usize;
    let mut icon_cooldowns: HashMap<String, (usize, Instant)> = HashMap::new();
    let mut had_cloud_connection = false;
    let mut next_retry_at: Option<Instant> = None;
    loop {
        if let Some(deadline) = next_retry_at {
            tokio::select! {
                _ = manager.runtime_state.source_asset_wake.notified() => {},
                _ = tokio::time::sleep_until(deadline.into()) => {},
            }
        } else {
            manager.runtime_state.source_asset_wake.notified().await;
        }
        manager.wait_while_storage_suspended().await;
        let _staging_guard = manager.sync_activity_guard().await;
        if manager.is_storage_suspended() {
            continue;
        }
        let settings = manager.host.sync_settings();
        let Some(group) = manager.identity.snapshot().group else {
            upload_failure_count = 0;
            icon_cooldowns.clear();
            had_cloud_connection = false;
            next_retry_at = None;
            continue;
        };
        if !settings.enabled {
            upload_failure_count = 0;
            icon_cooldowns.clear();
            had_cloud_connection = false;
            next_retry_at = None;
            continue;
        }

        let (connection, _cloud_data_activity) = match manager.cached_active_cloud_data_connection()
        {
            Some((conn, guard)) => (Some(conn), Some(guard)),
            None => (manager.cached_cloud_connection(), None),
        };
        let has_cloud_connection = connection.is_some();
        if has_cloud_connection && !had_cloud_connection {
            icon_cooldowns.clear();
        }
        had_cloud_connection = has_cloud_connection;

        let mut soonest_retry: Option<Instant> = None;
        if settings.cloud_enabled {
            let publish_started_at = Instant::now();
            match manager
                .publish_pending_source_icons(connection.as_ref(), &group)
                .await
            {
                Ok(0) => upload_failure_count = 0,
                Ok(uploaded_count) => {
                    upload_failure_count = 0;
                    log::info!(
                        "queued source app icon publish completed: icons={uploaded_count} totalMs={}",
                        publish_started_at.elapsed().as_millis()
                    );
                    if uploaded_count == usize::from(MAX_SOURCE_ICON_UPLOADS_PER_BATCH) {
                        manager.runtime_state.source_asset_wake.notify_one();
                    }
                }
                Err(error) => {
                    upload_failure_count = upload_failure_count.saturating_add(1);
                    let delay = retry_delay(upload_failure_count);
                    soonest_retry = Some(Instant::now() + delay);
                    log::warn!(
                        "publish queued source app icons failed: attempt={} retryInSecs={} error={error}",
                        upload_failure_count,
                        delay.as_secs()
                    );
                }
            }
        } else {
            upload_failure_count = 0;
        }

        let started_at = Instant::now();
        match manager
            .refresh_source_app_assets(connection.as_ref(), &group, &mut icon_cooldowns)
            .await
        {
            Ok(outcome) => {
                if outcome.resolved > 0 {
                    log::info!(
                        "source app asset refresh completed: resolved={} unresolved={} cloudConnection={} totalMs={}",
                        outcome.resolved,
                        outcome.unresolved,
                        has_cloud_connection,
                        started_at.elapsed().as_millis()
                    );
                }
                if let Some(icon_retry) = outcome.next_retry_at {
                    soonest_retry =
                        Some(soonest_retry.map_or(icon_retry, |cur| cur.min(icon_retry)));
                }
            }
            Err(error) => {
                let fallback = Instant::now() + retry_delay(1);
                soonest_retry = Some(soonest_retry.map_or(fallback, |cur| cur.min(fallback)));
                log::warn!("refresh source app icons failed: {error}");
            }
        }
        next_retry_at = soonest_retry;
    }
}

/// Data-plane attachment worker with fixed per-direction `1+1` roles:
/// - `realtime_only = false` (`General`): processes realtime items first, then at most one
///   historical backfill item at a time in its direction.
/// - `realtime_only = true` (`VipRealtime`): processes only freshly copied / manually shared
///   items, sleeping with zero polling whenever no realtime attachment is queued.
pub(in crate::manager) async fn attachment_worker(
    manager: Arc<SyncManager>,
    realtime_only: bool,
    sending: bool,
) {
    let lane = usize::from(realtime_only) * 2 + usize::from(sending);
    let mut failure_count = 0_u32;
    loop {
        manager.runtime_state.attachment_wakes[lane]
            .notified()
            .await;
        loop {
            manager.wait_while_storage_suspended().await;
            let storage_epoch = manager.storage_epoch();
            let settings = manager.host.sync_settings();
            let Some(group) = manager.identity.snapshot().group else {
                failure_count = 0;
                break;
            };
            if !settings.enabled {
                failure_count = 0;
                break;
            }
            let pool = {
                let _guard = manager.sync_activity_guard().await;
                if manager.is_storage_suspended() || manager.storage_epoch() != storage_epoch {
                    break;
                }
                manager.pool().await
            };

            let mut handled_item = false;
            let mut had_error = false;
            if sending {
                // LAN attachments are receiver-pulled via `GetBlob`; only Cloud needs sender uploads.
                if settings.cloud_enabled
                    && server_is_configured(&settings)
                    && manager.cached_cloud_connection().is_some()
                {
                    let _guard = manager.sync_activity_guard().await;
                    match manager
                        .upload_one_cloud_blob_item(&settings, &pool, &group, realtime_only)
                        .await
                    {
                        Ok(handled) => handled_item |= handled,
                        Err(error) => {
                            log::warn!("cloud attachment upload deferred: {error:#}");
                            had_error = true;
                        }
                    }
                }
            } else {
                // Pull one highest-priority inbound blob item from LAN peers first, then Cloud.
                if settings.lan_enabled {
                    let lan_peers = manager
                        .runtime_state
                        .lan_connections
                        .read()
                        .expect("LAN connections poisoned")
                        .iter()
                        .filter(|(_, conn)| conn.close_reason().is_none())
                        .map(|(id, conn)| (id.clone(), conn.clone()))
                        .collect::<Vec<_>>();
                    for (peer_id, control_conn) in lan_peers {
                        let data_conn = manager
                            .lan_data_connection_or_fallback(&settings, &peer_id, &control_conn)
                            .await;
                        let target = SyncConnectionTarget::peer(peer_id);
                        let _guard = manager.sync_activity_guard().await;
                        match manager
                            .pull_one_remote_blob_item(
                                Some(&data_conn),
                                &pool,
                                &group,
                                &settings,
                                &target,
                                realtime_only,
                            )
                            .await
                        {
                            Ok(true) => {
                                handled_item = true;
                                break;
                            }
                            Ok(false) => {}
                            Err(error) => {
                                log::warn!("LAN attachment download deferred: {error:#}");
                                had_error = true;
                            }
                        }
                    }
                }
                if !handled_item
                    && settings.cloud_enabled
                    && server_is_configured(&settings)
                    && manager.cached_cloud_connection().is_some()
                {
                    let _guard = manager.sync_activity_guard().await;
                    match manager
                        .pull_one_remote_blob_item(
                            None,
                            &pool,
                            &group,
                            &settings,
                            &SyncConnectionTarget::Cloud,
                            realtime_only,
                        )
                        .await
                    {
                        Ok(handled) => handled_item |= handled,
                        Err(error) => {
                            log::warn!("cloud attachment download deferred: {error:#}");
                            had_error = true;
                        }
                    }
                }
            }

            if handled_item {
                failure_count = 0;
                continue;
            }
            if had_error {
                failure_count = failure_count.saturating_add(1);
                let delay = retry_delay(usize::try_from(failure_count).unwrap_or(1).min(4));
                tokio::select! {
                    _ = manager.runtime_state.attachment_wakes[lane].notified() => {
                        failure_count = 0;
                    }
                    _ = tokio::time::sleep(delay) => {}
                }
                continue;
            }
            failure_count = 0;
            break;
        }
    }
}
