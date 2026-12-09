use std::path::{Path, PathBuf};
use std::sync::Arc;

use ju_core::features::config::model::{
    AppConfig, LanguageOutputMode, ScreenPoint, TranscriptionRecord,
};
use ju_core::features::config::service::{
    resolve_badge_drag_position, validate_config, validate_path_lexical,
};
use ju_core::features::glossary::model::VoiceGlossary;
use ju_core::features::routing::model::TargetOs;
use ju_core::shared::error::{JuError, JuResult};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, State, WebviewWindow};

use crate::infra::audio_capture::AudioDeviceInfo;
use crate::infra::orchestrator::{AppState, Orchestrator};
use crate::infra::os_adapter::parse_hotkey_binding;
use crate::infra::whisper_engine::ComputeBackend;
use crate::presentation::badge::{
    badge_view_model_from_state, position_badge_window, BadgeViewModel, BADGE_STATE_EVENT,
    STATUS_UPDATED_EVENT,
};
use crate::presentation::mask_sensitive_text;
use crate::presentation::tray::sync_language_output_checks;

/// Hook for re-registering global hotkeys when `AppConfig.hotkey` changes.
pub trait HotkeyReloader: Send + Sync {
    fn register_hotkey(&self, spec: &str) -> JuResult<()>;
}

/// Hook for reloading, switching, or stopping the watched `voice-glossary.yaml` path.
pub trait GlossaryReloader: Send + Sync {
    fn reload_glossary_path(&self, path: &str) -> JuResult<VoiceGlossary>;
    fn stop_watching(&self) -> JuResult<()>;
}

/// Summary of a single application mode defined in `voice-glossary.yaml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlossaryModeSummary {
    pub mode_name: String,
    pub apps: Vec<String>,
}

/// Summary of the currently loaded Toranomaki glossary for the settings UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlossarySummary {
    pub glossary_path: String,
    pub term_count: usize,
    pub modes: Vec<GlossaryModeSummary>,
}

/// Result returned when reloading or loading a GGUF Whisper model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReloadModelResult {
    pub backend: ComputeBackend,
    pub model_path: String,
}

/// Result returned when loading or reloading the PLaMo translation GGUF model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReloadTranslationModelResult {
    /// Home-directory-masked path of the loaded translation model.
    pub model_path: String,
}

/// Current runtime status and accessibility guidance exposed to the UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppStatus {
    pub state: AppState,
    pub badge: BadgeViewModel,
    pub target_os: String,
    pub accessibility_ok: bool,
    pub accessibility_guidance: Option<String>,
    pub model_loaded: bool,
    pub model_backend: Option<ComputeBackend>,
    pub translation_model_loaded: bool,
    pub default_language_output: LanguageOutputMode,
    pub last_error: Option<String>,
}

/// Thin Presentation-layer controller delegating validation to `ju-core` and actions to [`Orchestrator`].
pub struct AppController {
    orchestrator: Arc<Orchestrator>,
    exe_path: PathBuf,
    home_dirs: Vec<String>,
    hotkey_reloader: Option<Arc<dyn HotkeyReloader>>,
    glossary_reloader: Option<Arc<dyn GlossaryReloader>>,
    launched_at_login: bool,
}

impl AppController {
    /// Creates an [`AppController`] wrapping an [`Orchestrator`].
    pub fn new(orchestrator: Arc<Orchestrator>, exe_path: PathBuf, home_dirs: Vec<String>) -> Self {
        Self {
            orchestrator,
            exe_path,
            home_dirs,
            hotkey_reloader: None,
            glossary_reloader: None,
            launched_at_login: false,
        }
    }

    /// Marks this process as launched by OS login startup, so the settings window stays hidden.
    pub fn with_launched_at_login(mut self, launched_at_login: bool) -> Self {
        self.launched_at_login = launched_at_login;
        self
    }

    /// Whether the settings window should appear once the UI has loaded the config.
    pub fn show_window_on_launch(&self) -> bool {
        !self.launched_at_login
    }

