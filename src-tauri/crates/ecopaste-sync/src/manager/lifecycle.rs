use super::*;

/** 启动不影响首屏命令的维护任务，再拉起长驻同步工作线程。 */
pub(super) async fn start_runtime(manager: Arc<SyncManager>) {
    clear_cloud_record_cache(manager.host.as_ref()).await;
    remove_legacy_sync_blob_directory(manager.host.as_ref()).await;
    let pool = manager.pool().await;
    if let Err(error) = repository::clear_stale_transfer_locks(&pool).await {
        log::warn!("clear stale sync transfer locks failed: {error:#}");
    }
    if let Err(error) = repository::reset_peer_connections_offline(&pool).await {
        log::warn!("reset stale sync peer connections offline failed: {error:#}");
    }
    tokio::spawn(lan_transfer_worker(manager.clone()));
    tokio::spawn(cloud_transfer_worker(manager.clone()));
    tokio::spawn(cloud_watch_worker(manager.clone()));
    tokio::spawn(source_asset_worker(manager.clone()));
    for mode in [
        LocalOutboxWorkerMode::InlineAndImages,
        LocalOutboxWorkerMode::BackfillFiles,
        LocalOutboxWorkerMode::RealtimeFiles,
    ] {
        tokio::spawn(local_outbox_worker(manager.clone(), mode));
    }
    for realtime_only in [false, true] {
        for sending in [false, true] {
            tokio::spawn(attachment_worker(manager.clone(), realtime_only, sending));
        }
    }
    manager.wake();
}

async fn clear_cloud_record_cache(host: &dyn SyncHost) {
    let cache = match host.app_paths().and_then(|paths| Ok(paths.cache_dir()?)) {
        Ok(cache) => cache.join(CLOUD_RECORD_CACHE_DIR),
        Err(error) => {
            log::warn!("resolve cloud record preview cache failed: {error}");
            return;
        }
    };
    if !cache.exists() {
        return;
    }

    let result = tokio::task::spawn_blocking(move || {
        fs::remove_dir_all(cache).context("clear cloud record preview cache")
    })
    .await;
    match result {
        Ok(Ok(())) => {}
        Ok(Err(error)) => log::warn!("clear cloud record preview cache failed: {error:#}"),
        Err(error) => log::warn!("cloud record cache cleanup task failed: {error}"),
    }
}

/// Deletes the retired durable ciphertext directory without delaying application startup.
async fn remove_legacy_sync_blob_directory(host: &dyn SyncHost) {
    let legacy = match host
        .app_paths()
        .and_then(|paths| Ok(paths.resources_dir()?))
    {
        Ok(resources) => resources.join(LEGACY_SYNC_BLOB_DIR),
        Err(error) => {
            log::warn!("resolve retired sync blob directory failed: {error:#}");
            return;
        }
    };
    let result = tokio::task::spawn_blocking(move || remove_legacy_sync_blob_path(&legacy)).await;
    match result {
        Ok(Ok(())) => {}
        Ok(Err(error)) => log::warn!("remove retired sync blob directory failed: {error:#}"),
        Err(error) => log::warn!("retired sync blob cleanup task failed: {error}"),
    }
}

/// Removes every form of the retired path, including a stale file or symbolic link.
fn remove_legacy_sync_blob_path(legacy: &Path) -> Result<()> {
    let metadata = match fs::symlink_metadata(legacy) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(error)
                .with_context(|| format!("inspect retired sync blob path {legacy:?}"));
        }
    };
    let result = if metadata.is_dir() {
        fs::remove_dir_all(legacy)
    } else {
        fs::remove_file(legacy)
    };
    result.with_context(|| format!("remove retired sync blob path {legacy:?}"))
}

