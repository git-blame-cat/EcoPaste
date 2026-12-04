use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Instant,
};

use super::{
    ComponentProgress, RegistryState, TransferDirection, TransferEntry, TransferOperationKey,
    TransferPhase, TransferRegistry, TransferRoute, FINISHED_TASK_RETENTION, MAX_FINISHED_TASKS,
    SPEED_SAMPLE_INTERVAL,
};

/// Bounds terminal history by completion time while preserving every unfinished operation.
pub(super) fn prune_finished_tasks(state: &mut RegistryState, now: Instant) -> Vec<String> {
    let mut finished = state
        .entries
        .iter()
        .filter_map(|(id, entry)| {
            entry
                .finished_at
                .map(|finished_at| (id.clone(), finished_at))
        })
        .collect::<Vec<_>>();
    finished.sort_by_key(|(_, finished_at)| std::cmp::Reverse(*finished_at));

    let removed = finished
        .into_iter()
        .enumerate()
        .filter_map(|(index, (id, finished_at))| {
            (index >= MAX_FINISHED_TASKS
                || now.saturating_duration_since(finished_at) >= FINISHED_TASK_RETENTION)
                .then_some(id)
        })
        .collect::<Vec<_>>();
    for id in &removed {
        state.entries.remove(id);
    }
    removed
}

pub(super) fn operation_key(
    operation_id: &str,
    direction: TransferDirection,
    route: TransferRoute,
    target: &str,
) -> TransferOperationKey {
    TransferOperationKey {
        operation_id: operation_id.to_owned(),
        direction,
        route,
        target: target.to_owned(),
    }
}

pub(super) fn finish_entry(
    entry: &mut TransferEntry,
    phase: TransferPhase,
    bytes: u64,
    error: Option<String>,
) {
    let now = Instant::now();
    entry.task.phase = phase;
    entry.task.transferred_bytes = bounded_transfer_bytes(entry.task.total_bytes, bytes);
    entry.task.elapsed_ms = elapsed_ms(entry.started_at, now);
    entry.task.eta_seconds = None;
    entry.task.error = error;
    entry.task.cancellable = false;
    entry.active_components = 0;
    entry.finished_at = Some(now);
}

pub(super) fn bounded_transfer_bytes(total_bytes: u64, bytes: u64) -> u64 {
    if total_bytes == 0 {
        bytes
    } else {
        bytes.min(total_bytes)
    }
}

pub(super) fn update_speed(entry: &mut TransferEntry, now: Instant, bytes: u64) {
    let sample_elapsed = now.saturating_duration_since(entry.last_sample_at);
    if sample_elapsed < SPEED_SAMPLE_INTERVAL {
        return;
    }
    let sample_bytes = bytes.saturating_sub(entry.last_sample_bytes);
    let sample_speed = if sample_elapsed.is_zero() {
        0
    } else {
        (sample_bytes as f64 / sample_elapsed.as_secs_f64()) as u64
    };
    entry.task.speed_bytes_per_second = if entry.task.speed_bytes_per_second == 0 {
        sample_speed
    } else {
        ((entry.task.speed_bytes_per_second as f64 * 0.7) + (sample_speed as f64 * 0.3)) as u64
    };
    entry.last_sample_at = now;
    entry.last_sample_bytes = bytes;
}

pub(super) fn update_eta(entry: &mut TransferEntry) {
    entry.task.eta_seconds = (entry.task.speed_bytes_per_second > 0
        && entry.task.transferred_bytes < entry.task.total_bytes)
        .then(|| {
            entry
                .task
                .total_bytes
                .saturating_sub(entry.task.transferred_bytes)
                / entry.task.speed_bytes_per_second
        });
}

pub(super) fn elapsed_ms(started_at: Instant, now: Instant) -> u64 {
    now.saturating_duration_since(started_at)
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX)
}

pub(super) fn advance_phase(current: TransferPhase, next: TransferPhase) -> TransferPhase {
    let rank = |phase| match phase {
        TransferPhase::Queued => 0,
        TransferPhase::Connecting => 1,
        TransferPhase::Preparing => 2,
        TransferPhase::Transferring => 3,
        TransferPhase::Confirming => 4,
        TransferPhase::Available
        | TransferPhase::Completed
        | TransferPhase::Failed
        | TransferPhase::Canceled => 5,
    };
    if rank(next) >= rank(current) {
        next
    } else {
        current
    }
}

