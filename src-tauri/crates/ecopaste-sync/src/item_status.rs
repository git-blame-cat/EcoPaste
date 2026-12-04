//! Pure projection from durable synchronization facts into the card status contract.

use ecopaste_core::db::sync_items::CloudBlobPolicy;

use super::{
    delivery_plan::{channel_action, ChannelActionContext},
    model::{
        SyncContentAvailability, SyncItemActivity, SyncItemChannelStatus, SyncItemOrigin,
        SyncItemStatus, SyncLocalContentState, SyncTarget,
    },
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum ContentLevel {
    None,
    Metadata,
    Complete,
}

impl ContentLevel {
    pub fn parse(value: &str) -> Self {
        match value {
            "complete" => Self::Complete,
            "metadata" => Self::Metadata,
            _ => Self::None,
        }
    }

    fn availability(self) -> SyncContentAvailability {
        match self {
            Self::None => SyncContentAvailability::None,
            Self::Metadata => SyncContentAvailability::MetadataOnly,
            Self::Complete => SyncContentAvailability::Complete,
        }
    }
}

/// Pure per-target confirmation and last-error facts from `sync_item_targets`.
#[derive(Debug, Clone)]
pub(super) struct TargetFact {
    pub target_id: String,
    pub confirmed: ContentLevel,
    pub pushed_local_seq: i64,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone)]
pub(super) struct ItemStatusFacts {
    pub item_id: String,
    pub origin: SyncItemOrigin,
    pub local_state: SyncLocalContentState,
    pub local_seq: i64,
    pub prep_pending: bool,
    pub prep_error: Option<String>,
    pub cloud_blob_policy: CloudBlobPolicy,
    pub has_pending_cloud_blobs: bool,
    pub cloud_enabled: bool,
    pub online_peer_ids: Vec<String>,
    pub remote_file_available: bool,
    pub deliveries: Vec<TargetFact>,
}

/// Produces the only card-level interpretation of persisted synchronization state.
pub(super) fn derive_item_status(facts: ItemStatusFacts) -> SyncItemStatus {
    let lan = derive_lan_channel(&facts);
    let cloud = derive_cloud_channel(&facts);
    let mut status = SyncItemStatus::idle(facts.item_id);
    status.origin = facts.origin;
    status.local_state = facts.local_state;
    status.lan = lan;
    status.cloud = cloud;
    status
}

fn derive_cloud_channel(facts: &ItemStatusFacts) -> SyncItemChannelStatus {
    let mut channel = SyncItemChannelStatus::idle();
    let cloud_fact = facts
        .deliveries
        .iter()
        .find(|delivery| delivery.target_id == "cloud");
    let confirmed = cloud_fact
        .map(|delivery| delivery.confirmed)
        .unwrap_or(ContentLevel::None);
    let pushed_local_seq = cloud_fact
        .map(|delivery| delivery.pushed_local_seq)
        .unwrap_or(0);
    let target_error = cloud_fact.and_then(|delivery| delivery.last_error.clone());

    if cloud_fact.is_some() {
        channel.total_targets = 1;
        if confirmed != ContentLevel::None {
            channel.delivered_targets = 1;
        }
        if confirmed == ContentLevel::Complete {
            channel.content_targets = 1;
        }
    }

    let source_availability = confirmed.availability();
    channel.availability = source_availability;

    let satisfied = confirmed == ContentLevel::Complete;
    let local_content_available = matches!(
        facts.local_state,
        SyncLocalContentState::Managed | SyncLocalContentState::External
    );
    let control_pending = facts.cloud_enabled
        && (facts.prep_pending || (facts.local_seq > 0 && pushed_local_seq < facts.local_seq));
    let blob_pending = facts.cloud_enabled
        && facts.has_pending_cloud_blobs
        && facts
            .cloud_blob_policy
            .allows_cloud_upload(facts.origin == SyncItemOrigin::Local);

    if let Some(error) = &facts.prep_error {
        if facts.cloud_enabled {
            channel.activity = SyncItemActivity::Error;
            channel.last_error = Some(error.clone());
        }
    } else if facts.prep_pending && facts.cloud_enabled {
        channel.activity = SyncItemActivity::Queued;
    } else if !satisfied
        && (facts.origin == SyncItemOrigin::Local || local_content_available)
        && matches!(
            facts.cloud_blob_policy,
            CloudBlobPolicy::Canceled | CloudBlobPolicy::Blocked
        )
    {
        channel.activity = SyncItemActivity::Error;
        channel.last_error = target_error.or_else(|| {
            (facts.cloud_blob_policy == CloudBlobPolicy::Canceled)
                .then(|| "transfer canceled".to_owned())
        });
    } else if control_pending || blob_pending {
        if target_error.is_some() && (!satisfied || control_pending) {
            channel.activity = SyncItemActivity::Error;
            channel.last_error = target_error;
        } else {
            channel.activity = SyncItemActivity::Queued;
        }
    }

    channel.action = channel_action(ChannelActionContext {
        origin: facts.origin,
        local_state: facts.local_state,
        target: SyncTarget::Cloud,
        target_available: facts.cloud_enabled,
        activity: channel.activity,
        availability: source_availability,
        remote_file_available: facts.remote_file_available,
    });

    channel
}

