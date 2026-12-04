use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Instant,
};

use super::super::host::SyncHost;
use super::{
    handle::{cancel_upload_operation_state, clear_all_state, finish_entry, operation_key},
    CanceledPreparation, ComponentProgress, PreparationContext, RegistryState, TransferDirection,
    TransferEntry, TransferHandle, TransferOperationKey, TransferPersistence, TransferPhase,
    TransferRoute, TransferTask, EMIT_INTERVAL, LOCAL_IMPORT_TARGET,
};

pub const TRANSFER_UPDATED_EVENT: &str = ecopaste_core::core::events::SYNC_TRANSFER_UPDATED;
pub const TRANSFER_REMOVED_EVENT: &str = ecopaste_core::core::events::SYNC_TRANSFER_REMOVED;

#[derive(Clone)]
pub(crate) struct TransferRegistry {
    pub(super) host: Arc<dyn SyncHost>,
    pub(super) state: Arc<Mutex<RegistryState>>,
}

impl TransferRegistry {
    pub fn new(host: Arc<dyn SyncHost>) -> Self {
        Self {
            host,
            state: Arc::new(Mutex::new(RegistryState::default())),
        }
    }

    /// Joins parallel attachment streams into one Rust-owned user-visible operation.
    pub fn start(&self, task: TransferTask) -> TransferHandle {
        self.start_entry(task, None, TransferPersistence::Durable, true)
    }

    /// Starts one independent passive `GetBlob` serve task so multi-blob cards never wedge in
    /// `Queued` if a peer pulls remaining blobs from another route.
    pub fn start_serve(&self, task: TransferTask) -> TransferHandle {
        self.start_entry(task, None, TransferPersistence::Durable, false)
    }

    #[cfg(target_os = "android")]
    pub fn start_local_import(&self, task: TransferTask) -> TransferHandle {
        self.start_entry(task, None, TransferPersistence::Transient, false)
    }

    pub fn start_preparation(
        &self,
        task: TransferTask,
        operation_order: i64,
        source_revision: String,
    ) -> TransferHandle {
        self.start_entry(
            task,
            Some(PreparationContext {
                operation_order,
                source_revision,
            }),
            TransferPersistence::Transient,
            false,
        )
    }

    fn start_entry(
        &self,
        mut task: TransferTask,
        preparation: Option<PreparationContext>,
        persistence: TransferPersistence,
        join_operation: bool,
    ) -> TransferHandle {
        let now = Instant::now();
        let mut state = self.state.lock().expect("transfer registry poisoned");
        let operation_key = TransferOperationKey::from_task(&task);

        if join_operation {
            if let Some(entry_id) = state.active_operations.get(&operation_key).cloned() {
                if let Some(entry) = state.entries.get_mut(&entry_id) {
                    entry.active_components = entry.active_components.saturating_add(1);
                    entry.task.total_bytes = entry
                        .task
                        .total_bytes
                        .max(task.total_bytes.saturating_sub(entry.skipped_bytes));
                    entry.task.file_name = None;
                    entry.task.cancellable = true;
                    let cancel = entry.cancel.clone();
                    drop(state);
                    self.emit(&entry_id, false);
                    return self.handle(entry_id, cancel);
                }
            }
        }

        let entry_id = task.id.clone();
        let mut superseded = Vec::new();
        state.entries.retain(|existing_id, entry| {
            let is_superseded = existing_id != &entry_id
                && entry.task.operation_id == task.operation_id
                && entry.task.direction == task.direction
                && matches!(
                    entry.task.phase,
                    TransferPhase::Failed | TransferPhase::Canceled
                );
            if is_superseded {
                superseded.push(existing_id.clone());
                false
            } else {
                true
            }
        });
        task.revision = 0;
        let cancel = Arc::new(AtomicBool::new(false));
        state.entries.insert(
            entry_id.clone(),
            TransferEntry {
                task,
                preparation,
                persistence,
                cancel: cancel.clone(),
                active_components: 1,
                completed_bytes: 0,
                skipped_bytes: 0,
                started_at: now,
                finished_at: None,
                last_sample_at: now,
                last_sample_bytes: 0,
                last_emit_at: now.checked_sub(EMIT_INTERVAL).unwrap_or(now),
            },
        );
        state
            .active_operations
            .insert(operation_key, entry_id.clone());
        drop(state);
        self.emit_removed(superseded);
        self.emit(&entry_id, true);
        self.handle(entry_id, cancel)
    }

