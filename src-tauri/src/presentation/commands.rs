use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ju_core::features::config::model::{
    AppConfig, LanguageOutputMode, ScreenPoint, TranscriptionRecord,
};
use ju_core::features::config::service::{
    resolve_badge_drag_position, validate_config, validate_path_lexical,
};
use ju_core::features::glossary::edit::{looks_like_display_name, EditOutcome};
use ju_core::features::glossary::model::{AliasScope, VoiceGlossary};
use ju_core::features::glossary::service::resolve_alias_scope;
use ju_core::features::routing::model::TargetOs;
use ju_core::features::training::model::{StockedUtterance, TrainabilityIssue};
use ju_core::features::training::service::{check_trainable_duration, validate_utterance_id};
use ju_core::shared::error::{JuError, JuResult};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};

use crate::infra::audio_capture::AudioDeviceInfo;
use crate::infra::audio_playback::PlaybackFinishCallback;
use crate::infra::llama_server_install;
use crate::infra::model_download::{self, ModelPreset};
use crate::infra::orchestrator::{AppCandidates, AppState, Orchestrator, QuickRegisterContext};
use crate::infra::os_adapter::{parse_hotkey_binding, validate_quick_register_hotkey};
use crate::infra::storage::active_build_variant;
use crate::infra::training_store::AudioSource;
use crate::infra::whisper_engine::ComputeBackend;
use crate::presentation::badge::{
    badge_view_model_from_state, position_badge_window, BadgeViewModel, BADGE_STATE_EVENT,
    STATUS_UPDATED_EVENT,
};
use crate::presentation::mask_sensitive_text;
use crate::presentation::tray::sync_language_output_checks;

/// Tauri event emitted when training audio playback finishes or fails.
pub const TRAINING_PLAYBACK_ENDED_EVENT: &str = "ju://training-playback-ended";

/// Tauri event emitted when the glossary is updated from the UI or watcher.
pub const GLOSSARY_UPDATED_EVENT: &str = "ju:glossary-updated";

/// Tauri event emitted to initialize the quick glossary popup with a context.
pub const QUICK_GLOSSARY_OPEN_EVENT: &str = "ju:quick-glossary-open";

const SELECTION_POLL_ATTEMPTS: usize = 10;
const SELECTION_POLL_INTERVAL: Duration = Duration::from_millis(15);

/// Payload emitted with [`TRAINING_PLAYBACK_ENDED_EVENT`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TrainingPlaybackEndedPayload {
    pub error: Option<String>,
}

/// Hook for re-registering global hotkeys when `AppConfig` hotkey settings change.
pub trait HotkeyReloader: Send + Sync {
    fn register_hotkey(&self, spec: &str) -> JuResult<()>;
    fn register_quick_register_hotkey(&self, _spec: &str) -> JuResult<()> {
        Ok(())
    }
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

/// Result returned when loading or reloading a speech recognition model.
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
    pub app_version: String,
    pub build_variant: String,
    pub build_commit: Option<String>,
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

/// One row of the 24-hour utterance log shown in the training tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogItemView {
    pub id: String,
    pub recorded_at: String,
    pub duration_ms: u64,
    pub source_text: String,
    pub stockable: bool,
    pub reason: Option<String>,
    pub stocked: bool,
    pub has_audio: bool,
}

/// Counts shown at the top of the training stock list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrainingSummaryView {
    pub log_count: usize,
    pub stock_count: usize,
    pub unexported_count: usize,
    pub total_duration_ms: u64,
}

/// Result of a dataset export shown in the training tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportResultView {
    pub dir: String,
    pub count: usize,
    pub train_count: usize,
    pub validation_count: usize,
    pub total_duration_ms: u64,
}

/// One alias paired with its effective replacement scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TermAliasView {
    pub text: String,
    pub scope: AliasScope,
}

/// One glossary entry in the dictionary tab (entries sharing a `term` stay separate rows).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TermView {
    pub term: String,
    pub aliases: Vec<String>,
    pub alias_entries: Vec<TermAliasView>,
    pub context_only: bool,
    pub note: Option<String>,
}

/// One app of a glossary mode; `maybe_unmatched` marks names ju may not match on Windows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModeAppView {
    pub name: String,
    pub maybe_unmatched: bool,
}

/// One glossary mode with its apps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModeView {
    pub name: String,
    pub apps: Vec<ModeAppView>,
}

