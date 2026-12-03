//! Android system shares enter the same history, refresh and sync pipeline as clipboard captures.

use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
#[cfg(target_os = "android")]
use std::{collections::HashSet, io::Write, mem::ManuallyDrop, os::fd::FromRawFd, sync::Arc};
#[cfg(target_os = "android")]
use tauri::Emitter;

use anyhow::{Context, Result};
use serde::Deserialize;

use super::{build_item_with_settings, ClipboardPayload, ImagePayload, ImageStore, TextPayload};
use crate::db::models::ClipboardItem;
use crate::settings::{Capture, Sensitive};

const MAX_FILE_NAME_BYTES: usize = 200;

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct ShareDelivery {
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    source_app: Option<ShareSourceApp>,
    texts: Vec<String>,
    html: Option<String>,
    files: Vec<SharedFile>,
    failed: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
struct ShareSourceApp {
    package_name: String,
    app_name: String,
    icon_png: Vec<u8>,
}

#[derive(Deserialize)]
struct SharedFile {
    #[serde(default)]
    path: PathBuf,
    #[serde(default)]
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    fd: Option<i32>,
    name: String,
    mime: String,
    #[serde(default)]
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    size: Option<u64>,
}

#[derive(Default)]
pub(crate) struct ShareOutcome {
    pub saved: usize,
    pub skipped: usize,
    pub failed: usize,
}

/// Explicit shares preserve every supported representation without automatic capture limits.
fn share_capture() -> Capture {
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
fn prepare_items(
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

/// Chooses the cloud attachment upload policy for an oversized Android share.
#[cfg(target_os = "android")]
fn shared_cloud_blob_policy(
    item: &ClipboardItem,
    auto_upload_max_mb: u32,
    lan_connected: bool,
) -> Option<crate::db::sync_items::CloudBlobPolicy> {
    crate::sync::android_share_cloud_blob_policy(
        item.kind == crate::db::models::ClipboardKind::Files,
        item.size.and_then(|size| u64::try_from(size).ok()),
        auto_upload_max_mb,
        lan_connected,
    )
}

#[cfg(target_os = "android")]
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

#[cfg(target_os = "android")]
fn importable_as_image(file: &SharedFile) -> bool {
    const MAX_DECODE_SOURCE_BYTES: u64 = 128 * 1024 * 1024;
    file.mime.starts_with("image/") && file.size.is_none_or(|size| size <= MAX_DECODE_SOURCE_BYTES)
}

#[cfg(target_os = "android")]
fn prepare_shared_images(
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

#[cfg(target_os = "android")]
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

#[cfg(target_os = "android")]
struct PendingFileImport {
    item: ClipboardItem,
    files: Vec<(SharedFile, PathBuf)>,
    directory: PathBuf,
    declared_bytes: u64,
}

#[cfg(target_os = "android")]
fn plan_file_import(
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

#[cfg(target_os = "android")]
fn materialize_file_import(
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

#[cfg(target_os = "android")]
async fn remove_import_placeholder(
    app: &tauri::AppHandle,
    pool: &sqlx::SqlitePool,
    item_id: &str,
    directory: &Path,
) {
    if let Err(error) = sqlx::query("DELETE FROM clipboard_items WHERE id = ?")
        .bind(item_id)
        .execute(pool)
        .await
    {
        log::warn!("remove failed Android share placeholder failed: {error:#}");
    }
    if let Err(error) = fs::remove_dir_all(directory) {
        if error.kind() != std::io::ErrorKind::NotFound {
            log::warn!("remove failed Android share files failed: {error}");
        }
    }
    super::watcher::notify_clipboard_updated(
        app,
        item_id,
        crate::db::models::ClipboardKind::Files,
        false,
    );
}

/// Commits each record independently so an unreadable attachment cannot discard the other content.
#[cfg(target_os = "android")]
pub(crate) async fn receive(
    app: &tauri::AppHandle,
    delivery: ShareDelivery,
) -> Result<ShareOutcome> {
    use tauri::Manager;

    let _guard = super::shared_files::lock().await;
    let store = app.state::<ImageStore>().inner().clone();
    let staging_root = app.path().app_cache_dir()?.join("ecopaste-share");
    let owned_root = crate::core::paths::resources_dir(app)?.join(super::shared_files::DIRECTORY);
    let ShareDelivery {
        source_app,
        texts,
        html,
        files,
        failed,
    } = delivery;
    let source_app = source_app
        .filter(|source| !source.package_name.is_empty())
        .map(|source| {
            super::watcher::materialize_source(
                &app.state::<super::AppIconStore>(),
                Some(&app.state::<super::AppsRegistry>()),
                super::source::FrontmostApp {
                    id: source.package_name,
                    name: source.app_name,
                    platform: crate::db::models::Platform::Android,
                    icon_png: (!source.icon_png.is_empty()).then_some(source.icon_png),
                },
            )
        });
    let (image_files, direct_files): (Vec<_>, Vec<_>) =
        files.into_iter().partition(importable_as_image);
    let owned_root_for_task = owned_root.clone();
    let staging_root_for_task = staging_root.clone();
    let store_for_task = store.clone();
    let (mut items, mut outcome) = tauri::async_runtime::spawn_blocking(move || {
        let (mut items, mut outcome) = prepare_items(
            ShareDelivery {
                source_app: None,
                texts,
                html,
                files: Vec::new(),
                failed,
            },
            &store_for_task,
            &staging_root_for_task,
            &owned_root_for_task,
        );
        let (image_items, image_outcome) = prepare_shared_images(
            image_files,
            &store_for_task,
            &staging_root_for_task,
            &owned_root_for_task,
        );
        items.extend(image_items);
        outcome.skipped += image_outcome.skipped;
        outcome.failed += image_outcome.failed;
        (items, outcome)
    })
    .await?;
    let pool = app.state::<crate::db::DatabaseState>().pool().await;
    let sync_settings = app
        .state::<crate::settings::SettingsStore>()
        .snapshot()
        .sync;
    let lan_connected = app
        .try_state::<std::sync::Arc<crate::sync::SyncManager>>()
        .is_some_and(|manager| manager.has_connected_lan_peer());
    for mut item in items.drain(..) {
        item.source_app_id = source_app.as_ref().map(|source| source.id.clone());
        let cloud_blob_policy =
            shared_cloud_blob_policy(&item, sync_settings.auto_upload_max_mb, lan_connected);
        match super::watcher::persist_and_notify_with_sync(
            app,
            &pool,
            &item,
            source_app.as_ref(),
            None,
            Some(crate::db::sync_items::ContentSyncOptions {
                manual_share: true,
                cloud_blob_policy,
                ..Default::default()
            }),
        )
        .await
        {
            Ok(_) => outcome.saved += 1,
            Err(error) => {
                outcome.failed += 1;
                log::error!("persist Android shared record failed: {error}");
            }
        }
    }
    if !direct_files.is_empty() {
        let pending = plan_file_import(direct_files, &store, &owned_root)?;
        let mut item = pending.item;
        item.source_app_id = source_app.as_ref().map(|source| source.id.clone());
        let initial_policy =
            shared_cloud_blob_policy(&item, sync_settings.auto_upload_max_mb, lan_connected);
        let manager = app
            .try_state::<Arc<crate::sync::SyncManager>>()
            .map(|manager| manager.inner().clone());
        let initial_route = match initial_policy {
            Some(crate::db::sync_items::CloudBlobPolicy::Defer) => crate::sync::TransferRoute::Lan,
            Some(crate::db::sync_items::CloudBlobPolicy::Requested) => {
                crate::sync::TransferRoute::Cloud
            }
            Some(
                crate::db::sync_items::CloudBlobPolicy::Auto
                | crate::db::sync_items::CloudBlobPolicy::Canceled
                | crate::db::sync_items::CloudBlobPolicy::Blocked,
            )
            | None => {
                if lan_connected {
                    crate::sync::TransferRoute::Lan
                } else {
                    crate::sync::TransferRoute::Cloud
                }
            }
        };
        let task_id = manager.as_ref().map(|manager| {
            manager.start_shared_file_import(&item.id, pending.declared_bytes, initial_route)
        });
        match super::watcher::persist_and_notify_with_sync(
            app,
            &pool,
            &item,
            source_app.as_ref(),
            None,
            None,
        )
        .await
        {
            Ok(result) => {
                let transfer_lock_id = task_id
                    .clone()
                    .unwrap_or_else(|| format!("android-share:{}", result.id));
                if let Err(error) =
                    crate::sync::lock_active_transfer(&pool, &transfer_lock_id, &result.id).await
                {
                    log::warn!("lock Android shared file import item failed: {error:#}");
                }
                drop(_guard);
                let import_files = pending.files;
                let import_directory = pending.directory;
                let step_result: anyhow::Result<()> = async {
                    let Some(loaded_item) =
                        crate::db::items::find_item_by_id(&pool, &result.id).await?
                    else {
                        remove_import_placeholder(app, &pool, &result.id, &import_directory).await;
                        if let Some((manager, task_id)) = manager.as_ref().zip(task_id.as_deref()) {
                            manager.fail_shared_file_import(
                                task_id,
                                0,
                                "imported shared file record is missing".to_owned(),
                            );
                        }
                        outcome.skipped += 1;
                        return Ok(());
                    };
                    item = loaded_item;
                    let manager_for_task = manager.clone();
                    let task_id_for_task = task_id.clone();
                    let import_result = tauri::async_runtime::spawn_blocking(move || {
                        materialize_file_import(
                            import_files,
                            manager_for_task.as_ref(),
                            task_id_for_task.as_deref(),
                        )
                    })
                    .await?;
                    match import_result {
                        Ok(total_bytes) => {
                            item.size = Some(i64::try_from(total_bytes).unwrap_or(i64::MAX));
                            let updated_rows =
                                sqlx::query("UPDATE clipboard_items SET size = ? WHERE id = ?")
                                    .bind(item.size)
                                    .bind(&item.id)
                                    .execute(&pool)
                                    .await
                                    .context("update imported shared file size")?
                                    .rows_affected();
                            if updated_rows == 0 {
                                remove_import_placeholder(app, &pool, &item.id, &import_directory)
                                    .await;
                                if let Some((manager, task_id)) =
                                    manager.as_ref().zip(task_id.as_deref())
                                {
                                    manager.fail_shared_file_import(
                                        task_id,
                                        total_bytes,
                                        "imported shared file record is missing".to_owned(),
                                    );
                                }
                                outcome.skipped += 1;
                                return Ok(());
                            }
                            if let Err(error) = app.emit(
                                super::watcher::CLIPBOARD_UPDATED_EVENT,
                                serde_json::json!({
                                    "id": item.id,
                                    "kind": item.kind,
                                    "deduplicated": true,
                                }),
                            ) {
                                log::warn!("emit imported shared file size update failed: {error}");
                            }
                            crate::commands::android::notify_overlay_clipboard_changed();
                            let cloud_blob_policy = shared_cloud_blob_policy(
                                &item,
                                app.state::<crate::settings::SettingsStore>()
                                    .snapshot()
                                    .sync
                                    .auto_upload_max_mb,
                                manager
                                    .as_ref()
                                    .is_some_and(|manager| manager.has_connected_lan_peer()),
                            );
                            let canceled = manager.as_ref().zip(task_id.as_deref()).is_some_and(
                                |(manager, task_id)| manager.shared_file_import_canceled(task_id),
                            );
                            if canceled {
                                remove_import_placeholder(app, &pool, &item.id, &import_directory)
                                    .await;
                                outcome.skipped += 1;
                                return Ok(());
                            }
                            match crate::db::sync_items::stage_existing_content(
                                &pool,
                                &item,
                                crate::db::sync_items::ContentSyncOptions {
                                    manual_share: true,
                                    cloud_blob_policy,
                                    ..Default::default()
                                },
                            )
                            .await
                            {
                                Ok(operation_order) => {
                                    let canceled = manager
                                        .as_ref()
                                        .zip(task_id.as_deref())
                                        .is_some_and(|(manager, task_id)| {
                                            manager.shared_file_import_canceled(task_id)
                                        });
                                    if canceled {
                                        crate::db::sync_items::cancel_content_prep(
                                            &pool,
                                            operation_order,
                                        )
                                        .await?;
                                        outcome.saved += 1;
                                    } else {
                                        if let Some((manager, task_id)) =
                                            manager.as_ref().zip(task_id.as_deref())
                                        {
                                            manager.finish_shared_file_import(task_id, total_bytes);
                                        }
                                        crate::sync::notify_local_item_ready(app);
                                        outcome.saved += 1;
                                    }
                                }
                                Err(error) => {
                                    if let Some((manager, task_id)) =
                                        manager.as_ref().zip(task_id.as_deref())
                                    {
                                        manager.fail_shared_file_import(
                                            task_id,
                                            total_bytes,
                                            error.to_string(),
                                        );
                                    }
                                    remove_import_placeholder(
                                        app,
                                        &pool,
                                        &item.id,
                                        &import_directory,
                                    )
                                    .await;
                                    outcome.failed += 1;
                                }
                            }
                        }
                        Err(error) => {
                            let canceled = manager.as_ref().zip(task_id.as_deref()).is_some_and(
                                |(manager, task_id)| manager.shared_file_import_canceled(task_id),
                            );
                            if !canceled {
                                if let Some((manager, task_id)) =
                                    manager.as_ref().zip(task_id.as_deref())
                                {
                                    manager.fail_shared_file_import(task_id, 0, error.to_string());
                                }
                                outcome.failed += 1;
                                log::warn!("import Android shared files failed: {error:#}");
                            } else {
                                outcome.skipped += 1;
                            }
                            remove_import_placeholder(app, &pool, &item.id, &import_directory)
                                .await;
                        }
                    }
                    Ok(())
                }
                .await;
                let _ = crate::sync::unlock_active_transfer(&pool, &transfer_lock_id).await;
                if let Err(error) = step_result {
                    if let Some((manager, task_id)) = manager.as_ref().zip(task_id.as_deref()) {
                        manager.fail_shared_file_import(task_id, 0, error.to_string());
                    }
                    remove_import_placeholder(app, &pool, &result.id, &import_directory).await;
                    return Err(error);
                }
            }
            Err(error) => {
                drop(_guard);
                if let Some((manager, task_id)) = manager.as_ref().zip(task_id.as_deref()) {
                    manager.fail_shared_file_import(task_id, 0, error.to_string());
                }
                outcome.failed += 1;
                let _ = fs::remove_dir_all(&pending.directory);
                log::error!("persist Android shared file placeholder failed: {error:#}");
            }
        }
    } else {
        drop(_guard);
    }
    if outcome.failed > 0 {
        let _cleanup_guard = super::shared_files::lock().await;
        if let Err(error) = super::shared_files::cleanup_locked(&pool, owned_root).await {
            log::warn!("reclaim failed share attachments failed: {error:#}");
        }
    }
    Ok(outcome)
}
