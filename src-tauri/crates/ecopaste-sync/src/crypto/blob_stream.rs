use std::{
    fs::{self, File},
    io::{BufReader, BufWriter, Read, Write},
    path::Path,
    time::Duration,
};

use anyhow::{bail, Context, Result};
use chacha20poly1305::{
    aead::{
        stream::{DecryptorBE32, EncryptorBE32},
        KeyInit,
    },
    XChaCha20Poly1305,
};
use rand::RngCore;
use tokio::io::{
    AsyncRead as TokioAsyncRead, AsyncReadExt as TokioAsyncReadExt, AsyncWrite as TokioAsyncWrite,
    AsyncWriteExt as TokioAsyncWriteExt,
};

use super::{
    blob_path, blob_stream_nonce, hash_file, DecryptedBlobStream, FingerprintedBlob,
    TemporaryFileCleanup, BLOB_MAGIC, CHUNK_SIZE, STREAM_BLOB_ID_DOMAIN, STREAM_NONCE_DOMAIN,
    STREAM_NONCE_LEN, STREAM_WRITE_BUFFER_SIZE, TAG_SIZE,
};
use crate::{activity::SyncActivityGuard, model::StoredBlob};

/// Incremental file encryptor used by direct uploads without a staged ciphertext file.
pub struct BlobStreamEncryptor {
    encryptor: Option<EncryptorBE32<XChaCha20Poly1305>>,
    remaining: u64,
    plaintext_hasher: blake3::Hasher,
    stream_nonce: [u8; STREAM_NONCE_LEN],
}

impl BlobStreamEncryptor {
    pub fn new(key: &[u8; 32], stream_nonce: &[u8], original_size: u64) -> Result<Self> {
        let stream_nonce: [u8; STREAM_NONCE_LEN] = stream_nonce
            .try_into()
            .map_err(|_| anyhow::anyhow!("invalid sync stream nonce"))?;
        let cipher =
            XChaCha20Poly1305::new_from_slice(key).context("failed to initialize blob cipher")?;
        Ok(Self {
            encryptor: Some(EncryptorBE32::from_aead(
                cipher,
                stream_nonce.as_slice().into(),
            )),
            remaining: original_size,
            plaintext_hasher: blake3::Hasher::new(),
            stream_nonce,
        })
    }

    pub fn header(&self) -> Vec<u8> {
        let mut header = Vec::with_capacity(BLOB_MAGIC.len() + STREAM_NONCE_LEN);
        header.extend_from_slice(BLOB_MAGIC);
        header.extend_from_slice(&self.stream_nonce);
        header
    }

    /// Encrypts one chunk in place, appending the Poly1305 tag to avoid per-chunk allocations.
    pub fn encrypt_next_in_place(&mut self, buffer: &mut Vec<u8>) -> Result<()> {
        let expected = if self.remaining == 0 {
            0
        } else {
            usize::try_from(self.remaining.min(CHUNK_SIZE as u64)).unwrap_or(CHUNK_SIZE)
        };
        if buffer.len() != expected {
            bail!("sync source size changed during upload");
        }
        self.plaintext_hasher.update(buffer);
        self.remaining = self.remaining.saturating_sub(buffer.len() as u64);
        if self.remaining == 0 {
            self.encryptor
                .take()
                .context("stream encryptor already finalized")?
                .encrypt_last_in_place(&[], buffer)
                .map_err(|_| anyhow::anyhow!("failed to encrypt final blob chunk"))
        } else {
            self.encryptor
                .as_mut()
                .context("stream encryptor already finalized")?
                .encrypt_next_in_place(&[], buffer)
                .map_err(|_| anyhow::anyhow!("failed to encrypt blob chunk"))
        }
    }

