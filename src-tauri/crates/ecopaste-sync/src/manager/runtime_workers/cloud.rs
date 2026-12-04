use super::super::*;
use super::{next_cloud_watch_failure_count, retry_schedule};

pub(in crate::manager) async fn cloud_transfer_worker(manager: Arc<SyncManager>) {
    let mut cloud_failure_count = 0_usize;
    let mut cloud_next_at: Option<Instant> = None;
    loop {
        if let Some(next_at) = cloud_next_at {
            loop {
                tokio::select! {
                    _ = manager.runtime_state.cloud_transfer_wake.notified() => {
                        if manager.runtime_state.cloud_force_reconnect.swap(false, Ordering::AcqRel) {
                            cloud_failure_count = 0;
                            break;
                        }
                    },
                    _ = tokio::time::sleep_until(next_at.into()) => break,
                }
            }
        } else {
            manager.runtime_state.cloud_transfer_wake.notified().await;
            manager
                .runtime_state
                .cloud_force_reconnect
                .store(false, Ordering::Release);
        }

        manager.wait_while_storage_suspended().await;
        let settings = manager.host.sync_settings();
        if !settings.enabled || !server_is_configured(&settings) {
            manager.set_channel_status(SyncTarget::Cloud, SyncChannelState::Disabled, None, false);
            cloud_failure_count = 0;
            cloud_next_at = None;
            continue;
        }
        if manager.cached_cloud_connection().is_none() {
            cloud_next_at = None;
            manager.set_channel_status(SyncTarget::Cloud, SyncChannelState::Idle, None, false);
            manager.emit_updated();
            continue;
        }
        match manager.run_cloud_cycle().await {
            Ok(()) => {
                cloud_failure_count = 0;
                cloud_next_at = None;
            }
            Err(error) => {
                cloud_failure_count = cloud_failure_count.saturating_add(1);
                let (delay, next_retry_at) = retry_schedule(cloud_failure_count);
                cloud_next_at = Some(Instant::now() + delay);
                manager.set_channel_retry_status(
                    SyncTarget::Cloud,
                    &error.to_string(),
                    &next_retry_at,
                );
                log::warn!(
                    "cloud clipboard sync cycle failed: attempt={} retryInSecs={} error={error:#}",
                    cloud_failure_count,
                    delay.as_secs(),
                );
                manager.emit_updated();
            }
        }
    }
}

pub(in crate::manager) async fn cloud_watch_worker(manager: Arc<SyncManager>) {
    let mut failure_count = 0_usize;
    loop {
        manager.wait_while_storage_suspended().await;
        let watch_epoch = manager.storage_epoch();
        let settings = manager.host.sync_settings();
        let Some(group) = manager.identity.snapshot().group else {
            failure_count = 0;
            manager.set_cloud_watch_status(SyncChannelState::Disabled, None, false);
            manager.runtime_state.watch_wake.notified().await;
            continue;
        };
        if !settings.enabled || !settings.cloud_enabled {
            failure_count = 0;
            manager.set_cloud_watch_status(SyncChannelState::Disabled, None, false);
            manager.runtime_state.watch_wake.notified().await;
            continue;
        }
        let server = match server_endpoint_addr(&settings).await {
            Ok(Some(server)) => server,
            Ok(None) => {
                failure_count = 0;
                manager.set_cloud_watch_status(SyncChannelState::Disabled, None, false);
                manager.runtime_state.watch_wake.notified().await;
                continue;
            }
            Err(error) => {
                failure_count = failure_count.saturating_add(1);
                let (delay, next_retry_at) = retry_schedule(failure_count);
                manager.set_cloud_watch_retry_status(&error.to_string(), &next_retry_at);
                log::warn!(
                    "resolve cloud Hub address for watch failed: attempt={} retryInSecs={} error={error:#}",
                    failure_count,
                    delay.as_secs(),
                );
                manager.emit_updated();
                tokio::select! {
                    _ = manager.runtime_state.watch_wake.notified() => failure_count = 0,
                    _ = tokio::time::sleep(delay) => {},
                }
                continue;
            }
        };
        let mut watch_ready = false;
        let result = async {
            let endpoint = manager.ensure_endpoint(&settings).await?;
            manager.set_cloud_watch_status(SyncChannelState::Connecting, None, false);
            manager.emit_updated();
            let connection = manager.connect_cloud(&endpoint, server).await?;
            let connection_result = async {
                manager.ensure_cloud_group(&connection, &group).await?;
                manager.set_cloud_path(&connection);
                manager.notify_cloud_connected();
                watch_cloud_group(&manager, &connection, &group, watch_epoch, &mut watch_ready)
                    .await
            }
            .await;
            if connection_result.is_err() {
                manager.invalidate_cloud_connection(connection.stable_id());
            }
            connection_result
        }
        .await;
        match result {
            Ok(()) => failure_count = 0,
            Err(_) if manager.is_storage_suspended() || manager.storage_epoch() != watch_epoch => {
                failure_count = 0;
                manager.wait_while_storage_suspended().await;
            }
            Err(error) => {
                failure_count = next_cloud_watch_failure_count(failure_count, watch_ready);
                let (delay, next_retry_at) = retry_schedule(failure_count);
                manager.set_cloud_watch_retry_status(&error.to_string(), &next_retry_at);
                log::warn!(
                    "cloud watch failed: attempt={} retryInSecs={} watchReady={} error={error:#}",
                    failure_count,
                    delay.as_secs(),
                    watch_ready,
                );
                manager.emit_updated();
                tokio::select! {
                    _ = manager.runtime_state.watch_wake.notified() => failure_count = 0,
                    _ = tokio::time::sleep(delay) => {},
                }
            }
        }
    }
}

