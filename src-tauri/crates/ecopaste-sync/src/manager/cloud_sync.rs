use super::*;

impl SyncManager {
    /// Bypasses cloud backoff and restarts both transfer and persistent watch workers.
    #[cfg(target_os = "android")]
    pub(super) fn notify_cloud_network_changed(&self) {
        self.runtime_state
            .cloud_force_reconnect
            .store(true, Ordering::Release);
        self.wake_cloud_transfer();
        self.runtime_state.watch_wake.notify_one();
    }

    /// Preserves the existing desktop connection unless Iroh has already marked it unavailable.
    #[cfg(not(target_os = "android"))]
    pub(super) fn notify_cloud_connectivity_changed(&self) {
        if let Some(data) = self
            .runtime_state
            .cloud_data_connection
            .write()
            .expect("cloud data connection cache poisoned")
            .take()
        {
            data.close(0_u32.into(), b"cloud network path changed");
        }
        self.runtime_state
            .cloud_force_reconnect
            .store(true, Ordering::Release);
        self.wake_cloud_transfer();
        let watch_online = self
            .runtime_state
            .cloud_watch_status
            .read()
            .expect("cloud watch status poisoned")
            .state
            == SyncChannelState::Online;
        if !watch_online || self.cached_cloud_connection().is_none() {
            self.runtime_state.watch_wake.notify_one();
        }
    }

    /// Migrates cloud synchronization immediately when Android changes its default network.
    #[cfg(target_os = "android")]
    pub fn notify_default_network_changed(self: &Arc<Self>) {
        self.handle_default_network_event("changed");
    }

    /// Stops reusing the old cloud path when Android loses its current default network.
    #[cfg(target_os = "android")]
    pub fn notify_default_network_lost(self: &Arc<Self>) {
        self.handle_default_network_event("lost");
    }

    #[cfg(target_os = "android")]
    fn handle_default_network_event(self: &Arc<Self>, event: &'static str) {
        let manager = Arc::clone(self);
        tokio::spawn(async move {
            let endpoint = manager
                .runtime_state
                .endpoint
                .lock()
                .await
                .as_ref()
                .map(|runtime| runtime.endpoint.clone());
            let endpoint_refreshed = endpoint.is_some();
            if let Some(endpoint) = endpoint {
                endpoint.network_change().await;
            }
            let invalidated_connection = manager.invalidate_current_cloud_connection();
            manager.notify_cloud_network_changed();
            log::info!(
                "Android default network {event}: endpointRefreshed={} invalidatedCloudConnection={}",
                endpoint_refreshed,
                invalidated_connection
                    .map(|connection_id| connection_id.to_string())
                    .unwrap_or_else(|| "none".to_owned()),
            );
        });
    }

    /// Bypasses cloud backoff and starts fresh transfer and watch attempts.
    pub fn reconnect_cloud(&self) -> Result<()> {
        let settings = self.host.sync_settings();
        if !settings.enabled
            || self.identity.snapshot().group.is_none()
            || !server_is_configured(&settings)
        {
            bail!("云端同步未配置");
        }

        if let Some(connection) = self.cached_cloud_connection() {
            self.invalidate_cloud_connection(connection.stable_id());
        }
        self.runtime_state
            .cloud_force_reconnect
            .store(true, Ordering::Release);
        self.set_channel_status(SyncTarget::Cloud, SyncChannelState::Connecting, None, false);
        self.set_cloud_watch_status(SyncChannelState::Connecting, None, false);
        self.emit_updated();
        self.wake_cloud_transfer();
        self.runtime_state.watch_wake.notify_one();
        Ok(())
    }