    pub fn finish(self, key: &[u8; 32], expected_blob_id: &str) -> Result<String> {
        if self.remaining != 0 || self.encryptor.is_some() {
            bail!("sync source ended before the expected size");
        }
        let plaintext_hash = self.plaintext_hasher.finalize().to_hex().to_string();
        let actual_blob_id = stream_blob_id(key, &self.stream_nonce, &plaintext_hash)?;
        if actual_blob_id != expected_blob_id {
            bail!("sync source content changed before upload");
        }
        Ok(plaintext_hash)
    }
}

/// Derives a group-keyed deterministic stream nonce so identical files share one `blob_id`
/// across all devices in the same sync group while remaining opaque to the Hub.
pub fn derive_stream_nonce(key: &[u8; 32], plaintext_hash: &str) -> Result<Vec<u8>> {
    if plaintext_hash.len() != 64 || !plaintext_hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        bail!("invalid streaming plaintext hash");
    }
    let mut hasher = blake3::Hasher::new_keyed(key);
    hasher.update(STREAM_NONCE_DOMAIN);
    hasher.update(plaintext_hash.as_bytes());
    let digest = hasher.finalize();
    Ok(digest.as_bytes()[..STREAM_NONCE_LEN].to_vec())
}

/// Commits a random stream nonce and plaintext digest without exposing either to the Hub.
pub fn stream_blob_id(key: &[u8; 32], stream_nonce: &[u8], plaintext_hash: &str) -> Result<String> {
    if stream_nonce.len() != STREAM_NONCE_LEN
        || plaintext_hash.len() != 64
        || !plaintext_hash.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        bail!("invalid streaming blob identity");
    }
    let mut hasher = blake3::Hasher::new_keyed(key);
    hasher.update(STREAM_BLOB_ID_DOMAIN);
    hasher.update(stream_nonce);
    hasher.update(plaintext_hash.as_bytes());
    Ok(hasher.finalize().to_hex().to_string())
}

pub fn encrypted_blob_size(original_size: u64) -> Result<u64> {
    let chunks = if original_size == 0 {
        1
    } else {
        original_size.div_ceil(CHUNK_SIZE as u64)
    };
    original_size
        .checked_add((BLOB_MAGIC.len() + STREAM_NONCE_LEN) as u64)
        .and_then(|size| size.checked_add(chunks.saturating_mul(TAG_SIZE as u64)))
        .context("encrypted blob size overflow")
}

/// Reverses the monotonic streaming-size formula without relying on provider file metadata.
#[cfg(target_os = "android")]
pub fn original_blob_size(encrypted_size: u64) -> Result<u64> {
    let mut low = 0_u64;
    let mut high = encrypted_size;
    while low <= high {
        let middle = low + (high - low) / 2;
        match encrypted_blob_size(middle)?.cmp(&encrypted_size) {
            std::cmp::Ordering::Equal => return Ok(middle),
            std::cmp::Ordering::Less => low = middle.saturating_add(1),
            std::cmp::Ordering::Greater => {
                let Some(next) = middle.checked_sub(1) else {
                    break;
                };
                high = next;
            }
        }
    }
    bail!("invalid encrypted blob size")
}

pub fn verify_stream_blob_id(
    key: &[u8; 32],
    encrypted_path: &Path,
    plaintext_hash: &str,
    expected_blob_id: &str,
) -> Result<()> {
    let nonce = blob_stream_nonce(encrypted_path)?;
    if stream_blob_id(key, &nonce, plaintext_hash)? != expected_blob_id {
        bail!("streaming blob identity mismatch");
    }
    Ok(())
}

/// Encrypts a file in fixed-size authenticated chunks, keeping memory bounded for large files.
pub fn encrypt_blob(source: &Path, blob_root: &Path, key: &[u8; 32]) -> Result<StoredBlob> {
    Ok(encrypt_blob_with_fingerprint(source, blob_root, key)?.blob)
}

