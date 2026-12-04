mod assets;
mod cloud;
mod lan;
mod outbox;

pub(super) use assets::*;
pub(super) use cloud::*;
pub(super) use lan::*;
pub(super) use outbox::*;

use super::*;

pub(super) fn retry_delay(failure_count: usize) -> Duration {
    let index = failure_count.saturating_sub(1).min(RETRY_SECONDS.len() - 1);
    let base = RETRY_SECONDS[index];
    let jitter = (Utc::now().timestamp_subsec_millis() as u64) % (base / 4 + 1);
    Duration::from_secs(base + jitter)
}

pub(super) fn retry_schedule(failure_count: usize) -> (Duration, String) {
    let delay = retry_delay(failure_count);
    (delay, (Utc::now() + delay).to_rfc3339())
}

/// Counts only failures that occurred without an intervening confirmed watch response.
pub(super) fn next_cloud_watch_failure_count(failure_count: usize, watch_ready: bool) -> usize {
    if watch_ready {
        return 1;
    }
    failure_count.saturating_add(1)
}
