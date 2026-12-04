use std::{sync::atomic::Ordering, time::Instant};

use super::{
    handle::{
        advance_phase, bounded_transfer_bytes, elapsed_ms, finish_entry, prune_finished_tasks,
        update_eta, update_speed, ComponentHandleUpdate,
    },
    ComponentProgress, TransferOperationKey, TransferPhase, TransferRegistry, TransferRoute,
    EMIT_INTERVAL, TRANSFER_REMOVED_EVENT, TRANSFER_UPDATED_EVENT,
};

impl TransferRegistry {
    pub(super) fn reroute(
        &self,
        id: &str,
        route: TransferRoute,
        target: String,
        transferred_bytes: u64,
    ) {
        let mut state = self.state.lock().expect("transfer registry poisoned");
        let Some(old_key) = state
            .entries
            .get(id)
            .map(|entry| TransferOperationKey::from_task(&entry.task))
        else {
            return;
        };
        state.active_operations.remove(&old_key);
        let entry = state.entries.get_mut(id).expect("entry checked above");
        if entry.task.phase.terminal() || entry.cancel.load(Ordering::Acquire) {
            return;
        }
        entry.task.route = route;
        entry.task.target = target;
        entry.task.phase = TransferPhase::Connecting;
        entry.task.transferred_bytes =
            bounded_transfer_bytes(entry.task.total_bytes, transferred_bytes);
        entry.task.speed_bytes_per_second = 0;
        entry.task.eta_seconds = None;
        entry.last_sample_at = Instant::now();
        entry.last_sample_bytes = entry.task.transferred_bytes;
        let key = TransferOperationKey::from_task(&entry.task);
        state.active_operations.insert(key, id.to_owned());
        drop(state);
        self.emit(id, false);
    }

    pub(super) fn begin_finalizing(&self, id: &str, transferred_bytes: u64) -> bool {
        let mut state = self.state.lock().expect("transfer registry poisoned");
        let Some(entry) = state.entries.get_mut(id) else {
            return false;
        };
        if entry.task.phase.terminal() || entry.cancel.load(Ordering::Acquire) {
            return false;
        }
        entry.task.cancellable = false;
        entry.task.phase = TransferPhase::Confirming;
        entry.task.transferred_bytes =
            bounded_transfer_bytes(entry.task.total_bytes, transferred_bytes);
        drop(state);
        self.emit(id, false);
        true
    }

    pub(super) fn begin_preparation_commit(&self, id: &str) -> bool {
        let mut state = self.state.lock().expect("transfer registry poisoned");
        let Some(entry) = state.entries.get_mut(id) else {
            return false;
        };
        if entry.preparation.is_none()
            || entry.task.phase != TransferPhase::Preparing
            || !entry.task.cancellable
            || entry.cancel.load(Ordering::Acquire)
        {
            return false;
        }
        entry.task.cancellable = false;
        drop(state);
        self.emit(id, false);
        true
    }

    #[cfg(target_os = "android")]
    pub(super) fn update_absolute(
        &self,
        id: &str,
        phase: TransferPhase,
        bytes: u64,
        error: Option<String>,
        force_emit: bool,
    ) {
        let mut state = self.state.lock().expect("transfer registry poisoned");
        let Some(entry) = state.entries.get_mut(id) else {
            return;
        };
        if entry.task.phase.terminal()
            || (entry.cancel.load(Ordering::Acquire) && phase != TransferPhase::Canceled)
        {
            return;
        }
        let now = Instant::now();
        update_speed(entry, now, bytes);
        entry.task.phase = phase;
        entry.task.transferred_bytes = bounded_transfer_bytes(entry.task.total_bytes, bytes);
        entry.task.error = error;
        entry.task.elapsed_ms = elapsed_ms(entry.started_at, now);
        entry.task.cancellable &= !phase.terminal();
        if phase.terminal() {
            entry.finished_at = Some(now);
        }
        update_eta(entry);
        let should_emit = force_emit
            || phase.terminal()
            || now.saturating_duration_since(entry.last_emit_at) >= EMIT_INTERVAL;
        if should_emit {
            entry.last_emit_at = now;
        }
        let terminal = phase.terminal();
        let key = terminal.then(|| TransferOperationKey::from_task(&entry.task));
        if let Some(key) = key {
            state.active_operations.remove(&key);
        }
        drop(state);
        if should_emit {
            self.emit(id, false);
        }
    }

