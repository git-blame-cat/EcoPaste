mod blob_upload;
mod cloud;
mod lan;

use ecopaste_sync_protocol::LanItemAck;

use super::*;

pub(super) struct CloudInboundFinish {
    pub(super) needs_blob_pull: bool,
    pub(super) needs_repush: bool,
    pub(super) check_pending_uploads: bool,
    pub(super) wake_cloud_on_repush: bool,
    pub(super) emit_sync_updated: bool,
}

impl SyncManager {
    /// Applies queued inline items after ingesting a Cloud batch, wakes downstream attachment/LAN
    /// workers as needed, and emits `sync://updated` whenever local or remote sync state changed.
    pub(super) async fn finish_cloud_inbound_batch(
        &self,
        pool: &SqlitePool,
        group: &GroupSecrets,
        settings: &ecopaste_core::settings::SyncSettings,
        options: CloudInboundFinish,
    ) -> Result<()> {
        let pending_inbound_blobs = self
            .apply_pending_inline_items(pool, group, settings)
            .await?;
        let has_pending_uploads = options.check_pending_uploads
            && !repository::pending_cloud_blob_uploads(pool, false, 1)
                .await?
                .is_empty();
        if pending_inbound_blobs || options.needs_blob_pull || has_pending_uploads {
            self.wake_attachments();
        }
        if options.needs_repush {
            if options.wake_cloud_on_repush {
                self.wake_cloud_transfer();
            }
            if settings.lan_enabled {
                self.wake_lan_transfer();
            }
        }
        if options.emit_sync_updated {
            self.emit_updated();
        }
        Ok(())
    }

    pub(super) async fn start_preparation_transfer(
        &self,
        pool: &SqlitePool,
        operation: &db::sync_items::PendingContentPrep,
        operation_id: &str,
        item: &ClipboardItem,
        target: &PreparationTarget,
        auto_upload_max_mb: u32,
    ) -> Result<Option<crate::progress::TransferHandle>> {
        let resources = self.host.app_paths()?.resources_dir()?;
        let total_bytes = if item.remote_file_state.is_some() {
            repository::external_download_sessions(pool, std::slice::from_ref(&item.id))
                .await?
                .into_iter()
                .next()
                .context(ecopaste_core::i18n::commands::label(
                    self.host.current_language(),
                    ecopaste_core::i18n::commands::Key::RemoteFileNotDownloaded,
                ))?
                .targets
                .into_iter()
                .fold(0_u64, |total, target| {
                    total.saturating_add(target.expected_size)
                })
        } else {
            let Some(total_bytes) = self
                .host
                .calculate_current_file_item_size(pool, item, &resources)
                .await?
            else {
                return Ok(None);
            };
            u64::try_from(total_bytes).context("invalid clipboard file size")?
        };
        if target.route == crate::progress::TransferRoute::Cloud
            && crate::delivery_plan::resolve_cloud_blob_policy(
                true,
                total_bytes,
                auto_upload_max_mb,
                operation.cloud_blob_policy,
                operation.force_files,
            ) == db::sync_items::CloudBlobPolicy::Defer
        {
            return Ok(None);
        }
        if target.route == crate::progress::TransferRoute::Lan {
            return Ok(None);
        }
        let task_key = format!("{operation_id}\0prepare");
        let task_id = blake3::hash(task_key.as_bytes()).to_hex().to_string();
        Ok(Some(self.delivery.start_preparation(
            crate::progress::TransferTask {
                id: task_id,
                revision: 0,
                started_at_ms: chrono::Utc::now().timestamp_millis(),
                operation_id: operation_id.to_owned(),
                item_id: item.id.clone(),
                direction: crate::progress::TransferDirection::Upload,
                route: target.route,
                target: "preparation".to_owned(),
                file_name: None,
                phase: crate::progress::TransferPhase::Preparing,
                transferred_bytes: 0,
                total_bytes,
                speed_bytes_per_second: 0,
                elapsed_ms: 0,
                eta_seconds: None,
                error: None,
                cancellable: true,
            },
            operation.local_seq,
            item.source_revision.clone(),
        )))
    }

    /// Sends asynchronous LAN content completion acknowledgements over an active peer connection.
    pub(super) async fn send_lan_acks(
        &self,
        connection: &Connection,
        group: &GroupSecrets,
        acks: Vec<LanItemAck>,
    ) -> Result<()> {
        if acks.is_empty() {
            return Ok(());
        }
        let device = self.receipt_device_announcement()?;
        for chunk in acks.chunks(usize::from(MAX_ITEMS_PER_BATCH)) {
            let response = call_lan(
                connection,
                Request::AckLanItems {
                    group_id: group.group_id.clone(),
                    access_token: group.access_token_bytes()?,
                    device: device.clone(),
                    acks: chunk.to_vec(),
                },
            )
            .await?;
            match response {
                Response::LanAcknowledged => {}
                Response::Error { code, message } => {
                    return Err(RemoteSyncError { code, message }.into());
                }
                _ => bail!("局域网设备返回了无效的投递回执响应"),
            }
        }
        Ok(())
    }

    async fn prepare_realtime_outbound_lanes(
        &self,
        target: &PreparationTarget,
        cycle: &SyncCycleContext,
    ) -> Result<bool> {
        if !db::sync_items::has_pending_realtime_outbox(&cycle.pool, cycle.settings.sync_sensitive)
            .await?
        {
            return Ok(false);
        }
        let _ = self.materialize_dirty_states(Some(cycle)).await?;
        let text_run = self
            .materialize_content_lane(
                db::sync_items::OutboxContentLane::Text,
                db::sync_items::OutboxContentScope::RealtimeOnly,
                usize::from(MAX_ITEMS_PER_BATCH),
                Some(target),
                Some(cycle),
            )
            .await?;
        let mut local_has_more = text_run.hit_limit;
        text_run.staging.retain_for_delivery();

        let image_run = self
            .materialize_content_lane(
                db::sync_items::OutboxContentLane::Image,
                db::sync_items::OutboxContentScope::RealtimeOnly,
                4,
                Some(target),
                Some(cycle),
            )
            .await?;
        local_has_more |= image_run.hit_limit;
        image_run.staging.retain_for_delivery();
        Ok(local_has_more)
    }

    async fn fail_oversized_item_key(
        &self,
        pool: &SqlitePool,
        item_key: &str,
        expected_local_seq: i64,
        error: &str,
    ) -> Result<()> {
        if let Some(meta) = repository::load_sync_item_meta_by_item_key(pool, item_key).await? {
            repository::record_terminal_prep_error(
                pool,
                &meta.sync_key,
                Some(expected_local_seq),
                error,
                true,
            )
            .await?;
            self.emit_updated();
        }
        Ok(())
    }

    async fn mark_delivery_error_by_item_keys(
        &self,
        pool: &SqlitePool,
        target_id: &str,
        item_keys: &[String],
        error: &str,
    ) -> Result<()> {
        let mut sync_keys = Vec::with_capacity(item_keys.len());
        for item_key in item_keys {
            if let Some(meta) = repository::load_sync_item_meta_by_item_key(pool, item_key).await? {
                sync_keys.push(meta.sync_key);
            }
        }
        if !sync_keys.is_empty() {
            self.delivery
                .failed(pool, target_id, &sync_keys, error)
                .await?;
        }
        Ok(())
    }
}
