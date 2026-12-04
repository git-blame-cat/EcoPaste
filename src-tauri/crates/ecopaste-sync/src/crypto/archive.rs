use std::{
    fs::{self, File},
    io::{BufReader, BufWriter, Read, Write},
    path::Path,
};

use anyhow::{bail, Context, Result};
use walkdir::WalkDir;
use zip::{write::SimpleFileOptions, CompressionMethod, ZipArchive, ZipWriter};

use super::{ArchivedDirectory, CHUNK_SIZE};
use crate::activity::SyncActivityGuard;

/// 把目录压缩为 ZIP，并在同一次读取中计算与绝对路径、遍历顺序无关的目录树指纹。
pub fn archive_directory(source: &Path, destination: &Path) -> Result<ArchivedDirectory> {
    archive_directory_with_progress(source, destination, || false, |_| {})
}

/// Archives a directory while reporting logical bytes and honoring transfer cancellation.
pub fn archive_directory_with_progress(
    source: &Path,
    destination: &Path,
    mut canceled: impl FnMut() -> bool,
    mut on_progress: impl FnMut(u64),
) -> Result<ArchivedDirectory> {
    let _sync_activity = SyncActivityGuard::acquire();
    let output = File::create(destination)?;
    let mut archive = ZipWriter::new(BufWriter::new(output));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let mut original_size = 0_u64;
    let mut entries = Vec::new();
    for entry in WalkDir::new(source).follow_links(false) {
        if canceled() {
            bail!("transfer canceled");
        }
        entries.push(entry?);
    }
    entries.sort_by_key(|entry| portable_relative_path(entry.path(), source));
    let mut entry_hashes = Vec::new();
    for entry in entries {
        if canceled() {
            bail!("transfer canceled");
        }
        let path = entry.path();
        let relative = path.strip_prefix(source)?;
        if relative.as_os_str().is_empty() {
            continue;
        }
        let name = portable_relative_path(path, source);
        if entry.file_type().is_symlink() {
            continue;
        }
        if entry.file_type().is_dir() {
            archive.add_directory(format!("{name}/"), options)?;
            entry_hashes.push(directory_entry_hash(&name));
        } else if entry.file_type().is_file() {
            archive.start_file(&name, options)?;
            let mut input = File::open(path)?;
            let progress_base = original_size;
            let mut report_file_progress = |written| {
                on_progress(progress_base.saturating_add(written));
            };
            let (written, content_hash) = copy_with_hash_with_hooks(
                &mut input,
                &mut archive,
                &mut canceled,
                &mut report_file_progress,
            )?;
            original_size = original_size
                .checked_add(written)
                .context("directory content size overflow")?;
            entry_hashes.push(file_entry_hash(&name, &content_hash));
        }
    }
    archive.finish()?;
    Ok(ArchivedDirectory {
        content_size: original_size,
        fingerprint: directory_tree_hash(entry_hashes),
    })
}

/// 解压目录归档，并在同一次输出中重建与发送端一致的目录树指纹。
pub fn extract_directory_archive(archive_path: &Path, destination: &Path) -> Result<String> {
    extract_directory_archive_with_cancel(archive_path, destination, || false)
}

/// 解压目录归档，并在复制大文件时响应外部取消请求。
pub fn extract_directory_archive_with_cancel(
    archive_path: &Path,
    destination: &Path,
    mut canceled: impl FnMut() -> bool,
) -> Result<String> {
    let input = File::open(archive_path)?;
    let mut archive = ZipArchive::new(BufReader::new(input))?;
    fs::create_dir_all(destination)?;
    let mut entry_hashes = Vec::new();
    for index in 0..archive.len() {
        if canceled() {
            bail!("transfer canceled");
        }
        let mut entry = archive.by_index(index)?;
        let Some(relative) = entry.enclosed_name() else {
            bail!("directory archive contains an unsafe path");
        };
        let relative = relative.to_path_buf();
        let name = relative.to_string_lossy().replace('\\', "/");
        let output = destination.join(&relative);
        if entry.is_dir() {
            fs::create_dir_all(&output)?;
            entry_hashes.push(directory_entry_hash(name.trim_end_matches('/')));
            continue;
        }
        if let Some(parent) = output.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut file = File::create(output)?;
        let (_, content_hash) = copy_with_hash_with_cancel(&mut entry, &mut file, &mut canceled)?;
        entry_hashes.push(file_entry_hash(&name, &content_hash));
    }
    Ok(directory_tree_hash(entry_hashes))
}

fn portable_relative_path(path: &Path, root: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn copy_with_hash_with_cancel(
    reader: &mut impl Read,
    writer: &mut impl Write,
    canceled: &mut impl FnMut() -> bool,
) -> Result<(u64, String)> {
    copy_with_hash_with_hooks(reader, writer, canceled, &mut |_| {})
}

fn copy_with_hash_with_hooks(
    reader: &mut impl Read,
    writer: &mut impl Write,
    canceled: &mut impl FnMut() -> bool,
    on_progress: &mut impl FnMut(u64),
) -> Result<(u64, String)> {
    let mut buffer = vec![0_u8; CHUNK_SIZE];
    let mut written = 0_u64;
    let mut hasher = blake3::Hasher::new();
    loop {
        if canceled() {
            bail!("transfer canceled");
        }
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        writer.write_all(&buffer[..read])?;
        hasher.update(&buffer[..read]);
        written = written
            .checked_add(read as u64)
            .context("copied content size overflow")?;
        on_progress(written);
    }
    Ok((written, hasher.finalize().to_hex().to_string()))
}

fn directory_entry_hash(name: &str) -> blake3::Hash {
    tree_entry_hash(b'd', name, None)
}

fn file_entry_hash(name: &str, content_hash: &str) -> blake3::Hash {
    tree_entry_hash(b'f', name, Some(content_hash))
}

fn tree_entry_hash(kind: u8, name: &str, content_hash: Option<&str>) -> blake3::Hash {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"ecopaste-directory-entry-v1\0");
    hasher.update(&[kind]);
    update_length_prefixed(&mut hasher, name.as_bytes());
    if let Some(content_hash) = content_hash {
        update_length_prefixed(&mut hasher, content_hash.as_bytes());
    }
    hasher.finalize()
}

fn directory_tree_hash(mut entry_hashes: Vec<blake3::Hash>) -> String {
    entry_hashes.sort_unstable_by(|left, right| left.as_bytes().cmp(right.as_bytes()));
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"ecopaste-directory-tree-v1\0");
    for entry_hash in entry_hashes {
        hasher.update(entry_hash.as_bytes());
    }
    hasher.finalize().to_hex().to_string()
}

fn update_length_prefixed(hasher: &mut blake3::Hasher, value: &[u8]) {
    hasher.update(&(value.len() as u64).to_le_bytes());
    hasher.update(value);
}
