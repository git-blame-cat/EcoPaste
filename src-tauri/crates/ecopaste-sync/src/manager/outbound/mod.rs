mod sender;
mod snapshot;
mod staging;

use super::*;

/// Reserve headroom for CBOR envelope fields, device metadata, and small control-frame overhead.
pub(super) const MAX_SNAPSHOT_FRAME_OVERHEAD_BYTES: usize = 64 * 1024;

/// Returns the exact CBOR byte length of a `Vec<u8>` field encoded as a CBOR array of integers
/// (matching `SyncItemWrite::{nonce, ciphertext}` without `minicbor::bytes`).
fn cbor_u8_array_len(bytes: &[u8]) -> usize {
    let body: usize = bytes.iter().map(|&b| if b <= 23 { 1 } else { 2 }).sum();
    body.saturating_add(5)
}

/// Rejects snapshots whose encoded `SyncItemWrite` cannot fit inside one protocol control frame.
pub(super) fn ensure_snapshot_fits_frame(
    nonce: &[u8],
    ciphertext: &[u8],
    blob_count: usize,
) -> std::result::Result<(), String> {
    let estimated = cbor_u8_array_len(nonce)
        .saturating_add(cbor_u8_array_len(ciphertext))
        .saturating_add(blob_count.saturating_mul(80))
        .saturating_add(MAX_SNAPSHOT_FRAME_OVERHEAD_BYTES);
    if estimated > MAX_FRAME_BYTES {
        return Err(FrameError::TooLarge {
            actual: estimated,
            maximum: MAX_FRAME_BYTES,
        }
        .to_string());
    }
    Ok(())
}

pub(super) fn is_missing_local_source_error(error: &anyhow::Error) -> bool {
    if error.chain().any(|cause| {
        cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound)
            || cause
                .downcast_ref::<walkdir::Error>()
                .and_then(|walk| walk.io_error())
                .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound)
    }) {
        return true;
    }
    let message = error.to_string().to_ascii_lowercase();
    message.contains("does not exist")
        || message.contains("no such file")
        || message.contains("cannot find the path")
        || message.contains("系统找不到")
        || message.contains("不存在")
        || message.contains("没有可同步的文件")
}

#[derive(Clone)]
pub(super) enum FileUploadLocation {
    Path(PathBuf),
    #[cfg(target_os = "android")]
    AndroidUri(String),
}

#[derive(Clone)]
pub(super) struct FileUploadSource {
    pub(super) location: FileUploadLocation,
    pub(super) name: String,
    pub(super) is_directory: bool,
    #[cfg(target_os = "android")]
    pub(super) expected_size: Option<u64>,
}

impl FileUploadSource {
    pub(super) fn locator(&self) -> String {
        match &self.location {
            FileUploadLocation::Path(path) => path.to_string_lossy().into_owned(),
            #[cfg(target_os = "android")]
            FileUploadLocation::AndroidUri(uri) => uri.clone(),
        }
    }

    pub(super) fn path(&self) -> Option<&Path> {
        match &self.location {
            FileUploadLocation::Path(path) => Some(path),
            #[cfg(target_os = "android")]
            FileUploadLocation::AndroidUri(_) => None,
        }
    }
}

impl SyncManager {
    pub(super) async fn resolve_materialization_scope(
        &self,
        cycle: Option<&SyncCycleContext>,
    ) -> Option<(SyncSettings, SqlitePool, String, GroupSecrets)> {
        let settings = cycle
            .map(|cycle| cycle.settings.clone())
            .unwrap_or_else(|| self.host.sync_settings());
        if !settings.enabled {
            return None;
        }
        let pool = if let Some(cycle) = cycle {
            cycle.pool.clone()
        } else {
            self.pool().await
        };
        let (device_id, group) = if let Some(cycle) = cycle {
            (cycle.device_id.clone(), cycle.group.clone())
        } else {
            let identity = self.identity.snapshot();
            let group = identity.group?;
            (identity.device_id, group)
        };
        Some((settings, pool, device_id, group))
    }
}