    pub async fn sync_item_now(
        self: &Arc<Self>,
        item: ClipboardItem,
        target: SyncTarget,
    ) -> Result<SyncItemStatus> {
        use ecopaste_core::i18n::commands::Key;

        let lang = self.host.current_language();
        if self.item_has_active_local_import(&item.id) {
            bail!(ecopaste_core::i18n::commands::label(
                lang,
                Key::FileImportInProgress
            ));
        }
        let settings = self.host.sync_settings();
        if !settings.enabled {
            bail!(ecopaste_core::i18n::commands::label(
                lang,
                Key::SyncDisabled
            ));
        }
        if self.identity.snapshot().group.is_none() {
            bail!(ecopaste_core::i18n::commands::label(
                lang,
                Key::SyncGroupRequired
            ));
        }
        if item.is_sensitive && !settings.sync_sensitive {
            bail!(ecopaste_core::i18n::commands::label(
                lang,
                Key::SyncSensitiveDisabled
            ));
        }
        if target == SyncTarget::Lan && !settings.lan_enabled {
            bail!(ecopaste_core::i18n::commands::label(
                lang,
                Key::SyncLanDisabled
            ));
        }
        if target == SyncTarget::Cloud && !server_is_configured(&settings) {
            bail!("云端同步未配置");
        }
        let pool = self.pool().await;
        if target == SyncTarget::Lan && !self.has_connected_lan_peer() {
            bail!(ecopaste_core::i18n::commands::label(
                lang,
                Key::SyncNoLanDevice
            ));
        }
        let online_peers = if target == SyncTarget::Lan {
            self.runtime_state.online_lan_peer_ids()
        } else {
            Vec::new()
        };
        let remote_content_state = if item.remote_file_state.is_some() {
            self.item_statuses(std::slice::from_ref(&item.id))
                .await?
                .into_iter()
                .next()
                .map(|status| status.local_state)
        } else {
            None
        };
        let remote_content_available = remote_content_state.is_some_and(|state| {
            matches!(
                state,
                SyncLocalContentState::Managed | SyncLocalContentState::External
            )
        });
        let has_pending_control = repository::has_pending_control_delivery(
            &pool,
            &item.sync_key,
            target == SyncTarget::Cloud,
            &online_peers,
        )
        .await?;
        let wants_blob_delivery = if item.remote_file_state.is_some() {
            target == SyncTarget::Cloud && remote_content_available
        } else {
            true
        };
        if item.remote_file_state.is_some() && !wants_blob_delivery && !has_pending_control {
            bail!(ecopaste_core::i18n::commands::label(
                lang,
                Key::RemoteFileNotDownloaded,
            ));
        }
        let lane = match item.kind {
            ClipboardKind::Text => ecopaste_core::db::sync_items::OutboxContentLane::Text,
            ClipboardKind::Image => ecopaste_core::db::sync_items::OutboxContentLane::Image,
            ClipboardKind::Files => ecopaste_core::db::sync_items::OutboxContentLane::Files,
        };
        let _enqueue_guard = self.delivery.lock_materialization(Some(lane), true).await;
        let meta = repository::load_sync_item_meta(&pool, &item.sync_key).await?;
        let content_pending = meta
            .as_ref()
            .is_some_and(|row| row.nonce.is_none() && row.is_present);
        let file_blobs_ready = if item.kind == ClipboardKind::Files && wants_blob_delivery {
            if meta.as_ref().is_some_and(|row| row.nonce.is_some()) {
                let blobs = repository::load_item_blobs(&pool, &item.sync_key).await?;
                let content_blobs = blobs
                    .iter()
                    .filter(|blob| !blob.optional)
                    .collect::<Vec<_>>();
                !content_blobs.is_empty()
                    && content_blobs.iter().all(|blob| {
                        blob.local_available
                            || (target == SyncTarget::Cloud && blob.cloud_available)
                    })
            } else {
                false
            }
        } else {
            true
        };
        let delivery_requested = if content_pending || !file_blobs_ready {
            false
        } else {
            repository::request_item_delivery(
                &pool,
                &item.id,
                target == SyncTarget::Cloud,
                wants_blob_delivery,
            )
            .await?
        };
        if delivery_requested {
            self.notify_local_outbox();
            if target == SyncTarget::Cloud {
                self.wake_cloud_transfer();
            } else {
                self.wake_lan_transfer();
            }
            self.emit_updated();
            return self
                .item_statuses(&[item.id])
                .await?
                .into_iter()
                .next()
                .context("同步状态不存在");
        }
        if item.remote_file_state.is_some()
            && remote_content_state != Some(SyncLocalContentState::External)
        {
            bail!(ecopaste_core::i18n::commands::label(
                lang,
                Key::RemoteFileNotDownloaded,
            ));
        }
        if item.kind == ClipboardKind::Files {
            self.ensure_file_upload_sources_available(&pool, &item, lang)
                .await?;
        }
        db::sync_items::stage_existing_content(
            &pool,
            &item,
            ecopaste_core::db::sync_items::ContentSyncOptions {
                force_files: target == SyncTarget::Cloud,
                manual_share: true,
                cloud_blob_policy: (target == SyncTarget::Cloud)
                    .then_some(ecopaste_core::db::sync_items::CloudBlobPolicy::Requested),
                ..Default::default()
            },
        )
        .await?;
        self.notify_local_outbox();
        if target == SyncTarget::Cloud {
            self.wake_cloud_transfer();
        } else {
            self.wake_lan_transfer();
        }
        self.emit_updated();
        self.item_statuses(&[item.id])
            .await?
            .into_iter()
            .next()
            .context("同步状态不存在")
    }