fn remove_unreferenced_sync_staging(
    root: &Path,
    live_blob_ids: &HashSet<String>,
) -> Result<(u64, u64)> {
    if !root.exists() {
        return Ok((0, 0));
    }
    let mut removed_files = 0_u64;
    let mut removed_bytes = 0_u64;
    for entry in walkdir::WalkDir::new(root)
        .min_depth(2)
        .max_depth(2)
        .into_iter()
    {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                log::warn!("scan local sync blob for reclamation failed: {error}");
                continue;
            }
        };
        if !entry.file_type().is_file() {
            continue;
        }
        let Some(blob_id) = entry.file_name().to_str() else {
            continue;
        };
        if live_blob_ids.contains(blob_id)
            || crypto::blob_path(root, blob_id).ok().as_deref() != Some(entry.path())
        {
            continue;
        }
        let file_bytes = entry.metadata().map(|metadata| metadata.len()).unwrap_or(0);
        match fs::remove_file(entry.path()) {
            Ok(()) => {
                removed_files = removed_files.saturating_add(1);
                removed_bytes = removed_bytes.saturating_add(file_bytes);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => log::warn!(
                "remove unreferenced local sync blob {} failed: {error}",
                entry.path().display()
            ),
        }
    }
    Ok((removed_files, removed_bytes))
}

impl SyncManager {
    #[cfg(target_os = "android")]
    pub fn start_shared_file_import(
        &self,
        item_id: &str,
        total_bytes: u64,
        route: super::super::progress::TransferRoute,
    ) -> String {
        let task_id = blake3::hash(format!("android-share-import\0{item_id}").as_bytes())
            .to_hex()
            .to_string();
        self.delivery
            .start_local_import(super::super::progress::TransferTask {
                id: task_id.clone(),
                revision: 0,
                started_at_ms: chrono::Utc::now().timestamp_millis(),
                operation_id: format!("android-share:{item_id}"),
                item_id: item_id.to_owned(),
                direction: super::super::progress::TransferDirection::Upload,
                route,
                target: "import".to_owned(),
                file_name: None,
                phase: super::super::progress::TransferPhase::Preparing,
                transferred_bytes: 0,
                total_bytes,
                speed_bytes_per_second: 0,
                elapsed_ms: 0,
                eta_seconds: None,
                error: None,
                cancellable: true,
            });
        task_id
    }

    #[cfg(target_os = "android")]
    pub fn shared_file_import_canceled(&self, task_id: &str) -> bool {
        self.delivery.local_import_canceled(task_id)
    }

    #[cfg(target_os = "android")]
    pub fn update_shared_file_import(&self, task_id: &str, bytes: u64) {
        self.delivery.update_local_import(task_id, bytes);
    }

    #[cfg(target_os = "android")]
    pub fn finish_shared_file_import(&self, task_id: &str, total_bytes: u64) {
        self.delivery.finish_local_import(task_id, total_bytes);
    }

    #[cfg(target_os = "android")]
    pub fn fail_shared_file_import(&self, task_id: &str, bytes: u64, error: String) {
        self.delivery.fail_local_import(task_id, bytes, error);
    }

    pub fn transfer_tasks(&self) -> Vec<super::super::progress::TransferTask> {
        self.delivery.tasks()
    }

    pub fn clear_finished_transfers(&self) {
        self.delivery.clear_finished_transfers();
    }

    pub fn item_has_active_local_import(&self, item_id: &str) -> bool {
        self.delivery.item_has_active_local_import(item_id)
    }

    pub async fn cancel_transfer(&self, task_id: &str) -> Result<bool> {
        match self.delivery.cancel(&self.pool().await, task_id).await? {
            DeliveryCancel::NotFound => Ok(false),
            DeliveryCancel::Canceled => {
                self.emit_updated();
                Ok(true)
            }
            DeliveryCancel::Preparation {
                item_id,
                source_revision,
            } => {
                self.discard_pending_observation(&item_id, &source_revision);
                self.emit_updated();
                Ok(true)
            }
        }
    }