fn derive_lan_channel(facts: &ItemStatusFacts) -> SyncItemChannelStatus {
    let mut channel = SyncItemChannelStatus::idle();
    let lan_deliveries: Vec<&TargetFact> = facts
        .deliveries
        .iter()
        .filter(|delivery| delivery.target_id.starts_with("peer:"))
        .collect();

    for delivery in &lan_deliveries {
        channel.total_targets = channel.total_targets.saturating_add(1);
        if delivery.confirmed != ContentLevel::None {
            channel.delivered_targets = channel.delivered_targets.saturating_add(1);
        }
        if delivery.confirmed == ContentLevel::Complete {
            channel.content_targets = channel.content_targets.saturating_add(1);
        }
    }

    let source_availability = if facts.origin == SyncItemOrigin::Remote {
        lan_deliveries
            .iter()
            .map(|delivery| delivery.confirmed)
            .max_by_key(|level| match level {
                ContentLevel::None => 0,
                ContentLevel::Metadata => 1,
                ContentLevel::Complete => 2,
            })
            .unwrap_or(ContentLevel::None)
            .availability()
    } else if channel.delivered_targets == 0 {
        SyncContentAvailability::None
    } else if channel.total_targets > 0 && channel.content_targets == channel.total_targets {
        SyncContentAvailability::Complete
    } else if channel.content_targets > 0 {
        SyncContentAvailability::Partial
    } else {
        SyncContentAvailability::MetadataOnly
    };

    let local_content_available = matches!(
        facts.local_state,
        SyncLocalContentState::Managed | SyncLocalContentState::External
    );
    // On LAN, there is no server holding an independent replica: a remote item only shows green
    // once its bytes have reached this device, while source availability still enables Download.
    channel.availability = if facts.origin == SyncItemOrigin::Remote
        && !local_content_available
        && source_availability == SyncContentAvailability::Complete
    {
        SyncContentAvailability::MetadataOnly
    } else {
        source_availability
    };

    let lan_available = !facts.online_peer_ids.is_empty();
    if lan_available {
        for peer_id in &facts.online_peer_ids {
            let target_id = format!("peer:{peer_id}");
            let fact = lan_deliveries
                .iter()
                .copied()
                .find(|delivery| delivery.target_id == target_id);
            let pushed = fact.map(|delivery| delivery.pushed_local_seq).unwrap_or(0);
            if facts.local_seq > 0 && pushed < facts.local_seq {
                if let Some(error) = fact.and_then(|delivery| delivery.last_error.as_ref()) {
                    channel.activity = SyncItemActivity::Error;
                    channel.last_error = Some(error.clone());
                    continue;
                }
                if channel.activity != SyncItemActivity::Error {
                    channel.activity = SyncItemActivity::Queued;
                }
            }
        }
        if let Some(error) = &facts.prep_error {
            channel.activity = SyncItemActivity::Error;
            channel.last_error = Some(error.clone());
        } else if facts.prep_pending && channel.activity == SyncItemActivity::Idle {
            channel.activity = SyncItemActivity::Queued;
        }
    }

    channel.action = channel_action(ChannelActionContext {
        origin: facts.origin,
        local_state: facts.local_state,
        target: SyncTarget::Lan,
        target_available: lan_available,
        activity: channel.activity,
        availability: source_availability,
        remote_file_available: facts.remote_file_available,
    });

    channel
}