    /// Attaches runtime reloaders for global hotkeys and glossary file watching.
    pub fn with_reloaders(
        mut self,
        hotkey_reloader: Option<Arc<dyn HotkeyReloader>>,
        glossary_reloader: Option<Arc<dyn GlossaryReloader>>,
    ) -> Self {
        self.hotkey_reloader = hotkey_reloader;
        self.glossary_reloader = glossary_reloader;
        self
    }

    /// Returns a reference to the underlying [`Orchestrator`].
    pub fn orchestrator(&self) -> &Arc<Orchestrator> {
        &self.orchestrator
    }

    /// Returns the configured home directory prefixes masked in diagnostics/errors.
    pub fn home_dirs(&self) -> &[String] {
        &self.home_dirs
    }

    /// Returns a snapshot of the active [`AppConfig`].
    pub fn get_config(&self) -> AppConfig {
        self.orchestrator.config()
    }

    /// Persists where the user dropped the status badge.
    pub fn save_badge_drag_position(&self, point: ScreenPoint) -> JuResult<()> {
        let mut updated = self.orchestrator.config();
        updated.badge_drag_position = Some(point);
        self.orchestrator.update_config(updated)
    }

    /// Re-applies `startup_enabled` to the OS with the running exe path, fixing drift and moves.
    pub fn reconcile_startup_registration(&self) -> JuResult<()> {
        let enabled = self.orchestrator.config().startup_enabled;
        self.orchestrator
            .sync_startup_enabled(enabled, &self.exe_path)
    }

    /// Validates and persists `new_config`, syncing OS startup, hotkey, and glossary watchers.
    ///
    /// When `translation_model_path` is empty, a non-Japanese `default_language_output` is
    /// normalized to [`LanguageOutputMode::JapaneseOnly`] before persisting (translation
    /// cannot run without a model). Per-mode `mode_behaviors` overrides are left untouched.
    pub fn save_config(&self, mut new_config: AppConfig) -> JuResult<AppConfig> {
        if new_config.translation_model_path.trim().is_empty()
            && new_config.default_language_output != LanguageOutputMode::JapaneseOnly
        {
            new_config.default_language_output = LanguageOutputMode::JapaneseOnly;
        }
        validate_config(&new_config)?;
        parse_hotkey_binding(&new_config.hotkey)?;

        let prev = self.orchestrator.config();
        new_config.badge_drag_position =
            resolve_badge_drag_position(prev.badge_drag_position, new_config.badge_drag_position);
        let glossary_changed = new_config.glossary_path != prev.glossary_path;
        let pending_glossary = if glossary_changed && !new_config.glossary_path.trim().is_empty() {
            if let Some(reloader) = &self.glossary_reloader {
                match reloader.reload_glossary_path(&new_config.glossary_path) {
                    Ok(glossary) => Some(glossary),
                    Err(err) => {
                        self.orchestrator
                            .record_error(mask_sensitive_text(&err.to_string(), &self.home_dirs));
                        return Err(err);
                    }
                }
            } else {
                None
            }
        } else {
            None
        };

        if new_config.startup_enabled != prev.startup_enabled {
            self.orchestrator
                .sync_startup_enabled(new_config.startup_enabled, &self.exe_path)?;
        }

        self.orchestrator.update_config(new_config.clone())?;

        if !prev.translation_model_path.trim().is_empty()
            && new_config.translation_model_path.trim().is_empty()
        {
            self.orchestrator.unload_translation_model();
        }

        if new_config.hotkey != prev.hotkey {
            if let Some(reloader) = &self.hotkey_reloader {
                if let Err(err) = reloader.register_hotkey(&new_config.hotkey) {
                    self.orchestrator
                        .record_error(mask_sensitive_text(&err.to_string(), &self.home_dirs));
                    return Err(err);
                }
            }
        }

        if glossary_changed {
            if new_config.glossary_path.trim().is_empty() {
                if let Some(reloader) = &self.glossary_reloader {
                    if let Err(err) = reloader.stop_watching() {
                        self.orchestrator
                            .record_error(mask_sensitive_text(&err.to_string(), &self.home_dirs));
                        return Err(err);
                    }
                }
                self.orchestrator.update_glossary(VoiceGlossary::default());
            } else if let Some(glossary) = pending_glossary {
                self.orchestrator.update_glossary(glossary);
            }
        }

        self.orchestrator.clear_error();
        Ok(new_config)
    }