    pub fn cancel_transfers_for_item(&self, item_id: &str) {
        self.delivery.cancel_item_transfers(item_id);
    }

    pub fn cancel_all_transfers(&self) {
        self.delivery.clear_all_transfers();
    }

    pub fn wake(&self) {
        self.runtime_state
            .cloud_force_reconnect
            .store(true, Ordering::Release);
        self.wake_transfer();
        self.runtime_state.watch_wake.notify_one();
        self.runtime_state.source_asset_wake.notify_one();
        self.notify_local_outbox();
    }

    pub(super) fn is_storage_suspended(&self) -> bool {
        *self.runtime_state.storage_suspended.borrow()
    }

    pub(super) fn storage_epoch(&self) -> u64 {
        self.runtime_state.storage_epoch.load(Ordering::Acquire)
    }

    pub(super) async fn wait_while_storage_suspended(&self) {
        let mut rx = self.runtime_state.storage_suspended.subscribe();
        let _ = rx.wait_for(|suspended| !*suspended).await;
    }

    async fn acquire_quiescence(
        &self,
        stop_connections: bool,
    ) -> Result<SyncStorageSuspension<'_>> {
        let mut suspension = SyncStorageSuspension {
            manager: self,
            suspended_runtime: false,
            locks: None,
        };
        let cloud_guard = self.runtime_state.cloud_cycle_lock.lock().await;
        let lan_guard = self.runtime_state.lan_cycle_lock.write().await;
        if stop_connections {
            self.runtime_state.storage_suspended.send_replace(true);
            self.runtime_state
                .storage_epoch
                .fetch_add(1, Ordering::AcqRel);
            suspension.suspended_runtime = true;
            if self.pairing_sessions.load(Ordering::Acquire) > 0 {
                bail!("设备配对进行中，请先完成或取消配对后再继续");
            }
            self.runtime_state.watch_wake.notify_one();
            self.stop_runtime().await?;
        }
        let maintenance_guard = self.maintenance_lock.lock().await;
        let enqueue_guard = self.delivery.lock_enqueue().await;
        let apply_guard = self.apply_lock.lock().await;
        suspension.locks = Some(SyncQuiescenceLocks {
            _cloud_guard: cloud_guard,
            _lan_guard: lan_guard,
            _maintenance_guard: maintenance_guard,
            _enqueue_guard: enqueue_guard,
            _apply_guard: apply_guard,
        });
        Ok(suspension)
    }

    /// Pauses active transfers and local sync runtime while replacing database/storage roots.
    pub async fn suspend_for_storage_replacement(&self) -> Result<SyncStorageSuspension<'_>> {
        self.acquire_quiescence(true).await
    }

    /// Serializes active sync workers without closing QUIC sockets while pruning disk caches.
    pub async fn pause_for_resource_cleanup(&self) -> SyncStorageSuspension<'_> {
        self.acquire_quiescence(false)
            .await
            .expect("quiescence without runtime stop is infallible")
    }

    /// Reloads identity config from the current data directory and clears pending captures.
    pub fn reconcile_after_storage_replacement(&self) -> Result<()> {
        self.delivery.clear_all_transfers();
        self.runtime_state.clear_group_caches();
        self.pending_observations
            .lock()
            .expect("pending clipboard observations poisoned")
            .clear();
        let config_dir = self.host.app_paths()?.config_dir()?;
        let platform_identity = self.host.android_device_identity();
        self.identity.rebase(&config_dir, &platform_identity)?;
        Ok(())
    }

    pub(super) fn wake_transfer(&self) {
        self.wake_lan_transfer();
        self.runtime_state.cloud_transfer_wake.notify_one();
    }

    pub(super) fn schedule_transfer_wake(&self, delay: chrono::Duration) {
        let delay = delay.to_std().unwrap_or(Duration::ZERO);
        let weak = self.self_weak.clone();
        tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            if let Some(manager) = weak.upgrade() {
                manager.wake_transfer();
            }
        });
    }

    pub(super) async fn sync_activity_guard(&self) -> SyncReadGuard<'_> {
        SyncReadGuard {
            guard: Some(self.runtime_state.lan_cycle_lock.read().await),
            runtime: &self.runtime_state,
        }
    }

    pub(super) fn notify_local_outbox(&self) {
        for wake in &self.runtime_state.local_outbox_wake {
            wake.notify_one();
        }
    }

    /// Wakes background backfill preparation workers after transport drains ready backlog.
    pub(super) fn notify_local_outbox_backfill(&self) {
        self.runtime_state.local_outbox_wake[0].notify_one();
        self.runtime_state.local_outbox_wake[1].notify_one();
    }

    pub(super) fn wake_attachments(&self) {
        for wake in &self.runtime_state.attachment_wakes {
            wake.notify_one();
        }
    }

    pub(super) fn wake_lan_transfer(&self) {
        self.runtime_state.local_outbox_wake[1].notify_one();
        self.runtime_state.local_outbox_wake[2].notify_one();
        self.wake_attachments();
        let actors = self
            .runtime_state
            .lan_peer_actors
            .read()
            .expect("LAN peer actors poisoned")
            .values()
            .cloned()
            .collect::<Vec<_>>();
        for actor in actors {
            actor.queue_work();
        }
        self.runtime_state.lan_transfer_wake.notify_one();
    }

    /// Wakes file preparation and attachment workers whenever any Cloud or LAN route becomes ready.
    pub(super) fn on_route_connected(&self) {
        self.runtime_state.local_outbox_wake[1].notify_one();
        self.runtime_state.local_outbox_wake[2].notify_one();
        self.wake_attachments();
    }

    pub(super) fn wake_cloud_transfer(&self) {
        self.on_route_connected();
        self.runtime_state.cloud_transfer_wake.notify_one();
    }

    pub(super) fn notify_cloud_connected(&self) {
        self.runtime_state
            .cloud_force_reconnect
            .store(true, Ordering::Release);
        self.wake_cloud_transfer();
    }

    pub fn local_source_device(&self) -> (String, String) {
        let identity = self.identity.snapshot();
        (identity.device_id, identity.device_name)
    }

    /// Android 原生 Context 晚于 Rust setup 就绪，完成注入后刷新自动设备名。
    #[cfg(target_os = "android")]
    pub fn refresh_system_device_name(&self, name: String) -> Result<()> {
        let platform_identity = self.host.android_device_identity();
        if self
            .identity
            .refresh_system_device_name(name, &platform_identity)?
        {
            self.wake_transfer();
            self.emit_updated();
        }
        Ok(())
    }

    pub fn create_group(&self) -> Result<GroupSecrets> {
        let group = GroupSecrets::generate();
        self.identity.set_group(Some(group.clone()))?;
        self.wake();
        Ok(group)
    }

    pub fn pairing_preview(&self, code: &PairingCode) -> SyncPairingPreview {
        let same_group = self
            .identity
            .snapshot()
            .group
            .as_ref()
            .and_then(|group| discovery_space_id(group).ok())
            .is_some_and(|space_id| space_id == code.space_id);
        SyncPairingPreview {
            inviter_device_name: code.inviter_device_name().to_owned(),
            same_group,
        }
    }

    pub async fn run_now(self: &Arc<Self>) -> Result<()> {
        let settings = self.host.sync_settings();
        let cloud_enabled = server_is_configured(&settings);
        if !settings.lan_enabled && !cloud_enabled {
            return Ok(());
        }
        let pool = self.pool().await;
        if let Err(error) = db::sync_items::reset_prep_backoff(&pool).await {
            log::debug!("reset sync prep backoff failed: {error}");
        }
        if settings.lan_enabled {
            self.refresh_lan_routes().await;
        }
        if cloud_enabled {
            self.request_cloud_connection(Duration::from_secs(8))
                .await?;
        }
        match (cloud_enabled, settings.lan_enabled) {
            (true, true) => {
                let (cloud, lan) =
                    tokio::join!(self.run_cloud_cycle(), self.run_lan_peer_actors(None),);
                cloud.and(lan)
            }
            (true, false) => self.run_cloud_cycle().await,
            (false, true) => self.run_lan_peer_actors(None).await,
            (false, false) => Ok(()),
        }
    }

    /// Attaches ephemeral watcher context to an already durable content operation and wakes its
    /// materializer. Losing this context on process exit is safe because `sync_items` is persistent.
    pub fn notify_content_staged(
        &self,
        item: &ClipboardItem,
        observation: Option<SyncClipboardObservation>,
        ready: bool,
    ) {
        if !self.host.sync_settings().enabled {
            return;
        }
        if let Some(observation) = observation {
            self.pending_observations
                .lock()
                .expect("pending clipboard observations poisoned")
                .insert((item.id.clone(), item.source_revision.clone()), observation);
        }
        if ready {
            if item.kind == ClipboardKind::Files {
                self.wake_file_content_outbox();
            } else {
                self.wake_content_outbox();
            }
        }
    }

    /// Wakes the single local outbox producer for inline/image items; transport workers are woken
    /// immediately once materialization commits `ready`, avoiding 3-way `enqueue_lock` contention.
    pub fn wake_content_outbox(&self) {
        self.notify_local_outbox();
    }

    /// Wakes file preparation and transfer workers so idle LAN peer actors can establish an active
    /// route before `RealtimeFiles` materializes the file payload.
    pub fn wake_file_content_outbox(&self) {
        self.notify_local_outbox();
        self.wake_transfer();
    }

    /// Item-state mutations wake local snapshot re-encryption; transport workers wake on commit.
    pub fn wake_local_outbox(&self) {
        self.notify_local_outbox();
    }

    /// Runs local history retention + sync staging cleanup under quiescence locks.
    pub async fn run_local_retention_cleanup(self: &Arc<Self>, trigger: CleanupTrigger) -> bool {
        if self.is_storage_suspended() {
            return false;
        }
        let _suspension = self.pause_for_resource_cleanup().await;
        if self.is_storage_suspended() {
            return false;
        }
        let pool = self.pool().await;
        if let Err(error) = self.host.apply_retention(self, &pool, trigger).await {
            log::warn!("local retention cleanup failed: {error:#}");
            return false;
        }
        true
    }

    /// Prunes released `sync_items` rows and deletes unreferenced staging ciphertext files.
    pub async fn reclaim_released_sync_content(&self, pool: &SqlitePool) -> Result<()> {
        let _ = self.reclaim_released_sync_content_with_stats(pool).await?;
        Ok(())
    }

    pub async fn reclaim_released_sync_content_with_stats(
        &self,
        pool: &SqlitePool,
    ) -> Result<CleanupStats> {
        let settings = self.host.sync_settings();
        let paired = self.identity.snapshot().group.is_some();
        let cloud_active =
            settings.enabled && paired && settings.cloud_enabled && server_is_configured(&settings);
        loop {
            let pruned =
                repository::prune_released_items(pool, cloud_active, LOCAL_SYNC_GC_BATCH_SIZE)
                    .await?;
            if pruned < u64::from(LOCAL_SYNC_GC_BATCH_SIZE) {
                break;
            }
        }
        let live_blob_ids = repository::live_sync_blob_ids(pool).await?;
        let staging_root = self
            .host
            .app_paths()?
            .resources_dir()?
            .join(SYNC_STAGING_DIR);
        let (files, bytes) = tokio::task::spawn_blocking(move || {
            remove_unreferenced_sync_staging(&staging_root, &live_blob_ids)
        })
        .await
        .context("sync staging cleanup task failed")??;
        Ok(CleanupStats { files, bytes })
    }
}
