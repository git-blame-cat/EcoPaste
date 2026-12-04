//! Android 分享附件的图像解码、内容寻址落盘与流式描述符物化。

use std::collections::HashSet;
use std::fs;
use std::io::{Cursor, Read, Write};
use std::mem::ManuallyDrop;
use std::os::fd::FromRawFd;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};

use super::android_share::{ShareDelivery, ShareOutcome, SharedFile};
use super::{build_item_with_settings, ClipboardPayload, ImagePayload, ImageStore, TextPayload};
use crate::db::models::ClipboardItem;
use crate::settings::{Capture, Sensitive};

const MAX_FILE_NAME_BYTES: usize = 200;

pub(super) struct PendingFileImport {
    pub(super) item: ClipboardItem,
    pub(super) files: Vec<(SharedFile, PathBuf)>,
    pub(super) directory: PathBuf,
    pub(super) declared_bytes: u64,
}

/// Explicit shares preserve every supported representation without automatic capture limits.
pub(super) fn share_capture() -> Capture {
    Capture {
        text: true,
        html: true,
        rtf: true,
        image: true,
        files: true,
        max_text_mb: 0,
        max_image_mb: 0,
        ..Default::default()
    }
}

/// Keeps the basename portable when the imported attachment later synchronizes to a desktop.
fn safe_file_name(name: &str) -> String {
    let name: String = name
        .chars()
        .map(|value| {
            if value.is_control() || "/\\:*?\"<>|".contains(value) {
                '_'
            } else {
                value
            }
        })
        .collect();
    let name = name.trim().trim_end_matches('.');
    if name.is_empty() {
        return "attachment".to_owned();
    }
    if name.len() <= MAX_FILE_NAME_BYTES {
        return name.to_owned();
    }
    let suffix = Path::new(name)
        .extension()
        .and_then(|extension| extension.to_str())
        .filter(|extension| extension.len() + 1 < MAX_FILE_NAME_BYTES)
        .map(|extension| format!(".{extension}"))
        .unwrap_or_default();
    let mut stem = name[..name.len() - suffix.len()].to_owned();
    while stem.len() > MAX_FILE_NAME_BYTES - suffix.len() {
        stem.pop();
    }
    if stem.is_empty() {
        stem.push('_');
    }
    stem.push_str(&suffix);
    stem
}

/// Content addressing preserves files beyond the sender's temporary grant and deduplicates re-shares.
fn store_attachment(source: &Path, root: &Path, name: &str) -> Result<PathBuf> {
    let mut reader = fs::File::open(source)?;
    let mut hasher = blake3::Hasher::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    let directory = root.join(hasher.finalize().to_hex().as_str());
    fs::create_dir_all(&directory)?;
    let destination = directory.join(safe_file_name(name));
    if !destination.is_file() {
        let mut temporary = tempfile::NamedTempFile::new_in(&directory)?;
        std::io::copy(&mut fs::File::open(source)?, &mut temporary)?;
        temporary
            .persist_noclobber(&destination)
            .context("persist shared attachment")?;
    }
    Ok(destination)
}

/// Decode supported static images in Rust; other formats retain their original bytes as files.
fn attachment_payload(
    file: &SharedFile,
    staging_root: &Path,
    owned_root: &Path,
) -> Result<ClipboardPayload> {
    let source = file.path.canonicalize()?;
    anyhow::ensure!(
        source.starts_with(staging_root.canonicalize()?) && source.is_file(),
        "shared attachment is outside the private staging directory"
    );
    if file.mime.starts_with("image/") {
        let decoded = (|| -> image::ImageResult<Option<image::DynamicImage>> {
            use image::ImageDecoder;

            let mut reader = image::ImageReader::open(&source)?.with_guessed_format()?;
            let mut limits = image::Limits::default();
            // Large phone photos remain intact as files rather than exhausting Android memory.
            limits.max_alloc = Some(128 * 1024 * 1024);
            reader.limits(limits.clone());
            let mut decoder: Box<dyn ImageDecoder> =
                if reader.format() == Some(image::ImageFormat::Png) {
                    let png = image::codecs::png::PngDecoder::with_limits(
                        reader.into_inner(),
                        limits.clone(),
                    )?;
                    if png.is_apng()? {
                        return Ok(None);
                    }
                    Box::new(png)
                } else {
                    Box::new(reader.into_decoder()?)
                };
            limits.reserve(decoder.total_bytes())?;
            decoder.set_limits(limits)?;
            let orientation = decoder.orientation()?;
            let mut image = image::DynamicImage::from_decoder(decoder)?;
            image.apply_orientation(orientation);
            Ok(Some(image))
        })();
        if let Ok(Some(image)) = decoded {
            let width = image.width();
            let height = image.height();
            let mut png = Cursor::new(Vec::new());
            image.write_to(&mut png, image::ImageFormat::Png)?;
            let bytes = png.into_inner();
            return Ok(ClipboardPayload::Image(ImagePayload {
                bytes,
                width,
                height,
            }));
        }
    }
    let destination = store_attachment(&source, owned_root, &file.name)?;
    Ok(ClipboardPayload::Files(vec![destination
        .to_string_lossy()
        .into_owned()]))
}

