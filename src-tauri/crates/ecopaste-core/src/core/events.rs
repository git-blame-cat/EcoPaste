//! 与前端 `src/constants/events.ts` 一一对应的 Tauri 事件名常量。
//! 命名统一采用 `domain://action` 形式。

#![allow(dead_code)]

pub const BACKUP_RECEIVED: &str = "backup://received";
pub const CLIPBOARD_GROUPS_UPDATED: &str = "clipboard-groups://updated";
pub const CLIPBOARD_MENU_ACTION: &str = "clipboard://menu-action";
pub const CLIPBOARD_UPDATED: &str = "clipboard://updated";
pub const CONTEXT_MENU_SHOW: &str = "context-menu://show";
pub const CONTEXT_SUBMENU_SHOW: &str = "context-submenu://show";
pub const KEYBOARD_NAV: &str = "keyboard://nav";
pub const KEYBOARD_SEARCH_HANDOFF: &str = "keyboard://search-handoff";
pub const PREFERENCE_HIGHLIGHT_SETTING: &str = "preference://highlight-setting";
pub const PREVIEW_UPDATED: &str = "preview://updated";
pub const SETTINGS_UPDATED: &str = "settings://updated";
pub const SOURCE_APP_UPDATED: &str = "source-app://updated";
pub const STORAGE_USAGE_UPDATED: &str = "storage://usage-updated";
pub const SYNC_JOIN_ATTEMPT_UPDATED: &str = "sync://join-attempt-updated";
pub const SYNC_JOIN_REQUESTED: &str = "sync://join-requested";
pub const SYNC_TRANSFER_REMOVED: &str = "sync-transfer://removed";
pub const SYNC_TRANSFER_UPDATED: &str = "sync-transfer://updated";
pub const SYNC_UPDATED: &str = "sync://updated";
pub const UPDATE_ERROR: &str = "update://error";
pub const UPDATE_PROGRESS: &str = "update://progress";
pub const UPDATE_STATUS: &str = "update://status";
pub const WINDOW_BEFORE_DESTROY: &str = "window://before-destroy";
pub const WINDOW_LIFECYCLE: &str = "window://lifecycle";
pub const WINDOW_VISIBILITY: &str = "window://visibility";
