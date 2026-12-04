mod download;
mod upload;

pub(super) use download::*;
pub(super) use upload::*;

use super::*;

#[derive(Default)]
pub(super) struct BlobUploadTimings {
    pub(super) open: Duration,
    pub(super) write: Duration,
    pub(super) response: Duration,
    pub(super) transfer: Duration,
    pub(super) confirmation: Duration,
    pub(super) total: Duration,
}

#[derive(Clone, Copy)]
pub(super) enum BlobUploadOutcome {
    AlreadyAvailable,
    Uploaded,
}

#[derive(Clone, Copy)]
pub(super) struct BlobDownloadProgress<'a> {
    pub(super) completed_bytes: u64,
    pub(super) handle: &'a crate::progress::TransferHandle,
    pub(super) transferred: &'a AtomicU64,
}

impl BlobDownloadProgress<'_> {
    pub(super) fn canceled(self) -> bool {
        self.handle.canceled()
    }

    pub(super) fn transferred(self, current_bytes: u64) {
        let total = self.completed_bytes.saturating_add(current_bytes);
        self.transferred.store(total, Ordering::Release);
        self.handle.transferred(total);
    }
}

#[derive(Clone, Copy)]
pub(super) enum BlobUploadKind {
    Content,
    SourceIcon,
}

impl BlobUploadKind {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Content => "content",
            Self::SourceIcon => "source-icon",
        }
    }
}

pub(super) const BLOB_PRIORITY_REALTIME: i32 = -1;
pub(super) const BLOB_PRIORITY_BACKFILL: i32 = -10;
pub(super) const BLOB_PRIORITY_SOURCE_ICON: i32 = -20;

#[derive(Clone)]
pub(super) struct BlobUploadOptions {
    pub(super) kind: BlobUploadKind,
    pub(super) file_content: bool,
    pub(super) is_cloud: bool,
    pub(super) language: Language,
    pub(super) stream_priority: i32,
    pub(super) started: Option<mpsc::UnboundedSender<String>>,
    pub(super) transfer: Option<crate::progress::TransferHandle>,
}

pub(super) fn blob_log_ref(blob_id: &str) -> &str {
    blob_id.get(..12).unwrap_or(blob_id)
}

pub(super) fn is_remote_blob_unavailable_error(code: ErrorCode, message: &str) -> bool {
    code == ErrorCode::NotFound
        || (message.contains("blob") && message.contains("unavailable"))
        || message.contains("sync source content changed before upload")
}

pub(super) struct TemporaryBlobCleanup {
    pub(super) path: PathBuf,
    pub(super) armed: bool,
}

#[cfg(not(target_os = "android"))]
pub(super) struct TemporaryDirectoryCleanup {
    pub(super) path: PathBuf,
    pub(super) armed: bool,
}

impl Drop for TemporaryBlobCleanup {
    fn drop(&mut self) {
        if self.armed {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

#[cfg(not(target_os = "android"))]
impl Drop for TemporaryDirectoryCleanup {
    fn drop(&mut self) {
        if self.armed {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

/// Keeps optional source-icon uploads on a single low-priority slot isolated from content images.
pub(super) fn source_icon_limits(connection: &Connection) -> Arc<Semaphore> {
    static LIMITS: std::sync::OnceLock<StdMutex<HashMap<usize, Weak<Semaphore>>>> =
        std::sync::OnceLock::new();
    let mut limits = LIMITS
        .get_or_init(StdMutex::default)
        .lock()
        .expect("source icon limits poisoned");
    limits.retain(|_, value| value.strong_count() > 0);
    let entry = limits.entry(connection.stable_id()).or_default();
    if let Some(existing) = entry.upgrade() {
        return existing;
    }
    let value = Arc::new(Semaphore::new(1));
    *entry = Arc::downgrade(&value);
    value
}

/// Shares attachment limits across automatic and manual transfers on the same connection.
pub(super) fn attachment_limits(connection: &Connection) -> Arc<TransferLimits> {
    static LIMITS: std::sync::OnceLock<StdMutex<HashMap<usize, Weak<TransferLimits>>>> =
        std::sync::OnceLock::new();
    let mut limits = LIMITS
        .get_or_init(StdMutex::default)
        .lock()
        .expect("transfer limits poisoned");
    limits.retain(|_, value| value.strong_count() > 0);
    let entry = limits.entry(connection.stable_id()).or_default();
    if let Some(existing) = entry.upgrade() {
        return existing;
    }
    let value = Arc::new(TransferLimits::default());
    *entry = Arc::downgrade(&value);
    value
}

/// Cancels all part streams even while network I/O is waiting for a response.
pub(super) async fn cancelable_transfer<F, T>(work: F, canceled: impl Fn() -> bool) -> Result<T>
where
    F: std::future::Future<Output = Result<T>>,
{
    tokio::pin!(work);
    loop {
        tokio::select! {
            result = &mut work => return result,
            _ = tokio::time::sleep(Duration::from_millis(100)) => {
                if canceled() { bail!("transfer canceled"); }
            }
        }
    }
}
