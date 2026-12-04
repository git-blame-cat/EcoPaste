use super::super::*;

impl SyncManager {
    pub(in crate::manager) async fn ensure_cloud_group(
        &self,
        connection: &Connection,
        group: &GroupSecrets,
    ) -> Result<bool> {
        if self.cloud_group_is_ready(connection, &group.group_id) {
            return Ok(false);
        }
        let _guard = self.runtime_state.cloud_session_lock.lock().await;
        if self.cloud_group_is_ready(connection, &group.group_id) {
            return Ok(false);
        }

        let language = self.host.current_language();
        let metadata_response = call_cloud(connection, Request::CloudHealth, language).await?;
        let protocol_version = match metadata_response {
            Response::CloudHealth {
                protocol_version,
                server_version,
                ..
            } => {
                log::info!(
                    "cloud Hub metadata received: protocolVersion={protocol_version} serverVersion={server_version}"
                );
                self.update_cloud_server_version(Some(server_version));
                protocol_version
            }
            Response::Error { message, .. } => bail!(message),
            _ => bail!("云端返回了无效的协议响应"),
        };
        if protocol_version != PROTOCOL_VERSION {
            bail!(
                "同步协议版本不一致：客户端 {PROTOCOL_VERSION}，服务端 {protocol_version}，请同时升级客户端和 Hub"
            );
        }
        match call_cloud(
            connection,
            Request::CreateGroup {
                group_id: group.group_id.clone(),
                access_token: group.access_token_bytes()?,
            },
            language,
        )
        .await?
        {
            Response::GroupCreated => {}
            Response::Error { message, .. } => bail!(message),
            _ => bail!("云端返回了无效的建组响应"),
        }
        *self
            .runtime_state
            .cloud_session
            .write()
            .expect("cloud session state poisoned") = Some(CloudSessionState {
            connection_id: connection.stable_id(),
            group_id: group.group_id.clone(),
        });
        self.runtime_state.source_asset_wake.notify_one();
        Ok(true)
    }

    pub(in crate::manager) fn cloud_group_is_ready(
        &self,
        connection: &Connection,
        group_id: &str,
    ) -> bool {
        self.runtime_state
            .cloud_session
            .read()
            .expect("cloud session state poisoned")
            .as_ref()
            .is_some_and(|session| {
                session.connection_id == connection.stable_id() && session.group_id == group_id
            })
    }

    /// Exchanges removal tombstones with one LAN peer before its normal item batch.
    pub(in crate::manager) async fn sync_lan_removed_devices(
        &self,
        connection: &Connection,
        pool: &SqlitePool,
        group: &GroupSecrets,
        own_device_id: &str,
        own_endpoint_id: &str,
    ) -> Result<()> {
        let local = repository::removed_devices(pool).await?;
        let response = call_lan(
            connection,
            Request::SyncRemovedDevices {
                group_id: group.group_id.clone(),
                access_token: group.access_token_bytes()?,
                devices: local,
            },
        )
        .await?;
        let Response::RemovedDevices { devices } = response else {
            if let Response::Error { message, .. } = response {
                bail!(message);
            }
            bail!("局域网设备返回了无效的成员状态响应");
        };
        self.apply_removed_devices(pool, devices, own_device_id, own_endpoint_id)
            .await
    }

    /// Publishes an approved membership change through the current combined cloud request.
    pub(in crate::manager) async fn publish_cloud_membership(
        &self,
        connection: &Connection,
        pool: &SqlitePool,
        group: &GroupSecrets,
        device: &DeviceAnnouncement,
    ) -> Result<()> {
        let window = repository::cloud_window_cursor(pool).await?;
        let response = call_cloud(
            connection,
            Request::CloudSyncItems {
                group_id: group.group_id.clone(),
                access_token: group.access_token_bytes()?,
                device: self.cloud_device_announcement_for(device),
                after_seq: window.synced_seq,
                before_seq: None,
                items: Vec::new(),
                removed_devices: repository::removed_devices(pool).await?,
                limit: 1,
            },
            self.host.current_language(),
        )
        .await?;
        let Response::CloudSynced {
            removed_devices, ..
        } = response
        else {
            if let Response::Error { message, .. } = response {
                bail!(message);
            }
            bail!("云端返回了无效的成员状态响应");
        };
        self.apply_removed_devices(
            pool,
            removed_devices,
            &device.device_id,
            &device.endpoint_id,
        )
        .await
    }

    pub(in crate::manager) async fn apply_removed_devices(
        &self,
        pool: &SqlitePool,
        devices: Vec<RemovedDevice>,
        own_device_id: &str,
        own_endpoint_id: &str,
    ) -> Result<()> {
        let changed = repository::merge_removed_devices(pool, &devices).await?;
        let removed_self = repository::removed_devices(pool)
            .await?
            .iter()
            .any(|device| {
                device.is_removed()
                    && (device.device_id == own_device_id || device.endpoint_id == own_endpoint_id)
            });
        if changed {
            self.runtime_state.bump_removed_devices_epoch();
            self.emit_updated();
        }
        if removed_self {
            self.leave_after_removal(pool).await?;
            bail!("本设备已被移出同步空间");
        }
        Ok(())
    }

    /// Clears only synchronization state when another group member removes this device.
    pub(in crate::manager) async fn leave_after_removal(&self, pool: &SqlitePool) -> Result<()> {
        let _enqueue_guard = self.delivery.lock_enqueue().await;
        self.identity.set_group(None)?;
        repository::clear_group_state(pool).await?;
        self.delivery.clear_all_transfers();
        self.runtime_state.clear_group_caches();
        self.pending_observations
            .lock()
            .expect("pending clipboard observations poisoned")
            .clear();
        self.host
            .update_settings_and_emit(serde_json::json!({ "sync": { "enabled": false } }))?;
        self.wake();
        self.emit_updated();
        Ok(())
    }
}