/// Result of a glossary save shown with `setFeedback`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditResultView {
    pub warnings: Vec<String>,
    pub merged_into_existing: bool,
}

impl From<EditOutcome> for EditResultView {
    fn from(outcome: EditOutcome) -> Self {
        Self {
            warnings: outcome.warnings,
            merged_into_existing: outcome.merged_into_existing,
        }
    }
}

fn require_non_empty(value: &str, label: &str) -> JuResult<()> {
    if value.trim().is_empty() {
        return Err(JuError::ValidationError(format!(
            "{label}を入力してください"
        )));
    }
    Ok(())
}

const REASON_TOO_SHORT: &str = "短すぎます";
const REASON_TOO_LONG: &str = "30 秒を超えています";
const REASON_NO_AUDIO: &str = "音声がありません";
const UNREADABLE: &str = "読み込めません";

fn unstockable_reason(duration_ms: u64, has_audio: bool) -> Option<String> {
    match check_trainable_duration(duration_ms) {
        Err(TrainabilityIssue::TooShort) => Some(REASON_TOO_SHORT.to_string()),
        Err(TrainabilityIssue::TooLong) => Some(REASON_TOO_LONG.to_string()),
        Ok(()) if !has_audio => Some(REASON_NO_AUDIO.to_string()),
        Ok(()) => None,
    }
}

fn validate_parent_dir(parent_dir: &str) -> JuResult<()> {
    if parent_dir.trim().is_empty() {
        return Err(JuError::ValidationError(
            "parent_dir must not be empty".to_string(),
        ));
    }
    validate_path_lexical(parent_dir, "parent_dir")
}

fn parse_audio_source(source: &str) -> JuResult<AudioSource> {
    match source {
        "log" => Ok(AudioSource::Log),
        "stock" => Ok(AudioSource::Stock),
        _ => Err(JuError::ValidationError(
            "audio source must be \"log\" or \"stock\"".to_string(),
        )),
    }
}

/// Thin Presentation-layer controller delegating validation to `ju-core` and actions to [`Orchestrator`].
pub struct AppController {
    orchestrator: Arc<Orchestrator>,
    exe_path: PathBuf,
    home_dirs: Vec<String>,
    hotkey_reloader: Option<Arc<dyn HotkeyReloader>>,
    glossary_reloader: Option<Arc<dyn GlossaryReloader>>,
    launched_at_login: bool,
    quick_register_context: Mutex<QuickRegisterContext>,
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
            quick_register_context: Mutex::new(QuickRegisterContext::default()),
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
        validate_quick_register_hotkey(&new_config.quick_register_hotkey)?;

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

        if (!prev.translation_model_path.trim().is_empty()
            && new_config.translation_model_path.trim().is_empty())
            || (prev.default_language_output != LanguageOutputMode::JapaneseOnly
                && new_config.default_language_output == LanguageOutputMode::JapaneseOnly)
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