/// Watches one cloud group through a persistent change stream.
pub(in crate::manager) async fn watch_cloud_group(
    manager: &SyncManager,
    connection: &Connection,
    group: &GroupSecrets,
    watch_epoch: u64,
    watch_ready: &mut bool,
) -> Result<()> {
    let (mut seq, mut removed_at_ms) = {
        let _lan_guard = manager.sync_activity_guard().await;
        if manager.is_storage_suspended() || manager.storage_epoch() != watch_epoch {
            return Ok(());
        }
        let pool = manager.pool().await;
        (
            repository::cloud_window_cursor(&pool).await?.synced_seq,
            repository::latest_removed_at_ms(&pool).await?,
        )
    };
    let request = Request::WatchCloud {
        group_id: group.group_id.clone(),
        access_token: group.access_token_bytes()?,
        after_seq: seq,
        after_removed_at_ms: removed_at_ms,
    };
    let (mut recv, initial_response) = tokio::select! {
        _ = manager.runtime_state.watch_wake.notified() => return Ok(()),
        result = tokio::time::timeout(FIRST_FRAME_TIMEOUT, async {
            let (mut send, mut recv) = connection.open_bi().await?;
            write_frame(&mut send, &request).await?;
            send.finish()?;
            let response = read_frame(&mut recv).await?;
            Ok::<_, anyhow::Error>((recv, response))
        }) => result.context("读取云端订阅首帧超时")??,
    };
    apply_cloud_watch_response(
        manager,
        group,
        initial_response,
        &mut seq,
        &mut removed_at_ms,
    )
    .await?;
    mark_cloud_watch_ready(manager, watch_ready);
    log::info!("cloud watch ready: connectionId={}", connection.stable_id());

    loop {
        let response = tokio::select! {
            _ = manager.runtime_state.watch_wake.notified() => return Ok(()),
            result = tokio::time::timeout(
                CLOUD_WATCH_RESPONSE_TIMEOUT,
                read_frame(&mut recv),
            ) => result.context("等待云端持续订阅心跳超时")??,
        };
        apply_cloud_watch_response(manager, group, response, &mut seq, &mut removed_at_ms).await?;
    }
}

/// Marks a watch healthy only after the Hub has returned a valid subscription frame.
pub(in crate::manager) fn mark_cloud_watch_ready(manager: &SyncManager, watch_ready: &mut bool) {
    if *watch_ready {
        return;
    }
    *watch_ready = true;
    manager.set_cloud_watch_status(SyncChannelState::Online, None, true);
    manager.emit_updated();
}

#[derive(Debug, Eq, PartialEq)]
pub(in crate::manager) struct CloudWatchChanges {
    pub(in crate::manager) items_changed: bool,
    pub(in crate::manager) removals_changed: bool,
}

/// Advances the local watch watermarks and reports work only when the Hub moved either one.
pub(in crate::manager) fn advance_cloud_watch_watermarks(
    latest_seq: u64,
    latest_removed_at_ms: i64,
    seq: &mut u64,
    removed_at_ms: &mut i64,
) -> Option<CloudWatchChanges> {
    let changes = CloudWatchChanges {
        items_changed: latest_seq > *seq,
        removals_changed: latest_removed_at_ms > *removed_at_ms,
    };
    *seq = (*seq).max(latest_seq);
    *removed_at_ms = (*removed_at_ms).max(latest_removed_at_ms);

    (changes.items_changed || changes.removals_changed).then_some(changes)
}