    /// Loads or reloads the configured Whisper GGUF model.
    pub fn reload_model(&self) -> JuResult<ReloadModelResult> {
        let model_path = self.orchestrator.config().model_path;
        if model_path.trim().is_empty() {
            let msg = "model_path is empty; specify a GGUF file before reloading".to_string();
            self.orchestrator.record_error(msg.clone());
            return Err(JuError::ValidationError(msg));
        }

        let already_loaded_same = self
            .orchestrator
            .loaded_model_path()
            .and_then(|p| p.to_str().map(str::to_string))
            .is_some_and(|loaded| loaded == model_path);

        let backend = if already_loaded_same {
            self.orchestrator.reload_model()?
        } else {
            self.orchestrator.load_model(&model_path)?
        };

        let resolved_display = self
            .orchestrator
            .loaded_model_path()
            .and_then(|p| p.to_str().map(str::to_string))
            .unwrap_or(model_path);

        Ok(ReloadModelResult {
            backend,
            model_path: mask_sensitive_text(&resolved_display, &self.home_dirs),
        })
    }

    /// Loads or reloads the configured PLaMo translation GGUF model (restarting `llama-server`).
    pub fn reload_translation_model(&self) -> JuResult<ReloadTranslationModelResult> {
        let config = self.orchestrator.config();
        let model_path = config.translation_model_path;
        if model_path.trim().is_empty() {
            let msg = "translation_model_path is empty; specify a PLaMo GGUF file before reloading"
                .to_string();
            self.orchestrator.record_error(msg.clone());
            return Err(JuError::ValidationError(msg));
        }

        if let Err(err) = self
            .orchestrator
            .load_translation_model(&model_path, config.llama_server_path.as_deref())
        {
            self.orchestrator
                .record_error(mask_sensitive_text(&err.to_string(), &self.home_dirs));
            return Err(err);
        }

        let resolved_display = self
            .orchestrator
            .loaded_translation_model_path()
            .and_then(|p| p.to_str().map(str::to_string))
            .unwrap_or(model_path);

        Ok(ReloadTranslationModelResult {
            model_path: mask_sensitive_text(&resolved_display, &self.home_dirs),
        })
    }

    /// Initial non-blocking startup load of the configured translation model.
    ///
    /// Does nothing when `translation_model_path` is empty. On success, unrelated errors are
    /// kept as they are (nothing stale is restored either). On failure, the masked error is
    /// recorded, and the state moves to `Error` only when no recording session is active.
    pub fn load_translation_model_on_startup(&self) -> JuResult<()> {
        let config = self.orchestrator.config();
        let model_path = config.translation_model_path;
        if model_path.trim().is_empty() {
            return Ok(());
        }
        let res = self
            .orchestrator
            .load_translation_model_quietly(&model_path, config.llama_server_path.as_deref());
        if let Err(err) = &res {
            self.orchestrator
                .record_error_if_inactive(mask_sensitive_text(&err.to_string(), &self.home_dirs));
        }
        res
    }

    /// Initial non-blocking startup load of the configured Whisper model.
    ///
    /// Does nothing when `model_path` is empty, keeps unrelated errors intact on success,
    /// and transitions to `Error` on failure only when no recording session is active.
    pub fn load_model_on_startup(&self) -> JuResult<()> {
        let model_path = self.orchestrator.config().model_path;
        if model_path.trim().is_empty() {
            return Ok(());
        }
        let res = self.orchestrator.load_model_quietly(&model_path);
        if let Err(err) = &res {
            self.orchestrator
                .record_error_if_inactive(mask_sensitive_text(&err.to_string(), &self.home_dirs));
        }
        res.map(|_| ())
    }