    pub async fn item_statuses(&self, item_ids: &[String]) -> Result<Vec<SyncItemStatus>> {
        let pool = self.pool().await;
        let settings = self.host.sync_settings();
        let paired = self.identity.snapshot().group.is_some();
        let lan_actionable = settings.enabled && paired && settings.lan_enabled;
        let cloud_actionable =
            settings.enabled && paired && settings.cloud_enabled && server_is_configured(&settings);
        let online_peers = if lan_actionable {
            self.runtime_state.online_lan_peer_ids()
        } else {
            Vec::new()
        };

        let sessions = repository::external_download_sessions(&pool, item_ids).await?;
        let mut external_states = HashMap::new();
        #[cfg(target_os = "android")]
        let mut uploadable_external_items = HashSet::new();
        for session in sessions {
            let mut valid = !session.targets.is_empty();
            for target in &session.targets {
                if !external_download_target_available(&self.host, target).await {
                    valid = false;
                    break;
                }
            }
            if valid {
                #[cfg(target_os = "android")]
                if session
                    .targets
                    .iter()
                    .all(|target| target.destination_kind == "uri" && !target.is_directory)
                {
                    uploadable_external_items.insert(session.item_id.clone());
                }
                external_states.insert(session.item_id, SyncLocalContentState::External);
            } else {
                external_states.insert(session.item_id, SyncLocalContentState::ExternalMissing);
            }
        }

        #[cfg_attr(not(target_os = "android"), allow(unused_mut))]
        let mut statuses = repository::item_statuses(
            &pool,
            item_ids,
            cloud_actionable,
            &online_peers,
            &external_states,
        )
        .await?;

        #[cfg(target_os = "android")]
        for status in &mut statuses {
            if status.local_state == SyncLocalContentState::External
                && !uploadable_external_items.contains(&status.item_id)
                && status.cloud.action == super::super::model::SyncItemAction::Upload
            {
                status.cloud.action = super::super::model::SyncItemAction::None;
            }
        }
        Ok(statuses)
    }

