mod handle;
mod registry;
mod updates;

pub(super) use handle::TransferHandle;
pub(super) use registry::TransferRegistry;
pub use registry::{TRANSFER_REMOVED_EVENT, TRANSFER_UPDATED_EVENT};

use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, AtomicU64},
        Arc,
    },
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

pub(super) const EMIT_INTERVAL: Duration = Duration::from_millis(120);
pub(super) const SPEED_SAMPLE_INTERVAL: Duration = Duration::from_millis(500);
pub(super) const FINISHED_TASK_RETENTION: Duration = Duration::from_secs(24 * 60 * 60);
pub(super) const MAX_FINISHED_TASKS: usize = 50;
pub(super) const LOCAL_IMPORT_TARGET: &str = "import";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TransferDirection {
    Upload,
    Download,
    Serve,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TransferRoute {
    Lan,
    Cloud,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TransferPhase {
    Queued,
    Preparing,
    Connecting,
    Transferring,
    Confirming,
    Available,
    Completed,
    Failed,
    Canceled,
}

impl TransferPhase {
    pub(super) fn terminal(self) -> bool {
        matches!(
            self,
            Self::Available | Self::Completed | Self::Failed | Self::Canceled
        )
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferTask {
    pub id: String,
    pub revision: u64,
    pub started_at_ms: i64,
    pub operation_id: String,
    pub item_id: String,
    pub direction: TransferDirection,
    pub route: TransferRoute,
    pub target: String,
    pub file_name: Option<String>,
    pub phase: TransferPhase,
    pub transferred_bytes: u64,
    pub total_bytes: u64,
    pub speed_bytes_per_second: u64,
    pub elapsed_ms: u64,
    pub eta_seconds: Option<u64>,
    pub error: Option<String>,
    pub cancellable: bool,
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct TransferOperationKey {
    pub operation_id: String,
    pub direction: TransferDirection,
    pub route: TransferRoute,
    pub target: String,
}

impl TransferOperationKey {
    pub(super) fn from_task(task: &TransferTask) -> Self {
        Self {
            operation_id: task.operation_id.clone(),
            direction: task.direction,
            route: task.route,
            target: task.target.clone(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TransferPersistence {
    Durable,
    Transient,
}

pub(super) struct TransferEntry {
    pub task: TransferTask,
    pub preparation: Option<PreparationContext>,
    pub persistence: TransferPersistence,
    pub cancel: Arc<AtomicBool>,
    pub active_components: u32,
    pub completed_bytes: u64,
    pub skipped_bytes: u64,
    pub started_at: Instant,
    pub finished_at: Option<Instant>,
    pub last_sample_at: Instant,
    pub last_sample_bytes: u64,
    pub last_emit_at: Instant,
}

#[derive(Clone)]
pub(super) struct PreparationContext {
    pub operation_order: i64,
    pub source_revision: String,
}

#[derive(Default)]
pub(super) struct ComponentProgress {
    pub reported_bytes: AtomicU64,
    pub terminal: AtomicBool,
}

pub(crate) struct CanceledPreparation {
    pub item_id: String,
    pub operation_order: i64,
    pub source_revision: String,
}

#[derive(Default)]
pub(super) struct RegistryState {
    pub entries: HashMap<String, TransferEntry>,
    pub active_operations: HashMap<TransferOperationKey, String>,
    pub next_revision: u64,
}
