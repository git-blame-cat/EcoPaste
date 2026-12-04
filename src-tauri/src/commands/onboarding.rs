use tauri::AppHandle;

use crate::core::Result;
pub use crate::onboarding::{
    LegacyImportSelection, OnboardingLegacyDataDetection, OnboardingLegacyImportResult,
};
use crate::settings::Settings;

#[tauri::command]
pub async fn open_onboarding(app: AppHandle) -> Result<()> {
    crate::onboarding::open_onboarding(&app)
}

#[tauri::command]
pub async fn set_onboarding_step(app: AppHandle, step: u32) -> Result<Settings> {
    crate::onboarding::set_onboarding_step(&app, step)
}

#[tauri::command]
pub async fn finish_onboarding(app: AppHandle) -> Result<Settings> {
    crate::onboarding::finish_onboarding(&app)
}

#[tauri::command]
pub async fn detect_legacy_data(app: AppHandle) -> Result<OnboardingLegacyDataDetection> {
    crate::onboarding::detect_legacy_data(&app).await
}

#[tauri::command]
pub async fn import_legacy_data(
    app: AppHandle,
    types: Vec<LegacyImportSelection>,
) -> Result<OnboardingLegacyImportResult> {
    crate::onboarding::import_legacy_data(&app, types).await
}
