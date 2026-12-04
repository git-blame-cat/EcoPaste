//! Attachment I/O deadlines follow byte progress rather than total file duration.
use std::{
    future::Future,
    io::{BufReader, Read},
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::mpsc,
};

use ecopaste_core::settings::Language;

const STREAM_IO_BUFFER_SIZE: usize = 1024 * 1024;
const ENCRYPT_CHUNK_SIZE: usize = 64 * 1024;
const ENCRYPT_TAG_SIZE: usize = 16;

#[derive(Debug, Clone, Copy, Default)]
pub(crate) enum UploadPhase {
    #[default]
    OpenStream,
    SendRequest,
    WaitForReady,
    ReadFile,
    WriteData,
    Flush,
    WaitForConfirmation,
}

impl UploadPhase {
    fn key(self) -> ecopaste_core::i18n::sync::Key {
        use ecopaste_core::i18n::sync::Key;
        match self {
            Self::OpenStream => Key::OpenUpload,
            Self::SendRequest => Key::SendUploadRequest,
            Self::WaitForReady => Key::WaitForUpload,
            Self::ReadFile => Key::ReadUploadFile,
            Self::WriteData | Self::Flush => Key::WriteUpload,
            Self::WaitForConfirmation => Key::ConfirmUpload,
        }
    }
}

#[derive(Debug)]
struct UploadTimeout {
    phase: UploadPhase,
    language: Language,
}

impl std::fmt::Display for UploadTimeout {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(ecopaste_core::i18n::sync::label(
            self.language,
            self.phase.key(),
        ))
    }
}

impl std::error::Error for UploadTimeout {}

/// A local disk stall must not invalidate a healthy shared network connection.
pub(super) fn is_network_timeout(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<UploadTimeout>()
        .is_some_and(|timeout| !matches!(timeout.phase, UploadPhase::ReadFile))
}

/// Converts a raw multipart stream timeout into a localized network write-timeout error.
pub(super) fn map_write_timeout(error: anyhow::Error, language: Language) -> anyhow::Error {
    if error
        .chain()
        .any(|cause| cause.is::<tokio::time::error::Elapsed>())
    {
        return anyhow::Error::new(UploadTimeout {
            phase: UploadPhase::WriteData,
            language,
        });
    }
    error
}

/// Bounds one operation and retains its phase for connection recovery and user feedback.
pub(super) async fn timed<F, T, E>(
    duration: Duration,
    phase: UploadPhase,
    language: Language,
    operation: F,
) -> Result<T>
where
    F: Future<Output = std::result::Result<T, E>>,
    E: Into<anyhow::Error>,
{
    tokio::time::timeout(duration, operation)
        .await
        .map_err(|_| anyhow::Error::new(UploadTimeout { phase, language }))?
        .map_err(Into::into)
}

pub(super) struct UploadProgress {
    pub phase: UploadPhase,
    pub written_bytes: u64,
    pub report_transferred: bool,
    pub first_write_ms: Option<u128>,
    connection_id: usize,
    blob_ref: String,
    started_at: Instant,
    transfer: Option<super::progress::TransferHandle>,
}

pub(super) struct FileEncryptionSpec<'a> {
    pub expected_encrypted_size: u64,
    pub expected_blob_id: &'a str,
    pub key: [u8; 32],
    pub stream_nonce: &'a [u8],
    pub idle_timeout: Duration,
    pub language: Language,
}

impl UploadProgress {
    pub fn new(
        connection_id: usize,
        blob_ref: &str,
        transfer: Option<super::progress::TransferHandle>,
    ) -> Self {
        Self {
            phase: UploadPhase::OpenStream,
            written_bytes: 0,
            report_transferred: true,
            first_write_ms: None,
            connection_id,
            blob_ref: blob_ref.to_owned(),
            started_at: Instant::now(),
            transfer,
        }
    }

    pub fn canceled(&self) -> bool {
        self.transfer
            .as_ref()
            .is_some_and(super::progress::TransferHandle::canceled)
    }

