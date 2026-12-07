//! ju application library boundary (Presentation and Infra layers).

pub mod infra;
pub mod presentation;

pub use ju_core;

use ju_core::features::config::model::AppConfig;
use ju_core::features::config::service::validate_config;
use ju_core::shared::error::JuResult;

/// Minimal entry point used until Tauri v2 integration in Phase 4.
pub fn run() -> JuResult<()> {
    let config = AppConfig::default();
    validate_config(&config)
}