        if new_config.quick_register_hotkey != prev.quick_register_hotkey {
            if let Some(reloader) = &self.hotkey_reloader {
                if let Err(err) =
                    reloader.register_quick_register_hotkey(&new_config.quick_register_hotkey)
                {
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
        if matches!(self.orchestrator.state(), AppState::Preparing) {
            return Err(JuError::InferenceError("音声入力を準備中です".to_string()));
        }
        let model_path = self.orchestrator.config().model_path;
        if model_path.trim().is_empty() {
            let msg = "model_path is empty; specify a speech recognition model before reloading"
                .to_string();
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
    /// Skips loading for Japanese-only output or an empty model path. Unrelated errors are
    /// kept as they are (nothing stale is restored either). On failure, the masked error is
    /// recorded, and the state moves to `Error` only when no recording session is active.
    pub fn load_translation_model_on_startup(&self) -> JuResult<()> {
        let res = self.orchestrator.load_translation_model_quietly();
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

    /// Persists Japanese-only output before stopping the translation server so that startup
    /// cannot reopen the model after this command completes.
    ///
    /// Per-mode `mode_behaviors` overrides are intentionally left untouched.
    /// Returns the (possibly updated) active configuration.
    pub fn unload_translation_model(&self) -> JuResult<AppConfig> {
        let mut config = self.orchestrator.config();
        if config.default_language_output != LanguageOutputMode::JapaneseOnly {
            config.default_language_output = LanguageOutputMode::JapaneseOnly;
            if let Err(err) = self.orchestrator.update_config(config.clone()) {
                self.orchestrator
                    .record_error(mask_sensitive_text(&err.to_string(), &self.home_dirs));
                return Err(err);
            }
        }
        self.orchestrator.unload_translation_model();
        Ok(config)
    }

    /// Stops the `llama-server` child process on application shutdown without touching
    /// the persisted configuration.
    pub fn shutdown_translation_engine(&self) {
        self.orchestrator.unload_translation_model();
    }

    /// Updates and persists the global default [`LanguageOutputMode`].
    pub fn set_default_language_output(&self, mode: LanguageOutputMode) -> JuResult<AppConfig> {
        if mode == LanguageOutputMode::JapaneseOnly {
            return self.unload_translation_model();
        }
        let mut updated = self.orchestrator.config();
        updated.default_language_output = mode;
        self.orchestrator.update_config(updated.clone())?;
        Ok(updated)
    }

    /// Lists available audio input devices.
    pub fn list_input_devices(&self) -> JuResult<Vec<AudioDeviceInfo>> {
        self.orchestrator.list_input_devices()
    }

    /// Lists available audio output devices.
    pub fn list_output_devices(&self) -> JuResult<Vec<AudioDeviceInfo>> {
        self.orchestrator.list_output_devices()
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

    /// Returns the utterance log (newest first) with stockability and stocked flags.
    pub fn get_training_log(&self) -> JuResult<Vec<LogItemView>> {
        let log = self.orchestrator.training_log()?;
        let stock = self.orchestrator.training_stock()?;
        Ok(log
            .into_iter()
            .map(|entry| {
                let reason = unstockable_reason(entry.duration_ms, entry.has_audio);
                let stocked = stock.iter().any(|item| item.id == entry.id);
                LogItemView {
                    stockable: reason.is_none(),
                    reason,
                    stocked,
                    has_audio: entry.has_audio,
                    id: entry.id,
                    recorded_at: entry.recorded_at,
                    duration_ms: entry.duration_ms,
                    source_text: entry.source_text,
                }
            })
            .collect())
    }

    /// Clears the utterance log, keeping the training stock.
    pub fn clear_training_log(&self) -> JuResult<()> {
        self.orchestrator.clear_training_log()
    }

    /// Stocks a logged utterance with the corrected `transcription`.
    pub fn stock_utterance(&self, id: &str, transcription: &str) -> JuResult<StockedUtterance> {
        validate_utterance_id(id)?;
        self.orchestrator.stock_utterance(id, transcription)
    }

    /// Returns the training stock (newest first).
    pub fn list_training_stock(&self) -> JuResult<Vec<StockedUtterance>> {
        self.orchestrator.training_stock()
    }

    /// Returns the WAV bytes of a logged (`"log"`) or stocked (`"stock"`) utterance.
    pub fn get_training_audio(&self, source: &str, id: &str) -> JuResult<Vec<u8>> {
        let source = parse_audio_source(source)?;
        validate_utterance_id(id)?;
        self.orchestrator.training_audio(source, id)
    }

    /// Plays a logged (`"log"`) or stocked (`"stock"`) utterance on `device_name`.
    pub fn play_training_audio(
        &self,
        source: &str,
        id: &str,
        device_name: Option<&str>,
        on_finish: Option<PlaybackFinishCallback>,
    ) -> JuResult<()> {
        let source = parse_audio_source(source)?;
        validate_utterance_id(id)?;
        self.orchestrator
            .play_training_audio(source, id, device_name, on_finish)
    }

    /// Stops any active training audio playback.
    pub fn stop_training_audio(&self) {
        self.orchestrator.stop_training_audio();
    }

    /// Updates the text of a stocked utterance.
    pub fn update_training_stock(&self, id: &str, transcription: &str) -> JuResult<()> {
        validate_utterance_id(id)?;
        self.orchestrator
            .update_training_transcription(id, transcription)
    }

    /// Deletes a stocked utterance and its audio.
    pub fn delete_training_stock(&self, id: &str) -> JuResult<()> {
        validate_utterance_id(id)?;
        self.orchestrator.delete_training_stock(id)
    }

    /// Returns log and stock counts plus the total stocked duration.
    pub fn get_training_summary(&self) -> JuResult<TrainingSummaryView> {
        let log_count = self.orchestrator.training_log()?.len();
        let summary = self.orchestrator.training_summary()?;
        Ok(TrainingSummaryView {
            log_count,
            stock_count: summary.count,
            unexported_count: summary.unexported_count,
            total_duration_ms: summary.total_duration_ms,
        })
    }

    /// Exports the stock as a new dataset folder inside `parent_dir`.
    pub fn export_training_data(
        &self,
        parent_dir: &str,
        only_unexported: bool,
    ) -> JuResult<ExportResultView> {
        validate_parent_dir(parent_dir)?;
        let res = self
            .orchestrator
            .export_training_data(Path::new(parent_dir), only_unexported)?;
        Ok(ExportResultView {
            dir: res.dir.to_string_lossy().into_owned(),
            count: res.count,
            train_count: res.train_count,
            validation_count: res.validation_count,
            total_duration_ms: res.total_duration_ms,
        })
    }

    /// Lists glossary entries in file order.
    pub fn list_glossary_terms(&self) -> Vec<TermView> {
        self.orchestrator
            .glossary()
            .terms
            .into_iter()
            .map(|t| {
                let alias_entries = t
                    .aliases
                    .iter()
                    .map(|alias| TermAliasView {
                        text: alias.clone(),
                        scope: resolve_alias_scope(&t, alias),
                    })
                    .collect();
                TermView {
                    term: t.term,
                    aliases: t.aliases,
                    alias_entries,
                    context_only: t.context_only,
                    note: t.note,
                }
            })
            .collect()
    }

    /// Lists glossary modes sorted by name.
    pub fn list_glossary_modes(&self) -> Vec<ModeView> {
        let windows = self.orchestrator.target_os() == TargetOs::Windows;
        let mut modes: Vec<ModeView> = self
            .orchestrator
            .glossary()
            .app_modes
            .into_iter()
            .map(|(name, apps)| ModeView {
                name,
                apps: apps
                    .into_iter()
                    .map(|app| ModeAppView {
                        maybe_unmatched: windows && looks_like_display_name(&app),
                        name: app,
                    })
                    .collect(),
            })
            .collect();
        modes.sort_by(|a, b| a.name.cmp(&b.name));
        modes
    }

    /// Returns notices for new aliases overlapping other terms (no write).
    pub fn check_glossary_aliases(&self, term: &str, aliases: &[String]) -> JuResult<Vec<String>> {
        if aliases.iter().all(|a| a.trim().is_empty()) {
            return Ok(Vec::new());
        }
        Ok(self
            .orchestrator
            .check_alias_collisions(term, aliases)?
            .into_iter()
            .map(|(other, text)| {
                format!(
                    "『{text}』（語『{other}』）と一部が重なります。長い言葉の中でも置き換わります"
                )
            })
            .collect())
    }

    /// Adds a term, or new aliases to an existing term.
    pub fn add_glossary_term(
        &self,
        term: &str,
        aliases: &[String],
        context_only: bool,
        note: &str,
    ) -> JuResult<EditResultView> {
        let scope = if context_only {
            AliasScope::ContextOnly
        } else {
            AliasScope::Global
        };
        self.add_glossary_term_with_scope(term, aliases, &scope, note)
    }

    /// Adds a term, or new aliases to an existing term, with an explicit [`AliasScope`].
    pub fn add_glossary_term_with_scope(
        &self,
        term: &str,
        aliases: &[String],
        scope: &AliasScope,
        note: &str,
    ) -> JuResult<EditResultView> {
        require_non_empty(term, "表記")?;
        if aliases.is_empty() {
            return Err(JuError::ValidationError(
                "別名を 1 つ以上入力してください".to_string(),
            ));
        }
        for alias in aliases {
            require_non_empty(alias, "別名")?;
        }
        self.orchestrator
            .add_glossary_term_with_scope(term, aliases, scope, note)
            .map(EditResultView::from)
    }

    /// Captures selection or clipboard context for quick registration and stores it.
    pub fn prepare_quick_register(&self, from_selection: bool) -> QuickRegisterContext {
        self.prepare_quick_register_with_polling(
            from_selection,
            SELECTION_POLL_ATTEMPTS,
            SELECTION_POLL_INTERVAL,
        )
    }

    /// Captures quick-register context with caller-specified polling (for deterministic tests).
    pub fn prepare_quick_register_with_polling(
        &self,
        from_selection: bool,
        poll_attempts: usize,
        poll_interval: Duration,
    ) -> QuickRegisterContext {
        let context = self.orchestrator.capture_quick_register_context(
            from_selection,
            poll_attempts,
            poll_interval,
        );
        match self.quick_register_context.lock() {
            Ok(mut guard) => *guard = context.clone(),
            Err(poisoned) => *poisoned.into_inner() = context.clone(),
        }
        context
    }

    /// Returns the most recently prepared quick-register context.
    pub fn get_quick_register_context(&self) -> QuickRegisterContext {
        match self.quick_register_context.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// Removes every entry of `term`.
    pub fn remove_glossary_term(&self, term: &str) -> JuResult<EditResultView> {
        require_non_empty(term, "表記")?;
        self.orchestrator
            .remove_glossary_term(term)
            .map(EditResultView::from)
    }

    /// Removes `alias` from the entries of `term`.
    pub fn remove_glossary_alias(&self, term: &str, alias: &str) -> JuResult<EditResultView> {
        require_non_empty(term, "表記")?;
        require_non_empty(alias, "別名")?;
        self.orchestrator
            .remove_glossary_alias(term, alias)
            .map(EditResultView::from)
    }

    /// Adds an empty mode.
    pub fn add_glossary_mode(&self, name: &str) -> JuResult<EditResultView> {
        require_non_empty(name, "モード名")?;
        self.orchestrator
            .add_glossary_mode(name)
            .map(EditResultView::from)
    }

    /// Removes a mode (warns when a mode rule still uses the name).
    pub fn remove_glossary_mode(&self, name: &str) -> JuResult<EditResultView> {
        require_non_empty(name, "モード名")?;
        self.orchestrator
            .remove_glossary_mode(name)
            .map(EditResultView::from)
    }

    /// Adds an app to a mode.
    pub fn add_app_to_mode(&self, mode: &str, app: &str) -> JuResult<EditResultView> {
        require_non_empty(mode, "モード名")?;
        require_non_empty(app, "アプリ名")?;
        self.orchestrator
            .add_app_to_mode(mode, app)
            .map(EditResultView::from)
    }

    /// Removes an app from a mode.
    pub fn remove_app_from_mode(&self, mode: &str, app: &str) -> JuResult<EditResultView> {
        require_non_empty(mode, "モード名")?;
        require_non_empty(app, "アプリ名")?;
        self.orchestrator
            .remove_app_from_mode(mode, app)
            .map(EditResultView::from)
    }

    /// Returns recent recording apps and apps with open windows.
    pub fn get_app_candidates(&self) -> AppCandidates {
        self.orchestrator.app_candidates()
    }

    fn training_diagnostics_lines(&self) -> Vec<String> {
        let log_count = self
            .orchestrator
            .training_log()
            .map(|log| log.len().to_string())
            .unwrap_or_else(|_| UNREADABLE.to_string());
        let (stock_count, unexported_count, total_ms) = match self.orchestrator.training_summary() {
            Ok(s) => (
                s.count.to_string(),
                s.unexported_count.to_string(),
                s.total_duration_ms.to_string(),
            ),
            Err(_) => (
                UNREADABLE.to_string(),
                UNREADABLE.to_string(),
                UNREADABLE.to_string(),
            ),
        };
        let last_training_error = self
            .orchestrator
            .last_training_error()
            .map(|msg| mask_sensitive_text(&msg, &self.home_dirs))
            .unwrap_or_else(|| "none".to_string());
        vec![
            format!(
                "training_keep_log: {}",
                self.orchestrator.config().training.keep_log
            ),
            format!("training_log_count: {log_count}"),
            format!("training_stock_count: {stock_count}"),
            format!("training_unexported_count: {unexported_count}"),
            format!("training_total_duration_ms: {total_ms}"),
            format!("training_last_error: {last_training_error}"),
        ]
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

        let training_lines = self.training_diagnostics_lines();
        let glossary_last_error = self
            .orchestrator
            .last_glossary_error()
            .map(|msg| mask_sensitive_text(&msg, &self.home_dirs))
            .unwrap_or_else(|| "none".to_string());
        [
            format!("app_version: {}", env!("CARGO_PKG_VERSION")),
            format!("build_variant: {}", status.build_variant),
            format!("config_file: {}", self.orchestrator.config_file_name()),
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
            format!("glossary_last_error: {glossary_last_error}"),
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
        .into_iter()
        .chain(training_lines)
        .collect::<Vec<_>>()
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

        let (model_path, model_backend) = self.orchestrator.whisper_model_status();
        let model_loaded = model_path.is_some();
        let translation_model_loaded = self.orchestrator.is_translation_model_loaded();
        let default_language_output = self.orchestrator.config().default_language_output;
        let last_error = self
            .orchestrator
            .last_error()
            .map(|msg| mask_sensitive_text(&msg, &self.home_dirs));

        AppStatus {
            app_version: env!("CARGO_PKG_VERSION").to_owned(),
            build_variant: active_build_variant().to_owned(),
            build_commit: option_env!("JU_BUILD_COMMIT").map(str::to_owned),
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
pub fn get_available_model_presets() -> Vec<&'static str> {
    model_download::available_presets()
        .chain(std::iter::once("llama_server"))
        .collect()
}

#[tauri::command]
pub fn get_installed_models(
    app: AppHandle,
) -> Result<std::collections::HashMap<&'static str, PathBuf>, String> {
    let directory = app.path().app_data_dir().map_err(|err| err.to_string())?;
    Ok(model_download::installed_paths(&directory.join("models"))
        .chain(
            llama_server_install::installed_path(&directory.join("llama-server"))
                .map(|path| ("llama_server", path)),
        )
        .collect())
}

#[tauri::command]
pub async fn install_llama_server(
    app: AppHandle,
    on_progress: tauri::ipc::Channel<u64>,
) -> Result<PathBuf, String> {
    let directory = app.path().app_data_dir().map_err(|err| err.to_string())?;
    tauri::async_runtime::spawn_blocking(move || {
        llama_server_install::install(&directory.join("llama-server"), |percent| {
            let _ = on_progress.send(percent);
        })
    })
    .await
    .map_err(|err| format!("llama-server のインストール処理に失敗しました: {err}"))?
}

#[tauri::command]
pub async fn install_model(
    app: AppHandle,
    preset: ModelPreset,
    on_progress: tauri::ipc::Channel<u64>,
) -> Result<PathBuf, String> {
    let directory = app.path().app_data_dir().map_err(|err| err.to_string())?;
    tauri::async_runtime::spawn_blocking(move || {
        model_download::install(&directory.join("models"), preset, |percent| {
            let _ = on_progress.send(percent);
        })
    })
    .await
    .map_err(|err| format!("モデルのインストール処理に失敗しました: {err}"))?
}

#[tauri::command]
pub async fn reload_model(
    app: AppHandle,
    controller: State<'_, Arc<AppController>>,
) -> Result<ReloadModelResult, String> {
    let worker = Arc::clone(&controller);
    let joined = tauri::async_runtime::spawn_blocking(move || worker.reload_model()).await;
    emit_status_events(&app, &controller);
    match joined {
        Ok(res) => res.map_err(|err| map_cmd_err(err, controller.home_dirs())),
        Err(err) => Err(format!("speech model reload task failed: {err}")),
    }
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
pub fn list_output_devices(
    controller: State<'_, Arc<AppController>>,
) -> Result<Vec<AudioDeviceInfo>, String> {
    controller
        .list_output_devices()
        .map_err(|err| map_cmd_err(err, controller.home_dirs()))
}

#[tauri::command]
pub fn get_glossary_summary(controller: State<'_, Arc<AppController>>) -> GlossarySummary {
    controller.get_glossary_summary()
}

#[tauri::command]
pub fn list_glossary_terms(controller: State<'_, Arc<AppController>>) -> Vec<TermView> {
    controller.list_glossary_terms()
}

#[tauri::command]
pub fn list_glossary_modes(controller: State<'_, Arc<AppController>>) -> Vec<ModeView> {
    controller.list_glossary_modes()
}

#[tauri::command]
pub fn check_glossary_aliases(
    controller: State<'_, Arc<AppController>>,
    term: String,
    aliases: Vec<String>,
) -> Result<Vec<String>, String> {
    controller
        .check_glossary_aliases(&term, &aliases)
        .map_err(|err| map_cmd_err(err, controller.home_dirs()))
}

#[tauri::command]
pub fn add_glossary_term(
    app: AppHandle,
    controller: State<'_, Arc<AppController>>,
    term: String,
    aliases: Vec<String>,
    context_only: bool,
    note: String,
    scope: Option<AliasScope>,
) -> Result<EditResultView, String> {
    let resolved_scope = scope.unwrap_or(if context_only {
        AliasScope::ContextOnly
    } else {
        AliasScope::Global
    });
    let res = controller
        .add_glossary_term_with_scope(&term, &aliases, &resolved_scope, &note)
        .map_err(|err| map_cmd_err(err, controller.home_dirs()))?;
    let _ = app.emit(GLOSSARY_UPDATED_EVENT, ());
    Ok(res)
}

#[tauri::command]
pub fn get_quick_register_context(
    controller: State<'_, Arc<AppController>>,
) -> QuickRegisterContext {
    controller.get_quick_register_context()
}

#[tauri::command]
pub fn remove_glossary_term(
    app: AppHandle,
    controller: State<'_, Arc<AppController>>,
    term: String,
) -> Result<EditResultView, String> {
    let res = controller
        .remove_glossary_term(&term)
        .map_err(|err| map_cmd_err(err, controller.home_dirs()))?;
    let _ = app.emit(GLOSSARY_UPDATED_EVENT, ());
    Ok(res)
}

#[tauri::command]
pub fn remove_glossary_alias(
    app: AppHandle,
    controller: State<'_, Arc<AppController>>,
    term: String,
    alias: String,
) -> Result<EditResultView, String> {
    let res = controller
        .remove_glossary_alias(&term, &alias)
        .map_err(|err| map_cmd_err(err, controller.home_dirs()))?;
    let _ = app.emit(GLOSSARY_UPDATED_EVENT, ());
    Ok(res)
}

#[tauri::command]
pub fn add_glossary_mode(
    app: AppHandle,
    controller: State<'_, Arc<AppController>>,
    name: String,
) -> Result<EditResultView, String> {
    let res = controller
        .add_glossary_mode(&name)
        .map_err(|err| map_cmd_err(err, controller.home_dirs()))?;
    let _ = app.emit(GLOSSARY_UPDATED_EVENT, ());
    Ok(res)
}

#[tauri::command]
pub fn remove_glossary_mode(
    app: AppHandle,
    controller: State<'_, Arc<AppController>>,
    name: String,
) -> Result<EditResultView, String> {
    let res = controller
        .remove_glossary_mode(&name)
        .map_err(|err| map_cmd_err(err, controller.home_dirs()))?;
    let _ = app.emit(GLOSSARY_UPDATED_EVENT, ());
    Ok(res)
}

#[tauri::command]
pub fn add_app_to_mode(
    app_handle: AppHandle,
    controller: State<'_, Arc<AppController>>,
    mode: String,
    app: String,
) -> Result<EditResultView, String> {
    let res = controller
        .add_app_to_mode(&mode, &app)
        .map_err(|err| map_cmd_err(err, controller.home_dirs()))?;
    let _ = app_handle.emit(GLOSSARY_UPDATED_EVENT, ());
    Ok(res)
}

#[tauri::command]
pub fn remove_app_from_mode(
    app_handle: AppHandle,
    controller: State<'_, Arc<AppController>>,
    mode: String,
    app: String,
) -> Result<EditResultView, String> {
    let res = controller
        .remove_app_from_mode(&mode, &app)
        .map_err(|err| map_cmd_err(err, controller.home_dirs()))?;
    let _ = app_handle.emit(GLOSSARY_UPDATED_EVENT, ());
    Ok(res)
}

#[tauri::command]
pub async fn get_app_candidates(
    controller: State<'_, Arc<AppController>>,
) -> Result<AppCandidates, String> {
    let worker = Arc::clone(&controller);
    tauri::async_runtime::spawn_blocking(move || worker.get_app_candidates())
        .await
        .map_err(|err| format!("app candidate task failed: {err}"))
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
pub fn get_training_log(
    controller: State<'_, Arc<AppController>>,
) -> Result<Vec<LogItemView>, String> {
    controller
        .get_training_log()
        .map_err(|err| map_cmd_err(err, controller.home_dirs()))
}

#[tauri::command]
pub fn clear_training_log(controller: State<'_, Arc<AppController>>) -> Result<(), String> {
    controller
        .clear_training_log()
        .map_err(|err| map_cmd_err(err, controller.home_dirs()))
}

#[tauri::command]
pub fn stock_utterance(
    controller: State<'_, Arc<AppController>>,
    id: String,
    transcription: String,
) -> Result<StockedUtterance, String> {
    controller
        .stock_utterance(&id, &transcription)
        .map_err(|err| map_cmd_err(err, controller.home_dirs()))
}

#[tauri::command]
pub fn list_training_stock(
    controller: State<'_, Arc<AppController>>,
) -> Result<Vec<StockedUtterance>, String> {
    controller
        .list_training_stock()
        .map_err(|err| map_cmd_err(err, controller.home_dirs()))
}

#[tauri::command]
pub fn get_training_audio(
    controller: State<'_, Arc<AppController>>,
    source: String,
    id: String,
) -> Result<tauri::ipc::Response, String> {
    controller
        .get_training_audio(&source, &id)
        .map(tauri::ipc::Response::new)
        .map_err(|err| map_cmd_err(err, controller.home_dirs()))
}

#[tauri::command]
pub fn play_training_audio(
    app: AppHandle,
    controller: State<'_, Arc<AppController>>,
    source: String,
    id: String,
    device_name: Option<String>,
) -> Result<(), String> {
    let home_dirs = controller.home_dirs().to_vec();
    let app_handle = app.clone();
    let on_finish: PlaybackFinishCallback = Arc::new(move |err_opt| {
        let payload = TrainingPlaybackEndedPayload {
            error: err_opt.map(|msg| mask_sensitive_text(&msg, &home_dirs)),
        };
        let _ = app_handle.emit(TRAINING_PLAYBACK_ENDED_EVENT, payload);
    });
    controller
        .play_training_audio(&source, &id, device_name.as_deref(), Some(on_finish))
        .map_err(|err| map_cmd_err(err, controller.home_dirs()))
}

#[tauri::command]
pub fn stop_training_audio(controller: State<'_, Arc<AppController>>) -> Result<(), String> {
    controller.stop_training_audio();
    Ok(())
}

#[tauri::command]
pub fn update_training_stock(
    controller: State<'_, Arc<AppController>>,
    id: String,
    transcription: String,
) -> Result<(), String> {
    controller
        .update_training_stock(&id, &transcription)
        .map_err(|err| map_cmd_err(err, controller.home_dirs()))
}

#[tauri::command]
pub fn delete_training_stock(
    controller: State<'_, Arc<AppController>>,
    id: String,
) -> Result<(), String> {
    controller
        .delete_training_stock(&id)
        .map_err(|err| map_cmd_err(err, controller.home_dirs()))
}

#[tauri::command]
pub fn get_training_summary(
    controller: State<'_, Arc<AppController>>,
) -> Result<TrainingSummaryView, String> {
    controller
        .get_training_summary()
        .map_err(|err| map_cmd_err(err, controller.home_dirs()))
}

#[tauri::command]
pub async fn export_training_data(
    controller: State<'_, Arc<AppController>>,
    parent_dir: String,
    only_unexported: bool,
) -> Result<ExportResultView, String> {
    let worker = Arc::clone(&controller);
    let joined = tauri::async_runtime::spawn_blocking(move || {
        worker.export_training_data(&parent_dir, only_unexported)
    })
    .await;
    match joined {
        Ok(res) => res.map_err(|err| map_cmd_err(err, controller.home_dirs())),
        Err(err) => Err(format!("export task failed: {err}")),
    }
}

#[tauri::command]
pub async fn pick_export_dir(window: WebviewWindow) -> Result<Option<String>, String> {
    let handle = rfd::AsyncFileDialog::new()
        .set_title("学習データの書き出し先フォルダを選択")
        .set_parent(&window)
        .pick_folder()
        .await;
    Ok(handle.map(|dir| dir.path().to_string_lossy().into_owned()))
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
    let (filter, extensions): (&str, &[&str]) =
        match (cfg!(feature = "real-whisper"), cfg!(feature = "onnx-asr")) {
            (true, true) => ("Whisper (.bin) / Kanaria (model.json)", &["bin", "json"]),
            (false, true) => ("Kanaria (model.json)", &["json"]),
            _ => ("Whisper (.bin)", &["bin"]),
        };
    pick_single_file(
        window,
        "音声認識モデルを選択",
        filter,
        extensions,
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
