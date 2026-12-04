pub mod paths;
pub mod prevent_default;
#[cfg(target_os = "windows")]
pub mod windows_args;

pub use ecopaste_core::core::{error, events, paths_base, storage_policy, AppError, Result};