/// Encrypts once and returns the plaintext hash calculated from the same read buffer.
pub fn encrypt_blob_with_fingerprint(
    source: &Path,
    blob_root: &Path,
    key: &[u8; 32],
) -> Result<FingerprintedBlob> {
    let mut stream_nonce = [0_u8; STREAM_NONCE_LEN];
    rand::rngs::OsRng.fill_bytes(&mut stream_nonce);
    encrypt_blob_with_nonce(source, blob_root, key, stream_nonce, || false)
}

/// Encrypts staged content while checking whether its enclosing transfer was canceled.
pub fn encrypt_blob_with_cancel(
    source: &Path,
    blob_root: &Path,
    key: &[u8; 32],
    canceled: impl FnMut() -> bool,
) -> Result<StoredBlob> {
    let mut stream_nonce = [0_u8; STREAM_NONCE_LEN];
    rand::rngs::OsRng.fill_bytes(&mut stream_nonce);
    Ok(encrypt_blob_with_nonce(source, blob_root, key, stream_nonce, canceled)?.blob)
}

/// Recreates a staged ciphertext from its original source and previously persisted nonce.
pub fn encrypt_blob_with_stream_nonce(
    source: &Path,
    blob_root: &Path,
    key: &[u8; 32],
    stream_nonce: &[u8],
) -> Result<StoredBlob> {
    let stream_nonce: [u8; STREAM_NONCE_LEN] = stream_nonce
        .try_into()
        .map_err(|_| anyhow::anyhow!("invalid sync stream nonce"))?;
    Ok(encrypt_blob_with_nonce(source, blob_root, key, stream_nonce, || false)?.blob)
}

/// Encrypts a small content-addressed asset deterministically inside one sync space.
/// The nonce is reused only for the same plaintext hash, so equality is intentionally
/// visible within that space while ciphertext remains unlinkable across spaces.
pub fn encrypt_stable_blob(
    source: &Path,
    blob_root: &Path,
    key: &[u8; 32],
    plaintext_hash: &str,
) -> Result<StoredBlob> {
    if plaintext_hash.len() != 64
        || !plaintext_hash.bytes().all(|byte| byte.is_ascii_hexdigit())
        || hash_file(source)? != plaintext_hash
    {
        bail!("source app icon hash mismatch");
    }
    let mut nonce_input = Vec::with_capacity(32 + plaintext_hash.len());
    nonce_input.extend_from_slice(b"ecopaste/source-icon/v1\0");
    nonce_input.extend_from_slice(plaintext_hash.as_bytes());
    let digest = blake3::keyed_hash(key, &nonce_input);
    let mut stream_nonce = [0_u8; STREAM_NONCE_LEN];
    stream_nonce.copy_from_slice(&digest.as_bytes()[..STREAM_NONCE_LEN]);
    Ok(encrypt_blob_with_nonce(source, blob_root, key, stream_nonce, || false)?.blob)
}

