//! Rust user-facing labels shared cleanly without pulling in Tauri runtime types.

#[cfg(not(target_os = "android"))]
pub mod clipboard_menu;
pub mod commands;
mod en_us;
mod keys;
pub mod sync;
#[cfg(not(target_os = "android"))]
pub mod tray;
mod zh_cn;
