//! Pure settings schema and JSON store shared across host and sync crates.

mod model;
mod store;

pub use model::*;
pub use store::SettingsStore;
