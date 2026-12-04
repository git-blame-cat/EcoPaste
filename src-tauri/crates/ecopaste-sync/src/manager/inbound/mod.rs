mod apply;
mod blob_pull;
mod cleanup;
mod materialize;
mod merge;

use super::*;

#[derive(Default)]
pub(super) struct IngestBatchSummary {
    pub(super) needs_apply: bool,
    pub(super) needs_blob_pull: bool,
    pub(super) needs_repush: bool,
}

/// Enforces cumulative receiver-side 70% historical attachment admission lazily per batch.
pub(super) struct AttachmentQuotaInspector {
    host: Arc<dyn SyncHost>,
    target_bytes: u64,
    latest_local_updated_at: Option<chrono::DateTime<Utc>>,
    measured_base_bytes: Option<u64>,
    reserved_bytes: u64,
}

impl AttachmentQuotaInspector {
    pub(super) async fn for_history(
        host: Arc<dyn SyncHost>,
        pool: &SqlitePool,
        history: &ecopaste_core::settings::History,
    ) -> Result<Self> {
        let target_bytes = history_target_bytes(history);
        let latest_local_updated_at = if target_bytes > 0 {
            sqlx::query_scalar::<_, Option<chrono::DateTime<Utc>>>(
                "SELECT MAX(updated_at) FROM clipboard_items",
            )
            .fetch_one(pool)
            .await
            .context("read latest local clipboard timestamp")?
        } else {
            None
        };
        Ok(Self {
            host,
            target_bytes,
            latest_local_updated_at,
            measured_base_bytes: None,
            reserved_bytes: 0,
        })
    }

    pub(super) fn is_historical(&self, item_updated_at: chrono::DateTime<Utc>) -> bool {
        self.latest_local_updated_at
            .is_some_and(|latest| item_updated_at < latest)
    }

    pub(super) async fn admit_or_reject_historical(
        &mut self,
        item_updated_at: chrono::DateTime<Utc>,
        attachment_bytes: u64,
    ) -> bool {
        if self.target_bytes == 0 || !self.is_historical(item_updated_at) {
            return true;
        }
        let base = match self.measured_base_bytes {
            Some(base) => base,
            None => {
                let measured = self.host.storage_bytes().await.unwrap_or(0);
                self.measured_base_bytes = Some(measured);
                measured
            }
        };
        if base
            .saturating_add(self.reserved_bytes)
            .saturating_add(attachment_bytes)
            > self.target_bytes
        {
            return false;
        }
        self.reserved_bytes = self.reserved_bytes.saturating_add(attachment_bytes);
        true
    }
}

struct RemotePayloadInput<'a> {
    item_key: &'a str,
    updated_by_device_id: &'a str,
    hub_rev: Option<u64>,
    remote_seq: u64,
    deleted: bool,
    protected: bool,
    nonce: &'a [u8],
    ciphertext: &'a [u8],
    available_blob_ids: &'a [String],
}

/// Post-apply side effects (OS clipboard writeback, icon fetch wake, status refresh) that can
/// safely run after a LAN `SyncItems` response frame has already been flushed on the wire.
pub(super) struct InlineApplyEffects {
    latest_clipboard_item: Option<(ClipboardItem, Option<Vec<SyncFileEntryFingerprint>>)>,
    clipboard_generation: u64,
    auto_write_clipboard: bool,
    source_assets_pending: bool,
    applied_any: bool,
}

impl InlineApplyEffects {
    pub(super) fn empty() -> Self {
        Self {
            latest_clipboard_item: None,
            clipboard_generation: 0,
            auto_write_clipboard: false,
            source_assets_pending: false,
            applied_any: false,
        }
    }

    pub(super) fn applied_any(&self) -> bool {
        self.applied_any
    }
}

impl SyncManager {
    pub(in crate::manager) fn emit_clipboard_item_updated(
        &self,
        item: &ClipboardItem,
        deduplicated: bool,
    ) {
        self.host.emit_clipboard_updated(serde_json::json!({
            "id": item.id,
            "kind": item.kind,
            "deduplicated": deduplicated,
            "reconciled": true,
        }));
    }
}
