mod archive;
mod blob_stream;

pub use archive::*;
pub use blob_stream::*;

use std::{
    fs::{self, File},
    io::{BufReader, Read},
    path::{Path, PathBuf},
};

use anyhow::{bail, Context, Result};
use chacha20poly1305::{
    aead::{Aead, KeyInit, Payload},
    XChaCha20Poly1305, XNonce,
};
use rand::RngCore;

use super::model::{StoredBlob, SyncedItemSnapshot};

pub(super) const BLOB_MAGIC: &[u8; 8] = b"ECOSBL01";
pub(super) const STREAM_NONCE_LEN: usize = 19;
pub(super) const CHUNK_SIZE: usize = 64 * 1024;
pub(super) const STREAM_WRITE_BUFFER_SIZE: usize = 1024 * 1024;
pub(super) const TAG_SIZE: usize = 16;
const SNAPSHOT_AAD_MAGIC: &[u8; 8] = b"ECOSNP01";
pub(super) const STREAM_NONCE_DOMAIN: &[u8] = b"ecopaste/stream-nonce/v1\0";
pub(super) const STREAM_BLOB_ID_DOMAIN: &[u8] = b"ecopaste/stream-blob-id/v1\0";
const ITEM_KEY_DOMAIN: &[u8] = b"ecopaste/item-key/v1\0";

/// Authenticated identity captured while decrypting a remote blob stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecryptedBlobStream {
    pub plaintext_hash: String,
    pub stream_nonce: Vec<u8>,
}

pub(super) struct TemporaryFileCleanup {
    armed: bool,
    path: PathBuf,
}

pub struct FingerprintedBlob {
    pub blob: StoredBlob,
}

pub struct ArchivedDirectory {
    pub content_size: u64,
    pub fingerprint: String,
}

impl TemporaryFileCleanup {
    pub(super) fn new(path: PathBuf) -> Self {
        Self { armed: true, path }
    }

    pub(super) fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TemporaryFileCleanup {
    fn drop(&mut self) {
        if self.armed {
            fs::remove_file(&self.path).ok();
        }
    }
}

/// Derives a space-specific opaque 64-hex item identifier without exposing content hashes.
pub fn derive_item_key(key: &[u8; 32], sync_key: &str) -> String {
    let mut hash = blake3::Hasher::new_keyed(key);
    hash.update(ITEM_KEY_DOMAIN);
    hash.update(sync_key.as_bytes());
    hash.finalize().to_hex().to_string()
}

/// Encrypts one per-item CRDT snapshot with AAD binding its wire `item_key`, `deleted`, and `protected` flags.
pub fn encrypt_item_snapshot(
    key: &[u8; 32],
    item_key: &str,
    deleted: bool,
    protected: bool,
    snapshot: &SyncedItemSnapshot,
) -> Result<(Vec<u8>, Vec<u8>)> {
    let plaintext = minicbor::to_vec(snapshot).context("failed to encode sync item snapshot")?;
    let cipher =
        XChaCha20Poly1305::new_from_slice(key).context("failed to initialize sync cipher")?;
    let mut nonce = [0_u8; 24];
    rand::rngs::OsRng.fill_bytes(&mut nonce);
    let aad = snapshot_aad(item_key, deleted, protected);
    let encrypted = cipher
        .encrypt(
            XNonce::from_slice(&nonce),
            Payload {
                msg: &plaintext,
                aad: &aad,
            },
        )
        .map_err(|_| anyhow::anyhow!("failed to encrypt sync item snapshot"))?;
    let mut ciphertext = Vec::with_capacity(SNAPSHOT_AAD_MAGIC.len() + encrypted.len());
    ciphertext.extend_from_slice(SNAPSHOT_AAD_MAGIC);
    ciphertext.extend_from_slice(&encrypted);
    Ok((nonce.to_vec(), ciphertext))
}

/// Decrypts and authenticates one per-item CRDT snapshot and verifies its derived `item_key`.
pub fn decrypt_item_snapshot(
    key: &[u8; 32],
    item_key: &str,
    deleted: bool,
    protected: bool,
    nonce: &[u8],
    ciphertext: &[u8],
) -> Result<SyncedItemSnapshot> {
    if nonce.len() != 24 {
        bail!("invalid sync item snapshot nonce");
    }
    let cipher =
        XChaCha20Poly1305::new_from_slice(key).context("failed to initialize sync cipher")?;
    let body = ciphertext
        .strip_prefix(SNAPSHOT_AAD_MAGIC)
        .context("invalid synchronized item snapshot format")?;
    let aad = snapshot_aad(item_key, deleted, protected);
    let plaintext = cipher
        .decrypt(
            XNonce::from_slice(nonce),
            Payload {
                msg: body,
                aad: &aad,
            },
        )
        .map_err(|_| anyhow::anyhow!("sync item snapshot authentication failed"))?;
    let snapshot: SyncedItemSnapshot =
        minicbor::decode(&plaintext).context("failed to decode sync item snapshot")?;
    if derive_item_key(key, &snapshot.sync_key) != item_key {
        bail!("sync item identity mismatch");
    }
    Ok(snapshot)
}

fn snapshot_aad(item_key: &str, deleted: bool, protected: bool) -> Vec<u8> {
    let mut aad = Vec::with_capacity(item_key.len() + 6);
    aad.extend_from_slice(&(item_key.len() as u32).to_be_bytes());
    aad.extend_from_slice(item_key.as_bytes());
    aad.push(u8::from(deleted));
    aad.push(u8::from(protected));
    aad
}

pub fn blob_path(root: &Path, blob_id: &str) -> Result<PathBuf> {
    if blob_id.len() != 64 || !blob_id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        bail!("invalid blob id");
    }
    Ok(root.join(&blob_id[..2]).join(blob_id))
}