    fn record_write(&mut self, size: usize) {
        if self.first_write_ms.is_none() {
            let elapsed = self.started_at.elapsed().as_millis();
            self.first_write_ms = Some(elapsed);
            log::info!(
                "sync blob first write: connectionId={} blobRef={} firstWriteMs={} atMs={}",
                self.connection_id,
                self.blob_ref,
                elapsed,
                chrono::Utc::now().timestamp_millis(),
            );
        }
        self.written_bytes += size as u64;
        if self.report_transferred {
            if let Some(transfer) = &self.transfer {
                transfer.transferred(self.written_bytes);
            }
        }
    }
}

/// Feeds the bounded multipart pipe; waiting for its consumer is not a network timeout.
pub(super) async fn copy<R, W>(
    reader: &mut R,
    writer: &mut W,
    idle_timeout: Duration,
    language: Language,
    progress: &mut UploadProgress,
) -> Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut buffer = vec![0_u8; STREAM_IO_BUFFER_SIZE];
    loop {
        if progress.canceled() {
            anyhow::bail!("transfer canceled");
        }
        progress.phase = UploadPhase::ReadFile;
        let read = timed(
            idle_timeout,
            UploadPhase::ReadFile,
            language,
            reader.read(&mut buffer),
        )
        .await?;
        if read == 0 {
            break;
        }
        progress.phase = UploadPhase::WriteData;
        let mut remaining = &buffer[..read];
        while !remaining.is_empty() {
            if progress.canceled() {
                anyhow::bail!("transfer canceled");
            }
            let written = writer.write(remaining).await?;
            if written == 0 {
                return Err(std::io::Error::from(std::io::ErrorKind::WriteZero).into());
            }
            progress.record_write(written);
            remaining = &remaining[written..];
        }
    }
    progress.phase = UploadPhase::Flush;
    writer.flush().await?;
    Ok(())
}

/// Reads plaintext once on a dedicated blocking pipeline, encrypts in large batches, and feeds `writer`.
pub(super) async fn encrypt_file<W>(
    source: &Path,
    writer: &mut W,
    spec: FileEncryptionSpec<'_>,
    progress: &mut UploadProgress,
) -> Result<String>
where
    W: AsyncWrite + Unpin,
{
    let source = source.to_path_buf();
    progress.phase = UploadPhase::ReadFile;
    let (file, original_size) = timed(
        spec.idle_timeout,
        UploadPhase::ReadFile,
        spec.language,
        async move {
            tokio::task::spawn_blocking(move || -> Result<(std::fs::File, u64)> {
                let file = std::fs::File::open(&source)?;
                let original_size = file.metadata()?.len();
                Ok((file, original_size))
            })
            .await
            .context("open upload source task failed")?
        },
    )
    .await?;
    encrypt_std_file(file, original_size, writer, spec, progress).await
}