/// Materializes image bytes immediately so a multi-image share holds only one image in memory.
fn append_item(
    store: &ImageStore,
    payload: ClipboardPayload,
    capture: &Capture,
    items: &mut Vec<ClipboardItem>,
    outcome: &mut ShareOutcome,
) {
    match build_item_with_settings(
        store,
        &payload,
        capture,
        &Sensitive {
            collect_secrets: true,
            ..Default::default()
        },
        false,
    ) {
        Ok(Some(item)) => items.push(item),
        Ok(None) => outcome.skipped += 1,
        Err(error) => {
            outcome.failed += 1;
            log::warn!("prepare Android shared record failed: {error}");
        }
    }
}

/// Performs image decoding and file ownership transfer on a blocking worker, never the UI thread.
pub(super) fn prepare_items(
    delivery: ShareDelivery,
    store: &ImageStore,
    staging_root: &Path,
    owned_root: &Path,
) -> (Vec<ClipboardItem>, ShareOutcome) {
    let capture = share_capture();
    let mut outcome = ShareOutcome {
        failed: delivery.failed,
        ..Default::default()
    };
    let mut items = Vec::new();
    let single_text = delivery.texts.len() == 1;
    for text in delivery.texts {
        if text.trim().is_empty() {
            continue;
        }
        append_item(
            store,
            ClipboardPayload::Text(TextPayload {
                text,
                html: single_text.then(|| delivery.html.clone()).flatten(),
                rtf: None,
            }),
            &capture,
            &mut items,
            &mut outcome,
        );
    }
    let mut files = Vec::new();
    for file in delivery.files {
        match attachment_payload(&file, staging_root, owned_root) {
            Ok(ClipboardPayload::Files(paths)) => files.extend(paths),
            Ok(payload) => append_item(store, payload, &capture, &mut items, &mut outcome),
            Err(error) => {
                outcome.failed += 1;
                log::warn!("prepare Android shared attachment failed: {error:#}");
            }
        }
    }
    if !files.is_empty() {
        append_item(
            store,
            ClipboardPayload::Files(files),
            &capture,
            &mut items,
            &mut outcome,
        );
    }
    (items, outcome)
}

fn clone_shared_descriptor(file: &SharedFile) -> Result<fs::File> {
    let fd = file.fd.context("shared attachment descriptor is missing")?;
    anyhow::ensure!(fd >= 0, "shared attachment descriptor is invalid");
    // Kotlin retains the provider descriptor until this JNI call returns. Clone it so Rust owns
    // exactly one close operation without racing Android's final close.
    let borrowed = ManuallyDrop::new(unsafe { fs::File::from_raw_fd(fd) });
    borrowed
        .try_clone()
        .context("clone shared attachment descriptor")
}

pub(super) fn importable_as_image(file: &SharedFile) -> bool {
    const MAX_DECODE_SOURCE_BYTES: u64 = 128 * 1024 * 1024;
    file.mime.starts_with("image/") && file.size.is_none_or(|size| size <= MAX_DECODE_SOURCE_BYTES)
}