    pub(super) fn update_handle(&self, update: ComponentHandleUpdate<'_>) {
        let ComponentHandleUpdate {
            id,
            component,
            phase,
            bytes,
            completion_bytes,
            error,
            force_emit,
        } = update;
        if component.terminal.load(Ordering::Acquire) {
            return;
        }
        let previous = component.reported_bytes.swap(bytes, Ordering::AcqRel);
        let delta = bytes.saturating_sub(previous);
        if phase.terminal() {
            component.terminal.store(true, Ordering::Release);
        }

        let mut state = self.state.lock().expect("transfer registry poisoned");
        let Some(entry) = state.entries.get_mut(id) else {
            return;
        };
        if entry.task.phase.terminal()
            || (entry.cancel.load(Ordering::Acquire) && phase != TransferPhase::Canceled)
        {
            return;
        }
        let now = Instant::now();
        let aggregate_bytes = bounded_transfer_bytes(
            entry.task.total_bytes,
            entry.task.transferred_bytes.saturating_add(delta),
        );
        update_speed(entry, now, aggregate_bytes);
        entry.task.transferred_bytes = aggregate_bytes;
        entry.task.elapsed_ms = elapsed_ms(entry.started_at, now);
        if let Some(error) = error {
            entry.cancel.store(true, Ordering::Release);
            finish_entry(entry, TransferPhase::Failed, aggregate_bytes, Some(error));
        } else {
            match phase {
                TransferPhase::Available | TransferPhase::Completed => {
                    entry.active_components = entry.active_components.saturating_sub(1);
                    if phase == TransferPhase::Available {
                        let skipped = completion_bytes.unwrap_or(0);
                        entry.skipped_bytes = entry.skipped_bytes.saturating_add(skipped);
                        entry.task.total_bytes = entry.task.total_bytes.saturating_sub(skipped);
                        entry.task.transferred_bytes = bounded_transfer_bytes(
                            entry.task.total_bytes,
                            entry.task.transferred_bytes,
                        );
                    } else {
                        entry.completed_bytes = entry
                            .completed_bytes
                            .saturating_add(completion_bytes.unwrap_or(bytes));
                    }
                    if (entry.task.total_bytes == 0 && entry.active_components == 0)
                        || (entry.task.total_bytes > 0
                            && entry.completed_bytes >= entry.task.total_bytes)
                    {
                        let final_bytes = entry.task.transferred_bytes;
                        let completed_phase = if final_bytes == 0 {
                            TransferPhase::Available
                        } else {
                            TransferPhase::Completed
                        };
                        finish_entry(entry, completed_phase, final_bytes, None);
                    } else if entry.active_components == 0 {
                        entry.task.phase = TransferPhase::Queued;
                    }
                }
                TransferPhase::Canceled => {
                    finish_entry(entry, TransferPhase::Canceled, aggregate_bytes, None);
                }
                next => {
                    entry.task.phase = advance_phase(entry.task.phase, next);
                }
            }
        }
        entry.task.cancellable &= !entry.task.phase.terminal();
        update_eta(entry);
        let should_emit = force_emit
            || phase.terminal()
            || now.saturating_duration_since(entry.last_emit_at) >= EMIT_INTERVAL;
        if should_emit {
            entry.last_emit_at = now;
        }
        let terminal = entry.task.phase.terminal();
        let key = terminal.then(|| TransferOperationKey::from_task(&entry.task));
        if let Some(key) = key {
            state.active_operations.remove(&key);
        }
        drop(state);
        if should_emit {
            self.emit(id, false);
        }
    }

    pub(super) fn reset_component_attempt(&self, id: &str, component: &ComponentProgress) {
        if component.terminal.load(Ordering::Acquire) {
            return;
        }
        let previous = component.reported_bytes.swap(0, Ordering::AcqRel);
        let mut state = self.state.lock().expect("transfer registry poisoned");
        let Some(entry) = state.entries.get_mut(id) else {
            return;
        };
        if entry.task.phase.terminal() || entry.cancel.load(Ordering::Acquire) {
            return;
        }
        let now = Instant::now();
        entry.task.transferred_bytes = entry
            .task
            .transferred_bytes
            .saturating_sub(previous)
            .max(entry.completed_bytes);
        entry.task.speed_bytes_per_second = 0;
        entry.task.eta_seconds = None;
        entry.task.elapsed_ms = elapsed_ms(entry.started_at, now);
        if entry.completed_bytes == 0 && entry.active_components <= 1 {
            entry.task.phase = TransferPhase::Connecting;
        }
        entry.last_sample_bytes = entry.task.transferred_bytes;
        entry.last_sample_at = now;
        entry.last_emit_at = now;
        drop(state);
        self.emit(id, false);
    }

    pub(super) fn emit(&self, id: &str, prune: bool) {
        let (task, removed) = {
            let mut state = self.state.lock().expect("transfer registry poisoned");
            let prune = prune
                || state
                    .entries
                    .get(id)
                    .is_some_and(|entry| entry.task.phase.terminal());
            let removed = if prune {
                prune_finished_tasks(&mut state, Instant::now())
            } else {
                Vec::new()
            };
            state.next_revision = state.next_revision.saturating_add(1);
            let revision = state.next_revision;
            let task = state.entries.get_mut(id).map(|entry| {
                entry.task.revision = revision;
                entry.task.clone()
            });
            (task, removed)
        };
        if let Some(task) = task {
            match serde_json::to_value(task) {
                Ok(payload) => self.host.emit_event_json(TRANSFER_UPDATED_EVENT, payload),
                Err(error) => log::warn!("serialize transfer progress failed: {error}"),
            }
        }
        self.emit_removed(removed);
    }

    pub(super) fn emit_removed(&self, task_ids: Vec<String>) {
        if task_ids.is_empty() {
            return;
        }
        match serde_json::to_value(task_ids) {
            Ok(payload) => self.host.emit_event_json(TRANSFER_REMOVED_EVENT, payload),
            Err(error) => log::warn!("serialize removed transfer records failed: {error}"),
        }
    }

    pub(super) fn abandon(&self, id: &str) {
        let removed = {
            let mut state = self.state.lock().expect("transfer registry poisoned");
            if let Some(entry) = state.entries.remove(id) {
                let key = TransferOperationKey::from_task(&entry.task);
                state.active_operations.remove(&key);
                vec![id.to_owned()]
            } else {
                Vec::new()
            }
        };
        self.emit_removed(removed);
    }
}