    fn handle(&self, entry_id: String, cancel: Arc<AtomicBool>) -> TransferHandle {
        TransferHandle {
            entry_id,
            component: Arc::new(ComponentProgress::default()),
            cancel,
            registry: self.clone(),
        }
    }

    pub fn item_has_active_local_import(&self, item_id: &str) -> bool {
        let state = self.state.lock().expect("transfer registry poisoned");
        state.entries.values().any(|entry| {
            entry.task.item_id == item_id
                && entry.task.target == LOCAL_IMPORT_TARGET
                && entry.task.phase == TransferPhase::Preparing
        })
    }

    /// Ends an active upload operation in the registry as failed.
    pub fn fail_upload_operation(&self, operation_id: &str, target: &str, error: &str) {
        let route = if target == "cloud" {
            TransferRoute::Cloud
        } else {
            TransferRoute::Lan
        };
        let key = operation_key(operation_id, TransferDirection::Upload, route, target);
        let mut state = self.state.lock().expect("transfer registry poisoned");
        let Some(entry_id) = state.active_operations.remove(&key) else {
            return;
        };
        let Some(entry) = state.entries.get_mut(&entry_id) else {
            return;
        };
        entry.cancel.store(true, Ordering::Release);
        entry.preparation = None;
        let bytes = entry.task.transferred_bytes;
        finish_entry(entry, TransferPhase::Failed, bytes, Some(error.to_owned()));
        drop(state);
        self.emit(&entry_id, false);
    }

    /// Ends an active upload operation in the registry as canceled when aborted between blobs.
    pub fn cancel_upload_operation(&self, operation_id: &str, target: &str) {
        let mut state = self.state.lock().expect("transfer registry poisoned");
        let Some(entry_id) = cancel_upload_operation_state(&mut state, operation_id, target) else {
            return;
        };
        drop(state);
        self.emit(&entry_id, false);
    }

    /// Cancels and removes every tracked transfer when switching or leaving a sync group.
    pub fn clear_all(&self) {
        let mut state = self.state.lock().expect("transfer registry poisoned");
        let removed = clear_all_state(&mut state);
        drop(state);
        self.emit_removed(removed);
    }

    /// Cancels all active transfers belonging to `item_id` (e.g. when the local item is deleted).
    pub fn cancel_by_item_id(&self, item_id: &str) {
        self.cancel_matching(|entry| entry.task.item_id == item_id);
    }

    /// Cancels all active transfers belonging to `operation_id` (`sync_key`, e.g. on remote tombstone).
    pub fn cancel_by_operation_id(&self, operation_id: &str) {
        self.cancel_matching(|entry| entry.task.operation_id == operation_id);
    }

    fn cancel_matching(&self, predicate: impl Fn(&TransferEntry) -> bool) {
        let mut state = self.state.lock().expect("transfer registry poisoned");
        let matching_ids = state
            .entries
            .iter()
            .filter(|(_, entry)| !entry.task.phase.terminal() && predicate(entry))
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        if matching_ids.is_empty() {
            return;
        }
        let mut updated_ids = Vec::with_capacity(matching_ids.len());
        for entry_id in matching_ids {
            if let Some(entry) = state.entries.get_mut(&entry_id) {
                entry.cancel.store(true, Ordering::Release);
                entry.preparation = None;
                let key = operation_key(
                    &entry.task.operation_id,
                    entry.task.direction,
                    entry.task.route,
                    &entry.task.target,
                );
                let bytes = entry.task.transferred_bytes;
                finish_entry(entry, TransferPhase::Canceled, bytes, None);
                if state.active_operations.get(&key) == Some(&entry_id) {
                    state.active_operations.remove(&key);
                }
                updated_ids.push(entry_id);
            }
        }
        drop(state);
        for entry_id in updated_ids {
            self.emit(&entry_id, false);
        }
    }

    #[cfg(target_os = "android")]
    pub fn local_import_canceled(&self, id: &str) -> bool {
        self.state
            .lock()
            .expect("transfer registry poisoned")
            .entries
            .get(id)
            .is_none_or(|entry| entry.cancel.load(Ordering::Acquire))
    }

