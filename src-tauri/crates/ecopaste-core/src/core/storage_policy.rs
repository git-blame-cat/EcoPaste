//! Pure retention, storage quota, and resource cleanup policy types shared across core, clipboard, and sync.

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ecopaste_sync_protocol::QuotaPolicy;

use crate::settings::{History, Retention, RetentionUnit};

/// Maximum serialized byte size allowed for a normalized source-app PNG icon.
pub const MAX_APP_ICON_BYTES: usize = 256 * 1024;

/// Reason a local history retention pass was scheduled.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CleanupTrigger {
    Scheduled,
    Capacity,
}

/// Summary of files and bytes reclaimed during a resource cleanup pass.
#[derive(Default, Clone, Copy, Debug)]
pub struct CleanupStats {
    pub files: u64,
    pub bytes: u64,
}

/// Storage quota parameters derived from user history settings.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct StorageQuota {
    pub limit_bytes: u64,
    policy: QuotaPolicy,
}

impl StorageQuota {
    /// Builds a quota policy from the configured clipboard history settings.
    pub fn from_history(history: &History) -> Self {
        Self {
            limit_bytes: history.max_storage_bytes,
            policy: QuotaPolicy::new(
                history.storage_cleanup_trigger_percent,
                history.storage_cleanup_target_percent,
            )
            .unwrap_or_default(),
        }
    }

    /// Returns the soft target byte budget after eviction.
    pub fn target_bytes(self) -> u64 {
        self.policy.target_bytes(self.limit_bytes)
    }

    /// Returns the eviction target if `used_bytes` exceeds the configured trigger threshold.
    pub fn cleanup_target_bytes(self, used_bytes: u64) -> Option<u64> {
        self.policy
            .cleanup_target_bytes(self.limit_bytes, used_bytes)
    }
}

/// Computes the target storage budget for a history configuration.
pub fn history_target_bytes(history: &History) -> u64 {
    StorageQuota::from_history(history).target_bytes()
}

/// `Retention` → 绝对截止时间。`Forever` 或 `value == 0` 表示禁用。
/// 月份近似按 30 天处理（与前端展示口径一致，不引日历库）。
pub fn retention_cutoff(r: &Retention, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    if r.value == 0 {
        return None;
    }
    let dur = match r.unit {
        RetentionUnit::Forever => return None,
        RetentionUnit::Hours => ChronoDuration::hours(r.value as i64),
        RetentionUnit::Days => ChronoDuration::days(r.value as i64),
        RetentionUnit::Weeks => ChronoDuration::weeks(r.value as i64),
        RetentionUnit::Months => ChronoDuration::days((r.value as i64) * 30),
    };
    Some(now - dur)
}