/// Encrypts an already-open native or Android SAF file descriptor off the async worker threads.
pub(super) async fn encrypt_std_file<W>(
    file: std::fs::File,
    original_size: u64,
    writer: &mut W,
    spec: FileEncryptionSpec<'_>,
    progress: &mut UploadProgress,
) -> Result<String>
where
    W: AsyncWrite + Unpin,
{
    let FileEncryptionSpec {
        expected_encrypted_size,
        expected_blob_id,
        key,
        stream_nonce,
        idle_timeout,
        language,
    } = spec;
    if super::crypto::encrypted_blob_size(original_size)? != expected_encrypted_size {
        anyhow::bail!("sync source size changed before upload");
    }

    let (tx, mut rx) = mpsc::channel::<Vec<u8>>(4);
    let cancel_flag = Arc::new(AtomicBool::new(progress.canceled()));
    let worker_cancel = cancel_flag.clone();
    let stream_nonce = stream_nonce.to_vec();
    let expected_blob_id = expected_blob_id.to_owned();
    let producer = tokio::task::spawn_blocking(move || -> Result<String> {
        let mut reader = BufReader::with_capacity(STREAM_IO_BUFFER_SIZE, file);
        let mut encryptor =
            super::crypto::BlobStreamEncryptor::new(&key, &stream_nonce, original_size)?;
        let mut batch = Vec::with_capacity(STREAM_IO_BUFFER_SIZE + ENCRYPT_CHUNK_SIZE);
        batch.extend_from_slice(&encryptor.header());

        let mut remaining = original_size;
        let mut chunk = Vec::with_capacity(ENCRYPT_CHUNK_SIZE + ENCRYPT_TAG_SIZE);
        loop {
            if worker_cancel.load(Ordering::Acquire) {
                anyhow::bail!("transfer canceled");
            }
            let length = if original_size == 0 {
                0
            } else {
                usize::try_from(remaining.min(ENCRYPT_CHUNK_SIZE as u64))
                    .unwrap_or(ENCRYPT_CHUNK_SIZE)
            };
            chunk.resize(length, 0);
            if length > 0 {
                reader.read_exact(&mut chunk)?;
            }
            encryptor.encrypt_next_in_place(&mut chunk)?;
            batch.extend_from_slice(&chunk);
            remaining = remaining.saturating_sub(length as u64);
            let is_last = original_size == 0 || remaining == 0;
            if is_last || batch.len() >= STREAM_IO_BUFFER_SIZE {
                let outgoing = std::mem::replace(
                    &mut batch,
                    if is_last {
                        Vec::new()
                    } else {
                        Vec::with_capacity(STREAM_IO_BUFFER_SIZE + ENCRYPT_CHUNK_SIZE)
                    },
                );
                if tx.blocking_send(outgoing).is_err() {
                    anyhow::bail!("transfer canceled");
                }
            }
            if is_last {
                break;
            }
        }
        let mut trailing = [0_u8; 1];
        if reader.read(&mut trailing)? != 0 {
            anyhow::bail!("sync source size changed before upload");
        }
        encryptor.finish(&key, &expected_blob_id)
    });

    let mut write_result = Ok(());
    loop {
        if progress.canceled() {
            cancel_flag.store(true, Ordering::Release);
            write_result = Err(anyhow::anyhow!("transfer canceled"));
            break;
        }
        progress.phase = UploadPhase::ReadFile;
        let next = match tokio::time::timeout(idle_timeout, rx.recv()).await {
            Ok(Some(batch)) => batch,
            Ok(None) => break,
            Err(_) => {
                cancel_flag.store(true, Ordering::Release);
                write_result = Err(anyhow::Error::new(UploadTimeout {
                    phase: UploadPhase::ReadFile,
                    language,
                }));
                break;
            }
        };
        progress.phase = UploadPhase::WriteData;
        if let Err(error) = write_encrypted_chunk(writer, &next, progress).await {
            cancel_flag.store(true, Ordering::Release);
            write_result = Err(error);
            break;
        }
    }
    drop(rx);
    let producer_result = producer.await.context("file encryption task failed")?;
    write_result?;
    let plaintext_hash = producer_result?;
    progress.phase = UploadPhase::Flush;
    writer.flush().await?;
    if progress.written_bytes != expected_encrypted_size {
        anyhow::bail!("encrypted sync blob size mismatch");
    }
    Ok(plaintext_hash)
}

async fn write_encrypted_chunk<W>(
    writer: &mut W,
    mut bytes: &[u8],
    progress: &mut UploadProgress,
) -> Result<()>
where
    W: AsyncWrite + Unpin,
{
    progress.phase = UploadPhase::WriteData;
    while !bytes.is_empty() {
        if progress.canceled() {
            anyhow::bail!("transfer canceled");
        }
        let written = writer.write(bytes).await?;
        if written == 0 {
            return Err(std::io::Error::from(std::io::ErrorKind::WriteZero).into());
        }
        progress.record_write(written);
        bytes = &bytes[written..];
    }
    Ok(())
}