pub fn hash_file(path: &Path) -> Result<String> {
    hash_file_with_progress(path, || false, |_| {})
}

pub fn hash_file_with_progress(
    path: &Path,
    canceled: impl FnMut() -> bool,
    on_progress: impl FnMut(u64),
) -> Result<String> {
    let mut file = BufReader::new(File::open(path)?);
    hash_reader_with_progress(&mut file, canceled, on_progress)
}

/// Hashes a seek-independent source such as an Android SAF document descriptor.
pub fn hash_reader_with_progress(
    reader: &mut impl Read,
    canceled: impl FnMut() -> bool,
    on_progress: impl FnMut(u64),
) -> Result<String> {
    fingerprint_reader_with_progress(reader, canceled, on_progress).map(|(_, hash)| hash)
}

/// Hashes an arbitrary reader and returns the exact number of consumed plaintext bytes.
pub fn fingerprint_reader_with_progress(
    reader: &mut impl Read,
    mut canceled: impl FnMut() -> bool,
    mut on_progress: impl FnMut(u64),
) -> Result<(u64, String)> {
    let mut hasher = blake3::Hasher::new();
    let mut buffer = vec![0_u8; CHUNK_SIZE];
    let mut processed = 0_u64;
    loop {
        if canceled() {
            bail!("transfer canceled");
        }
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        processed = processed.saturating_add(read as u64);
        on_progress(processed);
    }
    Ok((processed, hasher.finalize().to_hex().to_string()))
}

/// Reads the authenticated-stream nonce needed to reproduce temporary ciphertext later.
pub fn blob_stream_nonce(path: &Path) -> Result<Vec<u8>> {
    let mut reader = BufReader::new(File::open(path)?);
    let mut magic = [0_u8; BLOB_MAGIC.len()];
    reader.read_exact(&mut magic)?;
    if &magic != BLOB_MAGIC {
        bail!("invalid encrypted sync blob");
    }
    let mut nonce = [0_u8; STREAM_NONCE_LEN];
    reader.read_exact(&mut nonce)?;
    Ok(nonce.to_vec())
}
