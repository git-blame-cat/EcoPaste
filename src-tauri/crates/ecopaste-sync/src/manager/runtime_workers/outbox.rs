use super::super::*;

const BACKFILL_READY_ITEMS_WATERMARK: i64 = 64;
const BACKFILL_READY_BLOBS_WATERMARK: i64 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::manager) enum LocalOutboxWorkerMode {
    InlineAndImages,
    BackfillFiles,
    RealtimeFiles,
}

impl LocalOutboxWorkerMode {
    fn wake_index(self) -> usize {
        match self {
            Self::InlineAndImages => 0,
            Self::BackfillFiles => 1,
            Self::RealtimeFiles => 2,
        }
    }
}

pub(in crate::manager) async fn local_outbox_worker(
    manager: Arc<SyncManager>,
    mode: LocalOutboxWorkerMode,
) {
    let wake_index = mode.wake_index();
    let files = mode != LocalOutboxWorkerMode::InlineAndImages;
    loop {
        manager.runtime_state.local_outbox_wake[wake_index]
            .notified()
            .await;
        loop {
            manager.wait_while_storage_suspended().await;
            let target = if files {
                let lan = manager
                    .runtime_state
                    .lan_connections
                    .read()
                    .expect("LAN connections poisoned")
                    .iter()
                    .find(|(_, connection)| connection.close_reason().is_none())
                    .map(|_| PreparationTarget {
                        route: crate::progress::TransferRoute::Lan,
                    });
                lan.or_else(|| {
                    manager
                        .cached_cloud_connection()
                        .map(|_| PreparationTarget {
                            route: crate::progress::TransferRoute::Cloud,
                        })
                })
            } else {
                None
            };
            if files && target.is_none() {
                break;
            }
            let activity = manager.sync_activity_guard().await;
            if mode == LocalOutboxWorkerMode::InlineAndImages {
                let prepared = async {
                    let mut realtime_count = manager.materialize_dirty_states(None).await?;
                    let text_run = manager
                        .materialize_content_lane(
                            db::sync_items::OutboxContentLane::Text,
                            db::sync_items::OutboxContentScope::RealtimeOnly,
                            16,
                            None,
                            None,
                        )
                        .await?;
                    realtime_count += text_run.processed;
                    text_run.staging.retain_for_delivery();
                    let image_run = manager
                        .materialize_content_lane(
                            db::sync_items::OutboxContentLane::Image,
                            db::sync_items::OutboxContentScope::RealtimeOnly,
                            2,
                            None,
                            None,
                        )
                        .await?;
                    realtime_count += image_run.processed;
                    image_run.staging.retain_for_delivery();
                    if realtime_count > 0 {
                        return Ok::<usize, anyhow::Error>(realtime_count);
                    }
                    if manager.is_storage_suspended() {
                        return Ok(0);
                    }
                    let settings = manager.host.sync_settings();
                    if !settings.enabled || manager.identity.snapshot().group.is_none() {
                        return Ok(0);
                    }
                    let pool = manager.pool().await;
                    if db::sync_items::has_pending_realtime_outbox(&pool, settings.sync_sensitive)
                        .await?
                    {
                        return Ok(0);
                    }
                    let cloud_enabled = settings.cloud_enabled && server_is_configured(&settings);
                    let online_peers = if settings.lan_enabled {
                        manager.runtime_state.online_lan_peer_ids()
                    } else {
                        Vec::new()
                    };
                    let (unpushed_items, pending_blobs) = repository::count_ready_backfill_backlog(
                        &pool,
                        cloud_enabled,
                        &online_peers,
                    )
                    .await?;
                    let mut backfill_count = 0_usize;
                    if unpushed_items < BACKFILL_READY_ITEMS_WATERMARK {
                        let text_run = manager
                            .materialize_content_lane(
                                db::sync_items::OutboxContentLane::Text,
                                db::sync_items::OutboxContentScope::BackfillOnly,
                                16,
                                None,
                                None,
                            )
                            .await?;
                        backfill_count += text_run.processed;
                        text_run.staging.retain_for_delivery();
                    }
                    if unpushed_items < BACKFILL_READY_ITEMS_WATERMARK
                        && pending_blobs < BACKFILL_READY_BLOBS_WATERMARK
                    {
                        let image_run = manager
                            .materialize_content_lane(
                                db::sync_items::OutboxContentLane::Image,
                                db::sync_items::OutboxContentScope::BackfillOnly,
                                2,
                                None,
                                None,
                            )
                            .await?;
                        backfill_count += image_run.processed;
                        image_run.staging.retain_for_delivery();
                    }
                    Ok::<usize, anyhow::Error>(backfill_count)
                }
                .await;
                drop(activity);
                match prepared {
                    Ok(processed) if processed > 0 => continue,
                    Ok(_) => break,
                    Err(error) => {
                        log::warn!("materialize local sync outbox failed: {error:#}");
                        tokio::select! {
                            _ = manager.runtime_state.local_outbox_wake[wake_index].notified() => {}
                            _ = tokio::time::sleep(Duration::from_secs(2)) => {}
                        }
                    }
                }
                continue;
            }
            let file_scope = if mode == LocalOutboxWorkerMode::RealtimeFiles {
                db::sync_items::OutboxContentScope::RealtimeOnly
            } else {
                db::sync_items::OutboxContentScope::BackfillOnly
            };
            if mode == LocalOutboxWorkerMode::BackfillFiles {
                let settings = manager.host.sync_settings();
                let cloud_enabled = settings.cloud_enabled && server_is_configured(&settings);
                let pool = manager.pool().await;
                if db::sync_items::has_pending_realtime_outbox(&pool, settings.sync_sensitive)
                    .await
                    .unwrap_or(false)
                {
                    drop(activity);
                    break;
                }
                let online_peers = if settings.lan_enabled {
                    manager.runtime_state.online_lan_peer_ids()
                } else {
                    Vec::new()
                };
                match repository::count_ready_backfill_backlog(&pool, cloud_enabled, &online_peers)
                    .await
                {
                    Ok((unpushed_items, pending_blobs))
                        if unpushed_items >= BACKFILL_READY_ITEMS_WATERMARK
                            || pending_blobs >= BACKFILL_READY_BLOBS_WATERMARK =>
                    {
                        drop(activity);
                        break;
                    }
                    Ok(_) => {}
                    Err(error) => {
                        log::warn!("read local backfill backlog count failed: {error:#}");
                        drop(activity);
                        break;
                    }
                }
            }
            let prepared = manager
                .materialize_content_lane(
                    db::sync_items::OutboxContentLane::Files,
                    file_scope,
                    1,
                    target.as_ref(),
                    None,
                )
                .await;
            drop(activity);
            match prepared {
                Ok(result) if result.processed == 0 => {
                    let retry_at = {
                        let _activity = manager.sync_activity_guard().await;
                        if manager.is_storage_suspended() {
                            break;
                        }
                        let settings = manager.host.sync_settings();
                        if !settings.enabled || manager.identity.snapshot().group.is_none() {
                            break;
                        }
                        let pool = manager.pool().await;
                        match db::sync_items::next_content_retry_at(
                            &pool,
                            settings.sync_sensitive,
                            db::sync_items::OutboxContentLane::Files,
                            file_scope,
                        )
                        .await
                        {
                            Ok(retry_at) => retry_at,
                            Err(error) => {
                                log::warn!("read local sync outbox retry failed: {error:#}");
                                None
                            }
                        }
                    };
                    let Some(retry_at) = retry_at else {
                        break;
                    };
                    let delay = (retry_at - Utc::now()).to_std().unwrap_or(Duration::ZERO);
                    tokio::select! {
                        _ = manager.runtime_state.local_outbox_wake[wake_index].notified() => {}
                        _ = tokio::time::sleep(delay) => {}
                    }
                }
                Ok(result) => {
                    result.staging.retain_for_delivery();
                    continue;
                }
                Err(error) => {
                    log::warn!("materialize local sync outbox failed: {error:#}");
                    tokio::select! {
                        _ = manager.runtime_state.local_outbox_wake[wake_index].notified() => {}
                        _ = tokio::time::sleep(Duration::from_secs(2)) => {}
                    }
                }
            }
        }
    }
}
