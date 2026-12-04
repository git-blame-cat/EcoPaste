use crate::db::models::ClipboardKind;

/// Controls whether a local item's file blobs auto-upload to Cloud (`auto`), stay deferred
/// until manually requested (`defer`), are explicitly queued for Cloud upload (`requested`),
/// were canceled by the user (`canceled`), or are blocked by a permanent Cloud limit (`blocked`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudBlobPolicy {
    Auto,
    Defer,
    Requested,
    Canceled,
    Blocked,
}

impl CloudBlobPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Defer => "defer",
            Self::Requested => "requested",
            Self::Canceled => "canceled",
            Self::Blocked => "blocked",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "defer" => Self::Defer,
            "requested" => Self::Requested,
            "canceled" => Self::Canceled,
            "blocked" => Self::Blocked,
            _ => Self::Auto,
        }
    }

    /// Returns whether Cloud attachment upload/verification should proceed for an item
    /// given whether the item originated on this device.
    pub fn allows_cloud_upload(self, origin_is_local: bool) -> bool {
        matches!(self, Self::Requested) || (origin_is_local && matches!(self, Self::Auto))
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ContentSyncOptions {
    pub history_backfill: bool,
    pub manual_share: bool,
    pub force_files: bool,
    pub cloud_blob_policy: Option<CloudBlobPolicy>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutboxContentLane {
    Text,
    Image,
    Files,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutboxContentScope {
    RealtimeOnly,
    BackfillOnly,
}

impl OutboxContentScope {
    pub(super) fn sql_code(self) -> i64 {
        match self {
            Self::RealtimeOnly => 1,
            Self::BackfillOnly => 2,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingContentPrep {
    pub sync_key: String,
    pub item_id: String,
    pub source_revision: String,
    pub kind: ClipboardKind,
    pub local_seq: i64,
    pub history_backfill: bool,
    pub manual_share: bool,
    pub force_files: bool,
    pub cloud_blob_policy: CloudBlobPolicy,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingStatePrep {
    pub sync_key: String,
    pub item_id: Option<String>,
    pub is_sensitive: bool,
    pub deleted: bool,
    pub is_present: bool,
    pub is_favorite: bool,
    pub is_pinned: bool,
    pub note: Option<String>,
    pub local_seq: i64,
}