fn encrypt_blob_with_nonce(
    source: &Path,
    blob_root: &Path,
    key: &[u8; 32],
    stream_nonce: [u8; STREAM_NONCE_LEN],
    mut canceled: impl FnMut() -> bool,
) -> Result<FingerprintedBlob> {
    let _sync_activity = SyncActivityGuard::acquire();
    let source_size = source
        .metadata()
        .with_context(|| format!("failed to stat sync source {source:?}"))?
        .len();
    fs::create_dir_all(blob_root)
        .with_context(|| format!("failed to create sync blob root {blob_root:?}"))?;
    let temporary = blob_root.join(format!("{}.part", uuid::Uuid::new_v4()));
    let mut temporary_cleanup = TemporaryFileCleanup::new(temporary.clone());
    let input =
        File::open(source).with_context(|| format!("failed to open sync source {source:?}"))?;
    let output = File::create(&temporary)
        .with_context(|| format!("failed to create encrypted sync blob {temporary:?}"))?;
    let mut reader = BufReader::new(input);
    let mut writer = BufWriter::new(output);
    let mut ciphertext_hasher = blake3::Hasher::new();
    writer.write_all(BLOB_MAGIC)?;
    ciphertext_hasher.update(BLOB_MAGIC);
    writer.write_all(&stream_nonce)?;
    ciphertext_hasher.update(&stream_nonce);

    let cipher =
        XChaCha20Poly1305::new_from_slice(key).context("failed to initialize blob cipher")?;
    let mut encryptor = Some(EncryptorBE32::from_aead(
        cipher,
        stream_nonce.as_slice().into(),
    ));
    let mut remaining = source_size;
    let mut buffer = vec![0_u8; CHUNK_SIZE];
    let mut plaintext_hasher = blake3::Hasher::new();
    if canceled() {
        bail!("transfer canceled");
    }
    if remaining == 0 {
        let ciphertext = encryptor
            .take()
            .expect("stream encryptor available")
            .encrypt_last(&[][..])
            .map_err(|_| anyhow::anyhow!("failed to encrypt empty blob"))?;
        writer.write_all(&ciphertext)?;
        ciphertext_hasher.update(&ciphertext);
    } else {
        while remaining > 0 {
            if canceled() {
                bail!("transfer canceled");
            }
            let length = usize::try_from(remaining.min(CHUNK_SIZE as u64)).unwrap_or(CHUNK_SIZE);
            reader.read_exact(&mut buffer[..length])?;
            plaintext_hasher.update(&buffer[..length]);
            remaining -= length as u64;
            let ciphertext = if remaining == 0 {
                encryptor
                    .take()
                    .expect("stream encryptor available")
                    .encrypt_last(&buffer[..length])
                    .map_err(|_| anyhow::anyhow!("failed to encrypt final blob chunk"))?
            } else {
                encryptor
                    .as_mut()
                    .expect("stream encryptor available")
                    .encrypt_next(&buffer[..length])
                    .map_err(|_| anyhow::anyhow!("failed to encrypt blob chunk"))?
            };
            writer.write_all(&ciphertext)?;
            ciphertext_hasher.update(&ciphertext);
        }
    }
    if canceled() {
        bail!("transfer canceled");
    }
    writer.flush()?;
    drop(writer);

    let blob_id = ciphertext_hasher.finalize().to_hex().to_string();
    let destination = blob_path(blob_root, &blob_id)?;
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)?;
    }
    if destination.exists() {
        fs::remove_file(&temporary)?;
    } else {
        fs::rename(&temporary, &destination)?;
    }
    temporary_cleanup.disarm();
    let encrypted_size = destination.metadata()?.len();
    Ok(FingerprintedBlob {
        blob: StoredBlob {
            blob_id,
            encrypted_path: destination.to_string_lossy().into_owned(),
            size: encrypted_size,
            source_path: None,
            source_is_directory: false,
            stream_nonce: Some(stream_nonce.to_vec()),
        },
    })
}

/// Decrypts a blob to an atomic temporary file and verifies every STREAM chunk tag.
pub fn decrypt_blob(
    encrypted: &Path,
    destination: &Path,
    original_size: u64,
    key: &[u8; 32],
) -> Result<()> {
    let _sync_activity = SyncActivityGuard::acquire();
    decrypt_blob_with_fingerprint(encrypted, destination, original_size, key).map(|_| ())
}