    /// Stops the `llama-server` child process and releases the translation model, then
    /// switches the global `default_language_output` back to [`LanguageOutputMode::JapaneseOnly`]
    /// (persisted to `config.json`) so the next recording does not fail on a missing model.
    ///
    /// Per-mode `mode_behaviors` overrides are intentionally left untouched.
    /// Returns the (possibly updated) active configuration.
    pub fn unload_translation_model(&self) -> JuResult<AppConfig> {
        self.orchestrator.unload_translation_model();
        let mut config = self.orchestrator.config();
        if config.default_language_output == LanguageOutputMode::JapaneseOnly {
            return Ok(config);
        }
        config.default_language_output = LanguageOutputMode::JapaneseOnly;
        if let Err(err) = self.orchestrator.update_config(config.clone()) {
            self.orchestrator
                .record_error(mask_sensitive_text(&err.to_string(), &self.home_dirs));
            return Err(err);
        }
        Ok(config)
    }

    /// Stops the `llama-server` child process on application shutdown without touching
    /// the persisted configuration.
    pub fn shutdown_translation_engine(&self) {
        self.orchestrator.unload_translation_model();
    }

    /// Updates and persists the global default [`LanguageOutputMode`].
    pub fn set_default_language_output(&self, mode: LanguageOutputMode) -> JuResult<AppConfig> {
        let mut updated = self.orchestrator.config();
        updated.default_language_output = mode;
        self.orchestrator.update_config(updated.clone())?;
        Ok(updated)
    }

    /// Lists available audio input devices.
    pub fn list_input_devices(&self) -> JuResult<Vec<AudioDeviceInfo>> {
        self.orchestrator.list_input_devices()
    }

    /// Returns a summary of the active Toranomaki glossary and resolved mode list.
    pub fn get_glossary_summary(&self) -> GlossarySummary {
        let config = self.orchestrator.config();
        let glossary = self.orchestrator.glossary();

        let mut modes: Vec<GlossaryModeSummary> = glossary
            .app_modes
            .into_iter()
            .map(|(mode_name, apps)| GlossaryModeSummary { mode_name, apps })
            .collect();
        modes.sort_by(|a, b| a.mode_name.cmp(&b.mode_name));

        GlossarySummary {
            glossary_path: config.glossary_path,
            term_count: glossary.terms.len(),
            modes,
        }
    }

    /// Returns up to 20 recent transcription history records (newest first).
    pub fn get_history(&self) -> JuResult<Vec<TranscriptionRecord>> {
        self.orchestrator.history()
    }

    /// Builds a sanitized diagnostic report containing OS, model, glossary, and error state.
    ///
    /// Home directory paths and URL credentials are masked, and transcription text is never included.
    pub fn get_diagnostics(&self) -> String {
        let status = self.get_status();
        let config = self.orchestrator.config();
        let glossary = self.orchestrator.glossary();

        let model_path_masked = if config.model_path.trim().is_empty() {
            "(not configured)".to_string()
        } else {
            mask_sensitive_text(&config.model_path, &self.home_dirs)
        };
        let glossary_path_masked = if config.glossary_path.trim().is_empty() {
            "(not configured)".to_string()
        } else {
            mask_sensitive_text(&config.glossary_path, &self.home_dirs)
        };
        let translation_model_path_masked = if config.translation_model_path.trim().is_empty() {
            "(not configured)".to_string()
        } else {
            mask_sensitive_text(&config.translation_model_path, &self.home_dirs)
        };
        let llama_server_path_masked = match config.llama_server_path.as_deref() {
            Some(path) if !path.trim().is_empty() => mask_sensitive_text(path, &self.home_dirs),
            _ => "(auto-detect)".to_string(),
        };
        let backend_str = status
            .model_backend
            .map(|b| format!("{b:?}").to_ascii_lowercase())
            .unwrap_or_else(|| "none".to_string());
        let last_err_str = status.last_error.unwrap_or_else(|| "none".to_string());
        let accessibility_str = if status.accessibility_ok {
            "granted".to_string()
        } else {
            "missing".to_string()
        };

        [
            format!("app_version: {}", env!("CARGO_PKG_VERSION")),
            format!("target_os: {}", status.target_os),
            format!("state: {}", status.badge.kind),
            format!("accessibility: {accessibility_str}"),
            format!("model_loaded: {}", status.model_loaded),
            format!("model_backend: {backend_str}"),
            format!("model_path: {model_path_masked}"),
            format!(
                "translation_model_loaded: {}",
                status.translation_model_loaded
            ),
            format!("translation_model_path: {translation_model_path_masked}"),
            format!("llama_server_path: {llama_server_path_masked}"),
            format!(
                "default_language_output: {:?}",
                config.default_language_output
            ),
            format!(
                "translation_target_lang: {}",
                config.translation_target_lang
            ),
            format!("glossary_path: {glossary_path_masked}"),
            format!("glossary_terms: {}", glossary.terms.len()),
            format!("glossary_modes: {}", glossary.app_modes.len()),
            format!("trigger_mode: {:?}", config.trigger_mode),
            format!("badge_position: {:?}", config.badge_position),
            format!("badge_drag_position: {:?}", config.badge_drag_position),
            format!("default_output: {:?}", config.default_output_destination),
            format!(
                "allow_external_endpoints: {}",
                config.allow_external_endpoints
            ),
            format!("last_error: {last_err_str}"),
        ]
        .join("\n")
    }