    /// Reads the Hub member directory without affecting synchronization cursors.
    pub async fn cloud_devices(self: &Arc<Self>) -> Result<CloudDeviceDirectory> {
        let settings = self.host.sync_settings();
        if !settings.enabled || !settings.cloud_enabled {
            bail!("请先启用多端同步和云端同步");
        }
        let identity = self.identity.snapshot();
        let group = identity
            .group
            .as_ref()
            .context("请先创建或加入同步设备组")?;
        let endpoint = self.ensure_endpoint(&settings).await?;
        let connection = self
            .request_cloud_connection(Duration::from_secs(8))
            .await?;
        let request = Request::ListDevices {
            group_id: group.group_id.clone(),
            access_token: group.access_token_bytes()?,
            device: self.cloud_device_announcement(&endpoint),
        };
        let (_, response) = self
            .request_cloud_query(connection, group, &request)
            .await?;
        let Response::Devices {
            devices,
            hub_status,
        } = response
        else {
            if let Response::Error { message, .. } = response {
                bail!(message);
            }
            bail!("云端返回了无效的设备响应");
        };
        let mut devices = devices
            .into_iter()
            .map(|device| {
                let last_seen_at = Utc
                    .timestamp_millis_opt(device.last_seen_ms)
                    .single()
                    .context("云端设备时间无效")?
                    .to_rfc3339();
                Ok(CloudDeviceStatus {
                    current: device.device_id == identity.device_id,
                    device_id: device.device_id,
                    device_name: device.device_name,
                    platform: device.platform,
                    app_version: device.app_version,
                    online: device.online,
                    last_seen_at,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        devices.sort_by(|left, right| {
            right
                .current
                .cmp(&left.current)
                .then_with(|| right.online.cmp(&left.online))
                .then_with(|| left.device_name.cmp(&right.device_name))
        });
        let hub_status = hub_status
            .map(|status| {
                let oldest_event_at = status
                    .oldest_event_received_at_ms
                    .map(|timestamp| {
                        Utc.timestamp_millis_opt(timestamp)
                            .single()
                            .context("云端保留时间无效")
                            .map(|value| value.to_rfc3339())
                    })
                    .transpose()?;
                Ok::<_, anyhow::Error>(CloudHubStatus {
                    used_bytes: status.used_bytes,
                    max_bytes: status.max_bytes,
                    event_count: status.event_count,
                    blob_count: status.blob_count,
                    oldest_event_at,
                    retention_days: status.retention_days,
                    max_events: status.max_events,
                })
            })
            .transpose()?;
        Ok(CloudDeviceDirectory {
            devices,
            hub_status,
        })
    }

    /// Reads encrypted Hub history without advancing the normal synchronization cursor.
    pub async fn cloud_records(
        self: &Arc<Self>,
        before_cursor: Option<u64>,
        limit: u16,
    ) -> Result<CloudRecordPage> {
        let settings = self.host.sync_settings();
        if !settings.enabled || !settings.cloud_enabled {
            bail!("请先启用多端同步和云端同步");
        }
        let group = self
            .identity
            .snapshot()
            .group
            .context("请先创建或加入同步设备组")?;
        let connection = self
            .request_cloud_connection(Duration::from_secs(8))
            .await?;
        let request = Request::ListItems {
            group_id: group.group_id.clone(),
            access_token: group.access_token_bytes()?,
            before_seq: before_cursor,
            limit: limit.clamp(1, MAX_ITEMS_PER_BATCH),
        };
        let (connection, response) = self
            .request_cloud_query(connection, &group, &request)
            .await?;
        let Response::ItemsPage {
            items,
            next_before_seq,
            total,
        } = response
        else {
            if let Response::Error { message, .. } = response {
                bail!(message);
            }
            bail!("云端返回了无效的记录响应");
        };

        let mut data_session = None;
        let identity = self.identity.snapshot();
        let mut device_names = repository::list_peer_statuses(&self.pool().await)
            .await?
            .into_iter()
            .map(|peer| (peer.device_id, peer.device_name))
            .collect::<HashMap<_, _>>();
        device_names.insert(identity.device_id, identity.device_name);
        let key = group.content_key_bytes()?;
        let mut records = Vec::new();
        for record in items {
            let snapshot = match crypto::decrypt_item_snapshot(
                &key,
                &record.item_key,
                record.deleted,
                record.protected,
                &record.nonce,
                &record.ciphertext,
            )
            .and_then(|snapshot| {
                validate_snapshot(&snapshot)?;
                Ok(snapshot)
            }) {
                Ok(snapshot) => snapshot,
                Err(error) => {
                    log::warn!("skip invalid cloud record {}: {error}", record.item_key);
                    continue;
                }
            };
            let display_device_id = if snapshot.content_version.device_id.is_empty() {
                &record.updated_by_device_id
            } else {
                &snapshot.content_version.device_id
            };
            let device_name = device_names
                .get(display_device_id)
                .cloned()
                .unwrap_or_else(|| short_device_id(display_device_id));
            let is_image = snapshot
                .item
                .as_ref()
                .is_some_and(|item| item.kind == "image");
            let image_path = if is_image {
                if data_session.is_none() {
                    data_session = Some(
                        match self.ensure_active_cloud_data_connection(&settings).await {
                            Ok((conn, guard)) => (conn, Some(guard)),
                            Err(_) => (connection.clone(), None),
                        },
                    );
                }
                let (data_connection, _) = data_session.as_ref().expect("data session initialized");
                match self
                    .cloud_record_image_path(data_connection, &group, &snapshot)
                    .await
                {
                    Ok(path) => path,
                    Err(error) => {
                        log::warn!(
                            "load cloud record image {} failed: {error}",
                            record.item_key
                        );
                        None
                    }
                }
            } else {
                None
            };
            if let Some(mapped) = cloud_record(&record, snapshot, device_name, image_path) {
                records.push(mapped);
            }
        }
        Ok(CloudRecordPage {
            records,
            next_before_cursor: next_before_seq,
            total,
        })
    }

    /// Retries one idempotent Hub query after evicting a stale shared cloud connection.
    async fn request_cloud_query(
        self: &Arc<Self>,
        mut connection: Connection,
        group: &GroupSecrets,
        request: &Request,
    ) -> Result<(Connection, Response)> {
        for attempt in 0..2 {
            let result: Result<Response> = async {
                self.ensure_cloud_group(&connection, group).await?;
                tokio::time::timeout(
                    CLOUD_RECORD_REQUEST_TIMEOUT,
                    call(&connection, request.clone()),
                )
                .await
                .context("读取云端数据超时")?
            }
            .await;
            match result {
                Ok(response) => return Ok((connection, response)),
                Err(error) if attempt == 0 => {
                    self.invalidate_cloud_connection(connection.stable_id());
                    log::debug!("retry cloud query on a fresh connection: {error}");
                    connection = self
                        .request_cloud_connection(Duration::from_secs(8))
                        .await?;
                }
                Err(error) => {
                    self.invalidate_cloud_connection(connection.stable_id());
                    self.runtime_state.watch_wake.notify_one();
                    return Err(error);
                }
            }
        }

        unreachable!("cloud query retry loop always returns")
    }

    /// Holds cleanup until recreation and the active transfer have both finished.
    pub(super) async fn lease_outgoing_staging(
        &self,
        group: &GroupSecrets,
        blob: &StoredBlob,
    ) -> Result<(StoredBlob, OutgoingStagingLease)> {
        let mut lease = self.delivery.acquire_staging(&blob.blob_id);
        let staged = self.ensure_outgoing_staging(group, blob).await?;
        if staged.source_path.is_some() && staged.stream_nonce.is_some() {
            lease.release_on_drop(PathBuf::from(&staged.encrypted_path));
        }
        Ok((staged, lease))
    }

    /// Recreates outgoing ciphertext only while an upload or LAN pull actually needs it.
    async fn ensure_outgoing_staging(
        &self,
        group: &GroupSecrets,
        blob: &StoredBlob,
    ) -> Result<StoredBlob> {
        let root = self
            .host
            .app_paths()?
            .resources_dir()?
            .join(SYNC_STAGING_DIR);
        let expected = if blob.encrypted_path.is_empty() || blob.encrypted_path == SYNC_STAGING_DIR
        {
            crypto::blob_path(&root, &blob.blob_id)?
        } else {
            PathBuf::from(&blob.encrypted_path)
        };
        let rebuild_lock = self.delivery.staging_rebuild_lock(&blob.blob_id);
        let mut original = blob.clone();
        original.encrypted_path = expected.to_string_lossy().into_owned();
        let source = blob.source_path.as_deref().map(PathBuf::from);
        let nonce = blob.stream_nonce.clone();
        let key = group.content_key_bytes()?;
        let source_is_directory = blob.source_is_directory;
        let rebuilt = tokio::task::spawn_blocking(move || -> Result<StoredBlob> {
            let _rebuild_guard = rebuild_lock
                .lock()
                .expect("outgoing staging rebuild lock poisoned");
            if expected.is_file() {
                if expected.metadata()?.len() == original.size {
                    return Ok(original);
                }
                fs::remove_file(&expected)?;
            }
            let source = source.ok_or(RemoteBlobUnavailable)?;
            let nonce = nonce.ok_or(RemoteBlobUnavailable)?;
            let rebuilt = if source_is_directory {
                let temporary = tempfile::tempdir()?;
                let archive = temporary.path().join("directory.zip");
                crypto::archive_directory(&source, &archive)?;
                crypto::encrypt_blob_with_stream_nonce(&archive, &root, &key, &nonce)
            } else {
                crypto::encrypt_blob_with_stream_nonce(&source, &root, &key, &nonce)
            }?;
            if rebuilt.blob_id != original.blob_id || rebuilt.size != original.size {
                if rebuilt.blob_id != original.blob_id {
                    let _ = fs::remove_file(&rebuilt.encrypted_path);
                }
                return Err(RemoteBlobUnavailable.into());
            }
            Ok(StoredBlob {
                source_path: original.source_path,
                source_is_directory: original.source_is_directory,
                stream_nonce: original.stream_nonce,
                ..rebuilt
            })
        })
        .await
        .context("sync staging recreation task failed")?
        .map_err(|error| {
            log::debug!("sync staging source is unavailable: {error:#}");
            anyhow::Error::new(RemoteBlobUnavailable)
        })?;
        Ok(rebuilt)
    }

    /// Announces cloud membership without exporting volatile LAN transport routes.
    pub(super) fn cloud_device_announcement(&self, endpoint: &Endpoint) -> DeviceAnnouncement {
        self.cloud_device_announcement_for(&self.device_announcement(endpoint))
    }

    pub(super) fn cloud_device_announcement_for(
        &self,
        announcement: &DeviceAnnouncement,
    ) -> DeviceAnnouncement {
        let mut device = announcement.clone();
        device.direct_addresses.clear();
        device.relay_urls.clear();
        device
    }
}