/// Decrypts once and returns the plaintext hash calculated from the authenticated chunks.
pub fn decrypt_blob_with_fingerprint(
    encrypted: &Path,
    destination: &Path,
    original_size: u64,
    key: &[u8; 32],
) -> Result<String> {
    let input = File::open(encrypted)
        .with_context(|| format!("failed to open encrypted sync blob {encrypted:?}"))?;
    let mut reader = BufReader::new(input);
    let mut magic = [0_u8; BLOB_MAGIC.len()];
    reader.read_exact(&mut magic)?;
    if &magic != BLOB_MAGIC {
        bail!("invalid encrypted sync blob");
    }
    let mut stream_nonce = [0_u8; STREAM_NONCE_LEN];
    reader.read_exact(&mut stream_nonce)?;
    let cipher =
        XChaCha20Poly1305::new_from_slice(key).context("failed to initialize blob cipher")?;
    let mut decryptor = Some(DecryptorBE32::from_aead(
        cipher,
        stream_nonce.as_slice().into(),
    ));

    let parent = destination
        .parent()
        .context("sync file destination has no parent")?;
    fs::create_dir_all(parent)?;
    let temporary = destination.with_extension(format!("part-{}", uuid::Uuid::new_v4()));
    let mut temporary_cleanup = TemporaryFileCleanup::new(temporary.clone());
    let output = File::create(&temporary)?;
    let mut writer = BufWriter::new(output);
    let mut remaining = original_size;
    let mut buffer = vec![0_u8; CHUNK_SIZE + TAG_SIZE];
    let mut plaintext_hasher = blake3::Hasher::new();
    if remaining == 0 {
        reader.read_exact(&mut buffer[..TAG_SIZE])?;
        let plaintext = decryptor
            .take()
            .expect("stream decryptor available")
            .decrypt_last(&buffer[..TAG_SIZE])
            .map_err(|_| anyhow::anyhow!("empty sync blob authentication failed"))?;
        plaintext_hasher.update(&plaintext);
        writer.write_all(&plaintext)?;
    } else {
        while remaining > 0 {
            let plaintext_length =
                usize::try_from(remaining.min(CHUNK_SIZE as u64)).unwrap_or(CHUNK_SIZE);
            let encrypted_length = plaintext_length + TAG_SIZE;
            reader.read_exact(&mut buffer[..encrypted_length])?;
            remaining -= plaintext_length as u64;
            let plaintext = if remaining == 0 {
                decryptor
                    .take()
                    .expect("stream decryptor available")
                    .decrypt_last(&buffer[..encrypted_length])
                    .map_err(|_| anyhow::anyhow!("final sync blob authentication failed"))?
            } else {
                decryptor
                    .as_mut()
                    .expect("stream decryptor available")
                    .decrypt_next(&buffer[..encrypted_length])
                    .map_err(|_| anyhow::anyhow!("sync blob authentication failed"))?
            };
            plaintext_hasher.update(&plaintext);
            writer.write_all(&plaintext)?;
        }
    }
    writer.flush()?;
    drop(writer);
    if reader.read(&mut [0_u8; 1])? != 0 {
        bail!("encrypted sync blob has trailing data");
    }
    if destination.exists() {
        fs::remove_file(destination)?;
    }
    fs::rename(temporary, destination)?;
    temporary_cleanup.disarm();
    Ok(plaintext_hasher.finalize().to_hex().to_string())
}

/// Immutable authenticated-stream contract shared by desktop and Android destinations.
pub struct BlobStreamSpec<'a> {
    pub original_size: u64,
    pub encrypted_size: u64,
    pub expected_hash: &'a str,
    pub stream_commitment: bool,
    pub key: &'a [u8; 32],
    pub write_timeout: Duration,
}