/// Wakes change-driven workers only for a real item or removal watermark advance.
pub(in crate::manager) fn apply_cloud_watch_watermarks(
    manager: &SyncManager,
    latest_seq: u64,
    latest_removed_at_ms: i64,
    seq: &mut u64,
    removed_at_ms: &mut i64,
) {
    manager
        .runtime_state
        .cloud_observed_latest_seq
        .fetch_max(latest_seq, Ordering::AcqRel);
    let Some(changes) =
        advance_cloud_watch_watermarks(latest_seq, latest_removed_at_ms, seq, removed_at_ms)
    else {
        return;
    };
    let received_at_ms = Utc::now().timestamp_millis();
    log::info!(
        "cloud watch change received: itemsChanged={} removalsChanged={} latestSeq={latest_seq} latestRemovedAtMs={latest_removed_at_ms} receivedAtMs={received_at_ms}",
        changes.items_changed,
        changes.removals_changed,
    );
    manager.runtime_state.source_asset_wake.notify_one();
    manager.wake_cloud_transfer();
}

pub(in crate::manager) async fn apply_cloud_watch_response(
    manager: &SyncManager,
    group: &GroupSecrets,
    response: Response,
    seq: &mut u64,
    removed_at_ms: &mut i64,
) -> Result<()> {
    match response {
        Response::CloudChanged {
            latest_seq,
            latest_removed_at_ms,
            server_version,
            cursor_from_seq,
            items,
        } => {
            manager.update_cloud_server_version(Some(server_version));
            if !items.is_empty()
                && latest_seq > *seq
                && latest_removed_at_ms <= *removed_at_ms
                && try_apply_cloud_watch_inline(
                    manager,
                    group,
                    cursor_from_seq,
                    latest_seq,
                    latest_removed_at_ms,
                    &items,
                    seq,
                    removed_at_ms,
                )
                .await?
            {
                return Ok(());
            }
            apply_cloud_watch_watermarks(
                manager,
                latest_seq,
                latest_removed_at_ms,
                seq,
                removed_at_ms,
            );
            Ok(())
        }
        Response::Error { message, .. } => bail!(message),
        _ => bail!("云端返回了无效的订阅响应"),
    }
}

/// Applies small incremental items pushed directly on `WatchCloud` when contiguous with the local
/// Cloud cursor, avoiding an extra `CloudSyncItems` round-trip. Falls back cleanly on any gap or
/// concurrent transfer lock contention.
#[allow(clippy::too_many_arguments)]
async fn try_apply_cloud_watch_inline(
    manager: &SyncManager,
    group: &GroupSecrets,
    cursor_from_seq: u64,
    latest_seq: u64,
    latest_removed_at_ms: i64,
    items: &[ecopaste_sync_protocol::SyncItemRecord],
    seq: &mut u64,
    removed_at_ms: &mut i64,
) -> Result<bool> {
    let _activity = manager.sync_activity_guard().await;
    if manager.is_storage_suspended() {
        return Ok(false);
    }
    let exchange_lock = manager
        .runtime_state
        .exchange_locks
        .lock()
        .await
        .entry(CLOUD_TARGET.to_owned())
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone();
    let Ok(exchange_guard) = exchange_lock.try_lock() else {
        return Ok(false);
    };

    let pool = manager.pool().await;
    let mut window = repository::cloud_window_cursor(&pool).await?;
    if !window.has_catchup_pending() && latest_seq <= window.synced_seq {
        manager
            .runtime_state
            .cloud_observed_latest_seq
            .fetch_max(window.synced_seq, Ordering::AcqRel);
        *seq = (*seq).max(window.synced_seq);
        *removed_at_ms = (*removed_at_ms).max(latest_removed_at_ms);
        return Ok(true);
    }
    if window.has_catchup_pending() || window.synced_seq != cursor_from_seq {
        return Ok(false);
    }

    let pull_summary = manager
        .ingest_remote_records(&pool, group, CLOUD_TARGET, items, true)
        .await?;
    window.synced_seq = latest_seq;
    window.window_high = window.window_high.max(latest_seq);
    repository::update_cloud_window_cursor(&pool, window).await?;
    drop(exchange_guard);

    manager
        .runtime_state
        .cloud_observed_latest_seq
        .fetch_max(latest_seq, Ordering::AcqRel);
    *seq = (*seq).max(latest_seq);
    *removed_at_ms = (*removed_at_ms).max(latest_removed_at_ms);

    let settings = manager.host.sync_settings();
    let _ = repository::mark_success(&pool).await;
    manager.set_channel_status(SyncTarget::Cloud, SyncChannelState::Online, None, true);
    manager.runtime_state.source_asset_wake.notify_one();
    manager
        .finish_cloud_inbound_batch(
            &pool,
            group,
            &settings,
            super::super::outbound_delivery::CloudInboundFinish {
                needs_blob_pull: pull_summary.needs_blob_pull,
                needs_repush: pull_summary.needs_repush,
                check_pending_uploads: false,
                wake_cloud_on_repush: true,
                emit_sync_updated: true,
            },
        )
        .await?;
    log::info!(
        "cloud watch inline applied: items={} fromSeq={cursor_from_seq} latestSeq={latest_seq}",
        items.len(),
    );
    Ok(true)
}
