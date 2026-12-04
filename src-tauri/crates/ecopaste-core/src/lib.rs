//! Shared Tauri-free foundation modules for EcoPaste (error model, events, paths, DB, settings, i18n).

pub mod core;
pub mod db;
pub mod i18n;
pub mod settings;

pub use core::{AppError, Result};