    /// Returns current runtime state, badge view model, model status, and accessibility status.
    pub fn get_status(&self) -> AppStatus {
        let state = self.orchestrator.state();
        let badge = badge_view_model_from_state(&state, &self.home_dirs);
        let target_os = self.orchestrator.target_os();
        let target_os_label = match target_os {
            TargetOs::Windows => "windows",
            TargetOs::MacOs => "macos",
            TargetOs::Other => "other",
        }
        .to_string();

        let (accessibility_ok, accessibility_guidance) = match self
            .orchestrator
            .check_accessibility_permission()
        {
            Ok(()) => (true, None),
            Err(err) => {
                let guidance = if target_os == TargetOs::MacOs {
                    format!(
                            "macOS アクセシビリティ権限が必要です。「システム設定 > プライバシーとセキュリティ > アクセシビリティ」で ju を許可してください ({})",
                            mask_sensitive_text(&err.to_string(), &self.home_dirs)
                        )
                } else {
                    mask_sensitive_text(&err.to_string(), &self.home_dirs)
                };
                (false, Some(guidance))
            }
        };

        let model_backend = self.orchestrator.active_backend();
        let model_loaded = self.orchestrator.loaded_model_path().is_some();
        let translation_model_loaded = self.orchestrator.is_translation_model_loaded();
        let default_language_output = self.orchestrator.config().default_language_output;
        let last_error = self
            .orchestrator
            .last_error()
            .map(|msg| mask_sensitive_text(&msg, &self.home_dirs));

        AppStatus {
            state,
            badge,
            target_os: target_os_label,
            accessibility_ok,
            accessibility_guidance,
            model_loaded,
            model_backend,
            translation_model_loaded,
            default_language_output,
            last_error,
        }
    }
}

/// Emits current badge and full status events to all Tauri windows and syncs tray check marks.
pub fn emit_status_events(app: &AppHandle, controller: &AppController) {
    let status = controller.get_status();
    sync_language_output_checks(app, &status.default_language_output, false);
    let _ = app.emit(BADGE_STATE_EVENT, &status.badge);
    let _ = app.emit(STATUS_UPDATED_EVENT, &status);
}

fn map_cmd_err(err: JuError, home_dirs: &[String]) -> String {
    mask_sensitive_text(&err.to_string(), home_dirs)
}

#[tauri::command]
pub fn get_config(controller: State<'_, Arc<AppController>>) -> AppConfig {
    controller.get_config()
}

#[tauri::command]
pub fn save_config(
    app: AppHandle,
    controller: State<'_, Arc<AppController>>,
    config: AppConfig,
) -> Result<AppConfig, String> {
    let saved = controller
        .save_config(config)
        .map_err(|err| map_cmd_err(err, controller.home_dirs()))?;
    position_badge_window(&app, &saved);
    emit_status_events(&app, &controller);
    Ok(saved)
}

#[tauri::command]
pub fn reload_model(
    app: AppHandle,
    controller: State<'_, Arc<AppController>>,
) -> Result<ReloadModelResult, String> {
    let res = controller.reload_model().map_err(|err| {
        emit_status_events(&app, &controller);
        map_cmd_err(err, controller.home_dirs())
    })?;
    emit_status_events(&app, &controller);
    Ok(res)
}