    #[cfg(target_os = "android")]
    pub fn update_local_import(&self, id: &str, bytes: u64) {
        self.update_absolute(id, TransferPhase::Preparing, bytes, None, false);
    }

    #[cfg(target_os = "android")]
    pub fn finish_local_import(&self, id: &str, total_bytes: u64) {
        self.update_absolute(id, TransferPhase::Completed, total_bytes, None, true);
    }

    #[cfg(target_os = "android")]
    pub fn fail_local_import(&self, id: &str, bytes: u64, error: String) {
        self.update_absolute(id, TransferPhase::Failed, bytes, Some(error), true);
    }

    pub fn list(&self) -> Vec<TransferTask> {
        let mut state = self.state.lock().expect("transfer registry poisoned");
        let removed = super::handle::prune_finished_tasks(&mut state, Instant::now());
        let mut entries = state.entries.values().collect::<Vec<_>>();
        entries.sort_by_key(|entry| entry.started_at);
        let tasks = entries
            .into_iter()
            .map(|entry| entry.task.clone())
            .collect();
        drop(state);
        self.emit_removed(removed);
        tasks
    }

    /// Clears display history without canceling work or changing durable delivery state.
    pub fn clear_finished(&self) {
        let mut state = self.state.lock().expect("transfer registry poisoned");
        let mut removed = Vec::new();
        state.entries.retain(|id, entry| {
            if !entry.task.phase.terminal() {
                return true;
            }
            removed.push(id.clone());
            false
        });
        drop(state);
        self.emit_removed(removed);
    }

    pub fn cancellable_task(&self, id: &str) -> Option<(TransferTask, bool)> {
        self.state
            .lock()
            .expect("transfer registry poisoned")
            .entries
            .get(id)
            .filter(|entry| entry.task.cancellable && !entry.task.phase.terminal())
            .map(|entry| {
                (
                    entry.task.clone(),
                    entry.persistence == TransferPersistence::Transient,
                )
            })
    }

    pub fn preparation_committing(&self, id: &str) -> bool {
        self.state
            .lock()
            .expect("transfer registry poisoned")
            .entries
            .get(id)
            .is_some_and(|entry| {
                entry.preparation.is_some()
                    && entry.task.phase == TransferPhase::Preparing
                    && !entry.task.cancellable
                    && !entry.cancel.load(Ordering::Acquire)
            })
    }

    pub fn request_preparation_cancel(&self, id: &str) -> Option<CanceledPreparation> {
        let mut state = self.state.lock().expect("transfer registry poisoned");
        let entry = state.entries.get_mut(id)?;
        let preparation = entry.preparation.clone()?;
        if entry.task.phase != TransferPhase::Preparing || !entry.task.cancellable {
            return None;
        }
        entry.cancel.store(true, Ordering::Release);
        entry.task.cancellable = false;
        let item_id = entry.task.item_id.clone();
        drop(state);
        self.emit(id, false);
        Some(CanceledPreparation {
            item_id,
            operation_order: preparation.operation_order,
            source_revision: preparation.source_revision,
        })
    }

    pub fn finish_preparation_cancel(&self, id: &str, error: Option<String>) {
        let mut state = self.state.lock().expect("transfer registry poisoned");
        let Some(entry) = state.entries.get_mut(id) else {
            return;
        };
        if entry.task.phase.terminal() {
            return;
        }
        let phase = if error.is_some() {
            TransferPhase::Failed
        } else {
            TransferPhase::Canceled
        };
        let bytes = entry.task.transferred_bytes;
        finish_entry(entry, phase, bytes, error);
        let key = TransferOperationKey::from_task(&entry.task);
        state.active_operations.remove(&key);
        drop(state);
        self.emit(id, false);
    }

    pub fn cancel(&self, id: &str) -> Option<TransferTask> {
        let mut state = self.state.lock().expect("transfer registry poisoned");
        let entry = state.entries.get_mut(id)?;
        if !entry.task.cancellable || entry.task.phase.terminal() {
            return None;
        }
        entry.cancel.store(true, Ordering::Release);
        let bytes = entry.task.transferred_bytes;
        finish_entry(entry, TransferPhase::Canceled, bytes, None);
        let task = entry.task.clone();
        let key = TransferOperationKey::from_task(&entry.task);
        state.active_operations.remove(&key);
        drop(state);
        self.emit(id, false);
        Some(task)
    }
}
