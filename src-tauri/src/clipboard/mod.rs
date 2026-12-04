mod actions;
mod android_files;
#[cfg(target_os = "android")]
pub(crate) mod android_share;
#[cfg(target_os = "android")]
mod android_share_media;
mod app_store;
mod apps_registry;
pub(crate) mod cache;
pub(crate) mod cleanup;
mod detect;
mod file_icon_store;
mod file_thumbnail;
mod fingerprint;
mod groups_apps;
mod icon;
mod ingest;
mod item_actions;
mod payload;
mod preview;
mod query;
mod read;
mod secrets;
pub(crate) mod shared_files;
mod sound;
mod source;
mod storage;
mod watcher;
mod watcher_size;
mod write;

pub(crate) use crate::core::events::SOURCE_APP_UPDATED as SOURCE_APP_UPDATED_EVENT;
pub use actions::ReadClipboardResult;
pub(crate) use actions::{paste_clipboard_item, read_clipboard_now, write_item_to_clipboard};
pub(crate) use android_files::{open_android_clipboard_file, save_android_clipboard_file};
pub use app_store::{fallback_accent_colors, AppIconStore, StoredAppIcon};
pub use apps_registry::{
    add_app_from_path, delete_unreferenced_apps, refresh_running_apps, AppsRegistry,
};
pub use detect::sanitize_css_color;
pub use file_icon_store::FileIconStore;
pub use fingerprint::{
    ClipboardFingerprint, ClipboardFingerprintState, ClipboardObservation, FileEntryFingerprint,
};
pub(crate) use groups_apps::{
    add_app_view_from_path, create_clipboard_group, delete_clipboard_group,
    import_clipboard_group_svg, list_all_app_views, update_clipboard_group,
    update_clipboard_groups_layout,
};
pub use groups_apps::{ClipboardAppView, ClipboardGroupInput, ClipboardGroupLayoutInput};
pub use icon::{get_icon_cache_key, icon_png, DIR_CACHE_KEY};
pub use ingest::build_item_with_settings;
pub(crate) use ingest::calculate_current_file_item_size;
#[cfg(not(target_os = "android"))]
pub(crate) use item_actions::prepare_clipboard_item_content;
pub use item_actions::UpdateNoteResult;
pub(crate) use item_actions::{
    clear_clipboard_items, delete_clipboard_item, open_clipboard_item_link,
    reject_incomplete_local_file, reveal_clipboard_item, save_image_to_file,
    update_clipboard_item_group, update_clipboard_item_note,
};
pub use payload::{ClipboardPayload, ImagePayload, TextPayload};
pub(crate) use preview::{get_clipboard_preview_payload, get_file_icon_result};
pub use preview::{ClipboardPreviewPayload, FileIconResult};
pub(crate) use query::{
    compute_available_actions, get_clipboard_item_response, list_clipboard_items_page,
};
pub use query::{ClipboardItemPage, ClipboardItemResponse};
pub use read::ClipboardReader;
pub use sound::play_copy_sound;
pub use source::detect_frontmost;
#[cfg(target_os = "android")]
pub use source::FrontmostApp;
pub(crate) use storage::validate_image_file_name;
pub use storage::ImageStore;
#[cfg(target_os = "android")]
pub use watcher::capture_android_text;
pub(crate) use watcher::CLIPBOARD_UPDATED_EVENT;
pub use watcher::{init, materialize_source, persist_and_notify, WatcherPause};
#[cfg(not(target_os = "android"))]
pub use write::{write_synced_item_to_clipboard, write_to_clipboard};
#[cfg(target_os = "android")]
pub use write::{write_synced_item_to_clipboard_app, write_to_clipboard_app};