#[tauri::command]
pub async fn reload_translation_model(
    app: AppHandle,
    controller: State<'_, Arc<AppController>>,
) -> Result<ReloadTranslationModelResult, String> {
    let worker = Arc::clone(&controller);
    let joined =
        tauri::async_runtime::spawn_blocking(move || worker.reload_translation_model()).await;
    emit_status_events(&app, &controller);
    match joined {
        Ok(res) => res.map_err(|err| map_cmd_err(err, controller.home_dirs())),
        Err(err) => Err(format!("translation model reload task failed: {err}")),
    }
}

#[tauri::command]
pub fn unload_translation_model(
    app: AppHandle,
    controller: State<'_, Arc<AppController>>,
) -> Result<AppConfig, String> {
    let res = controller
        .unload_translation_model()
        .map_err(|err| map_cmd_err(err, controller.home_dirs()));
    let applied = controller.get_config().default_language_output;
    sync_language_output_checks(&app, &applied, true);
    emit_status_events(&app, &controller);
    res
}

#[tauri::command]
pub fn set_default_language_output(
    app: AppHandle,
    controller: State<'_, Arc<AppController>>,
    mode: LanguageOutputMode,
) -> Result<AppConfig, String> {
    let res = controller
        .set_default_language_output(mode)
        .map_err(|err| map_cmd_err(err, controller.home_dirs()));
    emit_status_events(&app, &controller);
    res
}

#[tauri::command]
pub fn list_input_devices(
    controller: State<'_, Arc<AppController>>,
) -> Result<Vec<AudioDeviceInfo>, String> {
    controller
        .list_input_devices()
        .map_err(|err| map_cmd_err(err, controller.home_dirs()))
}

#[tauri::command]
pub fn get_glossary_summary(controller: State<'_, Arc<AppController>>) -> GlossarySummary {
    controller.get_glossary_summary()
}

#[tauri::command]
pub fn get_history(
    controller: State<'_, Arc<AppController>>,
) -> Result<Vec<TranscriptionRecord>, String> {
    controller
        .get_history()
        .map_err(|err| map_cmd_err(err, controller.home_dirs()))
}

#[tauri::command]
pub fn get_diagnostics(controller: State<'_, Arc<AppController>>) -> String {
    controller.get_diagnostics()
}

#[tauri::command]
pub fn get_status(controller: State<'_, Arc<AppController>>) -> AppStatus {
    controller.get_status()
}

#[tauri::command]
pub fn show_window_on_launch(controller: State<'_, Arc<AppController>>) -> bool {
    controller.show_window_on_launch()
}

fn resolve_dialog_start_dir(initial_path: Option<&str>) -> Option<PathBuf> {
    let trimmed = initial_path?.trim();
    if trimmed.is_empty() || validate_path_lexical(trimmed, "initial_path").is_err() {
        return None;
    }

    let path = Path::new(trimmed);
    if path.is_dir() {
        return Some(path.to_path_buf());
    }

    path.parent()
        .filter(|parent| parent.is_dir())
        .map(Path::to_path_buf)
}

async fn pick_single_file(
    window: WebviewWindow,
    title: &str,
    filter_name: &str,
    extensions: &[&str],
    initial_path: Option<String>,
) -> Result<Option<String>, String> {
    let mut dialog = rfd::AsyncFileDialog::new()
        .set_title(title)
        .add_filter(filter_name, extensions)
        .add_filter("All Files", &["*"])
        .set_parent(&window);

    if let Some(start_dir) = resolve_dialog_start_dir(initial_path.as_deref()) {
        dialog = dialog.set_directory(start_dir);
    }

    let handle = dialog.pick_file().await;
    Ok(handle.map(|file| file.path().to_string_lossy().into_owned()))
}

#[tauri::command]
pub async fn pick_model_file(
    window: WebviewWindow,
    initial_path: Option<String>,
) -> Result<Option<String>, String> {
    pick_single_file(
        window,
        "Whisper モデルを選択 (GGML .bin)",
        "Whisper Model (*.bin, *.gguf)",
        &["bin", "gguf"],
        initial_path,
    )
    .await
}