/// Decrypts the ordered multipart output; its producer owns network timeouts and cancellation.
pub async fn decrypt_blob_stream<R, W, F, C>(
    reader: &mut R,
    writer: &mut W,
    spec: BlobStreamSpec<'_>,
    mut on_progress: F,
    canceled: C,
) -> Result<DecryptedBlobStream>
where
    R: TokioAsyncRead + Unpin,
    W: TokioAsyncWrite + Unpin,
    F: FnMut(u64),
    C: Fn() -> bool,
{
    let _sync_activity = SyncActivityGuard::acquire();
    let BlobStreamSpec {
        original_size,
        encrypted_size,
        expected_hash,
        stream_commitment,
        key,
        write_timeout,
    } = spec;
    let header_size = (BLOB_MAGIC.len() + STREAM_NONCE_LEN) as u64;
    if encrypted_size < header_size.saturating_add(TAG_SIZE as u64) {
        bail!("invalid encrypted sync blob size");
    }

    let mut ciphertext_hasher = (!stream_commitment).then(blake3::Hasher::new);
    let mut magic = [0_u8; BLOB_MAGIC.len()];
    TokioAsyncReadExt::read_exact(reader, &mut magic).await?;
    if &magic != BLOB_MAGIC {
        bail!("invalid encrypted sync blob");
    }
    if let Some(hasher) = &mut ciphertext_hasher {
        hasher.update(&magic);
    }
    let mut stream_nonce = [0_u8; STREAM_NONCE_LEN];
    TokioAsyncReadExt::read_exact(reader, &mut stream_nonce).await?;
    if let Some(hasher) = &mut ciphertext_hasher {
        hasher.update(&stream_nonce);
    }
    let mut transferred = header_size;
    on_progress(transferred);

    let cipher =
        XChaCha20Poly1305::new_from_slice(key).context("failed to initialize blob cipher")?;
    let mut decryptor = Some(DecryptorBE32::from_aead(
        cipher,
        stream_nonce.as_slice().into(),
    ));
    let mut remaining = original_size;
    let mut buffer = Vec::with_capacity(CHUNK_SIZE + TAG_SIZE);
    let mut write_buffer = Vec::with_capacity(STREAM_WRITE_BUFFER_SIZE);
    let mut plaintext_hasher = blake3::Hasher::new();
    loop {
        if canceled() {
            bail!("transfer canceled");
        }
        let plaintext_length = if original_size == 0 {
            0
        } else {
            usize::try_from(remaining.min(CHUNK_SIZE as u64)).unwrap_or(CHUNK_SIZE)
        };
        let encrypted_length = plaintext_length + TAG_SIZE;
        buffer.resize(encrypted_length, 0);
        TokioAsyncReadExt::read_exact(reader, &mut buffer).await?;
        if let Some(hasher) = &mut ciphertext_hasher {
            hasher.update(&buffer);
        }
        transferred = transferred.saturating_add(encrypted_length as u64);
        on_progress(transferred);
        remaining = remaining.saturating_sub(plaintext_length as u64);
        let is_last = original_size == 0 || remaining == 0;
        if is_last {
            decryptor
                .take()
                .expect("stream decryptor available")
                .decrypt_last_in_place(&[], &mut buffer)
                .map_err(|_| anyhow::anyhow!("final sync blob authentication failed"))?;
        } else {
            decryptor
                .as_mut()
                .expect("stream decryptor available")
                .decrypt_next_in_place(&[], &mut buffer)
                .map_err(|_| anyhow::anyhow!("sync blob authentication failed"))?;
        }
        plaintext_hasher.update(&buffer);
        write_buffer.extend_from_slice(&buffer);
        if (is_last || write_buffer.len() >= STREAM_WRITE_BUFFER_SIZE) && !write_buffer.is_empty() {
            tokio::time::timeout(
                write_timeout,
                TokioAsyncWriteExt::write_all(writer, &write_buffer),
            )
            .await
            .context("remote destination write idle timeout")??;
            write_buffer.clear();
        }
        if is_last {
            break;
        }
    }
    tokio::time::timeout(write_timeout, TokioAsyncWriteExt::flush(writer))
        .await
        .context("remote destination flush timeout")??;
    if transferred != encrypted_size {
        bail!("encrypted sync blob size mismatch");
    }
    let plaintext_hash = plaintext_hasher.finalize().to_hex().to_string();
    let actual_id = if stream_commitment {
        stream_blob_id(key, &stream_nonce, &plaintext_hash)?
    } else {
        ciphertext_hasher
            .expect("ciphertext hasher present for non-stream commitment")
            .finalize()
            .to_hex()
            .to_string()
    };
    if actual_id != expected_hash {
        bail!("blob hash mismatch");
    }
    Ok(DecryptedBlobStream {
        plaintext_hash,
        stream_nonce: stream_nonce.to_vec(),
    })
}