#[derive(Clone)]
pub(crate) struct TransferHandle {
    pub(super) entry_id: String,
    pub(super) component: Arc<ComponentProgress>,
    pub(super) cancel: Arc<AtomicBool>,
    pub(super) registry: TransferRegistry,
}

pub(super) struct ComponentHandleUpdate<'a> {
    pub id: &'a str,
    pub component: &'a ComponentProgress,
    pub phase: TransferPhase,
    pub bytes: u64,
    pub completion_bytes: Option<u64>,
    pub error: Option<String>,
    pub force_emit: bool,
}

impl TransferHandle {
    pub fn canceled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }

    pub fn reported_bytes(&self) -> u64 {
        self.component.reported_bytes.load(Ordering::Acquire)
    }

    /// Rolls back uncommitted bytes from a failed connection attempt before retrying cleanly.
    pub fn reset_attempt(&self) {
        self.registry
            .reset_component_attempt(&self.entry_id, &self.component);
    }

    pub fn connecting(&self) {
        self.update(TransferPhase::Connecting, 0, None, None, true);
    }

    pub fn preparing(&self, bytes: u64) {
        self.update(TransferPhase::Preparing, bytes, None, None, false);
    }

    pub fn begin_preparation_commit(&self) -> bool {
        self.registry.begin_preparation_commit(&self.entry_id)
    }

    pub fn reroute(&self, route: TransferRoute, target: String, transferred_bytes: u64) {
        self.component
            .reported_bytes
            .store(transferred_bytes, Ordering::Release);
        self.registry
            .reroute(&self.entry_id, route, target, transferred_bytes);
    }

    pub fn transferred(&self, bytes: u64) {
        self.update(TransferPhase::Transferring, bytes, None, None, false);
    }

    pub fn begin_finalizing(&self, bytes: u64) -> bool {
        self.registry.begin_finalizing(&self.entry_id, bytes)
    }

    pub fn completed(&self, bytes: u64) {
        self.update(TransferPhase::Completed, bytes, Some(bytes), None, true);
    }

    /// Completes one logical attachment without reporting bytes that never crossed the network.
    pub fn already_available(&self, bytes: u64) {
        self.update(TransferPhase::Available, 0, Some(bytes), None, true);
    }

    pub fn failed(&self, bytes: u64, error: impl Into<String>) {
        self.update(TransferPhase::Failed, bytes, None, Some(error.into()), true);
    }

    pub fn mark_canceled(&self, bytes: u64) {
        self.update(TransferPhase::Canceled, bytes, None, None, true);
    }

    /// Removes an aborted source attempt without leaving a false failure card when falling back
    /// to another available route.
    pub fn abandon(&self) {
        self.component.terminal.store(true, Ordering::Release);
        self.registry.abandon(&self.entry_id);
    }

    fn update(
        &self,
        phase: TransferPhase,
        bytes: u64,
        completion_bytes: Option<u64>,
        error: Option<String>,
        force_emit: bool,
    ) {
        self.registry.update_handle(ComponentHandleUpdate {
            id: &self.entry_id,
            component: &self.component,
            phase,
            bytes,
            completion_bytes,
            error,
            force_emit,
        });
    }
}

pub(super) fn cancel_upload_operation_state(
    state: &mut RegistryState,
    operation_id: &str,
    target: &str,
) -> Option<String> {
    let route = if target == "cloud" {
        TransferRoute::Cloud
    } else {
        TransferRoute::Lan
    };
    let key = operation_key(operation_id, TransferDirection::Upload, route, target);
    let entry_id = state.active_operations.remove(&key)?;
    let entry = state.entries.get_mut(&entry_id)?;
    entry.cancel.store(true, Ordering::Release);
    entry.preparation = None;
    let bytes = entry.task.transferred_bytes;
    finish_entry(entry, TransferPhase::Canceled, bytes, None);
    Some(entry_id)
}

pub(super) fn clear_all_state(state: &mut RegistryState) -> Vec<String> {
    let mut removed = Vec::with_capacity(state.entries.len());
    for (id, entry) in state.entries.drain() {
        entry.cancel.store(true, Ordering::Release);
        removed.push(id);
    }
    state.active_operations.clear();
    removed
}