#[tauri::command]
pub async fn pick_glossary_file(
    window: WebviewWindow,
    initial_path: Option<String>,
) -> Result<Option<String>, String> {
    pick_single_file(
        window,
        "Toranomaki 辞書 (YAML) を選択",
        "YAML Glossary",
        &["yaml", "yml"],
        initial_path,
    )
    .await
}

#[tauri::command]
pub async fn pick_translation_model_file(
    window: WebviewWindow,
    initial_path: Option<String>,
) -> Result<Option<String>, String> {
    pick_single_file(
        window,
        "翻訳モデルを選択 (PLaMo 3 Translate GGUF)",
        "PLaMo Translate Model (*.gguf)",
        &["gguf"],
        initial_path,
    )
    .await
}

#[tauri::command]
pub async fn pick_llama_server_file(
    window: WebviewWindow,
    initial_path: Option<String>,
) -> Result<Option<String>, String> {
    let extensions: &[&str] = if cfg!(windows) { &["exe"] } else { &["*"] };
    pick_single_file(
        window,
        "llama-server 実行ファイルを選択",
        "llama-server",
        extensions,
        initial_path,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::resolve_dialog_start_dir;
    use crate::infra::os_adapter::parse_hotkey_binding;

    #[test]
    fn resolve_dialog_start_dir_handles_files_dirs_missing_and_traversal() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file_path = dir.path().join("model.gguf");
        std::fs::write(&file_path, b"gguf").expect("write dummy file");

        assert_eq!(
            resolve_dialog_start_dir(Some(file_path.to_str().expect("utf8"))),
            Some(dir.path().to_path_buf())
        );
        assert_eq!(
            resolve_dialog_start_dir(Some(dir.path().to_str().expect("utf8"))),
            Some(dir.path().to_path_buf())
        );

        let missing_path = dir.path().join("nonexistent_dir").join("model.gguf");
        assert_eq!(
            resolve_dialog_start_dir(Some(missing_path.to_str().expect("utf8"))),
            None
        );

        assert_eq!(resolve_dialog_start_dir(Some("../secret/model.gguf")), None);
        assert_eq!(resolve_dialog_start_dir(Some("   ")), None);
        assert_eq!(resolve_dialog_start_dir(None), None);
    }

    #[test]
    fn ui_recorder_hotkey_specs_parse_cleanly() {
        for spec in [
            "Alt+Space",
            "Ctrl+Shift+A",
            "Super+Alt+9",
            "F9",
            "Ctrl+Backquote",
            "Ctrl+ArrowUp",
            "Numpad0",
        ] {
            parse_hotkey_binding(spec).unwrap_or_else(|err| {
                panic!("expected '{spec}' to parse as a valid hotkey: {err}");
            });
        }
    }

    /// Single-modifier specs the UI recorder produces (either side, or a side chosen
    /// by the key pressed). They are a Windows-only feature (low-level keyboard hook).
    const UI_RECORDER_MODIFIER_ONLY_SPECS: [&str; 9] = [
        "Ctrl",
        "LeftCtrl",
        "RightCtrl",
        "Alt",
        "LeftAlt",
        "RightAlt",
        "Shift",
        "LeftShift",
        "RightShift",
    ];

    #[cfg(target_os = "windows")]
    #[test]
    fn ui_recorder_modifier_only_specs_parse_on_windows() {
        for spec in UI_RECORDER_MODIFIER_ONLY_SPECS {
            match parse_hotkey_binding(spec) {
                Ok(crate::infra::os_adapter::ParsedHotkey::ModifierOnly(_)) => {}
                other => {
                    panic!("expected '{spec}' to parse as a modifier-only hotkey, got {other:?}")
                }
            }
        }
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn ui_recorder_modifier_only_specs_are_rejected_off_windows() {
        for spec in UI_RECORDER_MODIFIER_ONLY_SPECS {
            match parse_hotkey_binding(spec) {
                Err(ju_core::shared::error::JuError::ValidationError(msg)) => assert!(
                    msg.contains("modifier-only"),
                    "unexpected message for '{spec}': {msg}"
                ),
                other => panic!("expected '{spec}' to be rejected off Windows, got {other:?}"),
            }
        }
    }
}