pub(super) fn prepare_shared_images(
    files: Vec<SharedFile>,
    store: &ImageStore,
    staging_root: &Path,
    owned_root: &Path,
) -> (Vec<ClipboardItem>, ShareOutcome) {
    let capture = share_capture();
    let mut outcome = ShareOutcome::default();
    let mut items = Vec::new();
    if let Err(error) = fs::create_dir_all(staging_root) {
        outcome.failed = files.len();
        log::warn!("create Android image share staging directory failed: {error}");
        return (items, outcome);
    }
    for file in files {
        let result = (|| -> Result<ClipboardPayload> {
            let mut temporary = tempfile::NamedTempFile::new_in(staging_root)?;
            std::io::copy(&mut clone_shared_descriptor(&file)?, &mut temporary)?;
            let staged = SharedFile {
                path: temporary.path().to_owned(),
                fd: None,
                name: file.name,
                mime: file.mime,
                size: file.size,
            };
            attachment_payload(&staged, staging_root, owned_root)
        })();
        match result {
            Ok(payload) => append_item(store, payload, &capture, &mut items, &mut outcome),
            Err(error) => {
                outcome.failed += 1;
                log::warn!("prepare Android shared image failed: {error:#}");
            }
        }
    }
    (items, outcome)
}

fn unique_import_name(name: &str, used: &mut HashSet<String>) -> String {
    let safe = safe_file_name(name);
    if used.insert(safe.clone()) {
        return safe;
    }
    let path = Path::new(&safe);
    let stem = path
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("attachment");
    let extension = path.extension().and_then(|value| value.to_str());
    for suffix in 2_u32.. {
        let candidate = match extension {
            Some(extension) => format!("{stem} ({suffix}).{extension}"),
            None => format!("{stem} ({suffix})"),
        };
        if used.insert(candidate.clone()) {
            return candidate;
        }
    }
    unreachable!()
}

pub(super) fn plan_file_import(
    files: Vec<SharedFile>,
    store: &ImageStore,
    owned_root: &Path,
) -> Result<PendingFileImport> {
    let directory = owned_root.join(
        blake3::hash(uuid::Uuid::new_v4().as_bytes())
            .to_hex()
            .as_str(),
    );
    fs::create_dir_all(&directory)?;
    let mut used = HashSet::new();
    let mut planned = Vec::with_capacity(files.len());
    let mut paths = Vec::with_capacity(files.len());
    let mut declared_bytes = 0_u64;
    let all_sizes_known = files.iter().all(|file| file.size.is_some());
    for file in files {
        let destination = directory.join(unique_import_name(&file.name, &mut used));
        fs::File::create(&destination)?;
        declared_bytes = declared_bytes.saturating_add(file.size.unwrap_or(0));
        paths.push(destination.to_string_lossy().into_owned());
        planned.push((file, destination));
    }
    let mut item = build_item_with_settings(
        store,
        &ClipboardPayload::Files(paths),
        &share_capture(),
        &Sensitive {
            collect_secrets: true,
            ..Default::default()
        },
        false,
    )?
    .context("shared file payload was empty")?;
    item.size = all_sizes_known.then(|| i64::try_from(declared_bytes).unwrap_or(i64::MAX));
    Ok(PendingFileImport {
        item,
        files: planned,
        directory,
        declared_bytes,
    })
}

pub(super) fn materialize_file_import(
    files: Vec<(SharedFile, PathBuf)>,
    manager: Option<&Arc<crate::sync::SyncManager>>,
    task_id: Option<&str>,
) -> Result<u64> {
    let mut transferred = 0_u64;
    let mut buffer = [0_u8; 256 * 1024];
    for (file, destination) in files {
        let mut source = clone_shared_descriptor(&file)?;
        let directory = destination
            .parent()
            .context("shared attachment destination has no directory")?;
        let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
        loop {
            if manager
                .zip(task_id)
                .is_some_and(|(manager, task_id)| manager.shared_file_import_canceled(task_id))
            {
                anyhow::bail!("shared file import canceled");
            }
            let count = source.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            temporary.write_all(&buffer[..count])?;
            transferred = transferred.saturating_add(count as u64);
            if let Some((manager, task_id)) = manager.zip(task_id) {
                manager.update_shared_file_import(task_id, transferred);
            }
        }
        temporary.flush()?;
        temporary
            .persist(&destination)
            .map_err(|error| error.error)
            .context("persist shared attachment")?;
    }
    Ok(transferred)
}
