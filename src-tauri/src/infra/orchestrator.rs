use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use ju_core::features::audio::model::AudioSkipReason;
use ju_core::features::audio::service::analyze_pcm;
use ju_core::features::config::model::{
    AppConfig, LanguageOutputMode, OutputDestination, TranscriptionRecord,
};
use ju_core::features::config::service::{
    resolve_mode_behavior, resolve_translation_target_lang, validate_config,
};
use ju_core::features::glossary::edit::{
    add_app_to_mode, add_mode, add_term, add_term_with_scope, alias_collisions,
    normalize_quick_alias_candidate, remember_recent_app, remove_alias, remove_app_from_mode,
    remove_mode, remove_term, EditOutcome, GlossaryDocument,
};
use ju_core::features::glossary::model::{AliasScope, VoiceGlossary};
use ju_core::features::glossary::service::resolve_mode;
use ju_core::features::pipeline::model::SkipReason;
use ju_core::features::pipeline::service::{format_language_output, prepare_japanese_text};
use ju_core::features::routing::model::OutputPlan;
use ju_core::features::routing::service::{build_output_plan, resolve_copy_shortcut};
use ju_core::features::training::model::{StockSummary, StockedUtterance, UtteranceLogEntry};
use ju_core::features::training::service::{check_trainable_duration, export_dir_name};
use ju_core::features::translation::model::TranslationRequest;
use ju_core::shared::clock::Clock;
use ju_core::shared::error::{JuError, JuResult};
use serde::{Deserialize, Serialize};
use tokio::task::JoinHandle;

use crate::infra::audio_capture::{AudioCapture, AudioDeviceInfo};
use crate::infra::audio_playback::{AudioPlayback, CpalAudioPlayback, PlaybackFinishCallback};
use crate::infra::glossary_editor::{GlossaryEditor, GLOSSARY_BACKUP_DIR_NAME};
use crate::infra::http_client::EndpointClient;
use crate::infra::os_adapter::{
    capture_selection_with_restore, paste_with_optional_restore, DelayScheduler, HotkeyAction,
    HotkeyKeyEvent, HotkeyTriggerAdapter, OsAdapter,
};
use crate::infra::storage::AppStorage;
use crate::infra::training_store::{AudioSource, ExportResult, TrainingStore};
use crate::infra::translation_engine::TranslationEngine;
use crate::infra::whisper_engine::{ComputeBackend, WhisperEngine};

/// Diagnostics summary for a glossary edit rejected by validation (the message itself is not kept).
const GLOSSARY_EDIT_REJECTED_SUMMARY: &str = "validation error: glossary edit was rejected";
/// Number of recently recorded foreground apps kept in memory as mode candidates.
pub const MAX_RECENT_APPS: usize = 20;

/// App-name candidates for glossary modes: recent recording targets and open windows.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppCandidates {
    pub recent: Vec<String>,
    pub windows: Vec<String>,
}

/// Initial context passed to the quick glossary registration popup.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuickRegisterContext {
    pub initial_alias: String,
    pub source: String,
    pub active_app: String,
    pub matched_mode: Option<String>,
}

/// Observable runtime state machine of the [`Orchestrator`] (used by tray and status badge UI).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum AppState {
    Preparing,
    Idle,
    Recording {
        active_app: String,
        started_at_ms: u64,
        elapsed_ms: u64,
    },
    Transcribing {
        active_app: String,
    },
    Outputting {
        active_app: String,
    },
    Error {
        message: String,
    },
}

/// Reason a completed recording did not produce output or a history record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrchestratorSkipReason {
    ModeDisabled,
    Audio(AudioSkipReason),
    Pipeline(SkipReason),
}

/// Outcome returned by [`Orchestrator::stop_recording_and_process`].
#[derive(Debug, Clone, PartialEq)]
pub enum PipelineRunOutcome {
    Skipped(OrchestratorSkipReason),
    Completed {
        record: Box<TranscriptionRecord>,
        output_plan: Box<OutputPlan>,
    },
}

/// Callback invoked whenever [`AppState`] transitions.
pub type StateListener = Arc<dyn Fn(AppState) + Send + Sync + 'static>;

#[derive(Debug, Clone)]
struct RecordingSession {
    active_app: String,
    started_at_ms: u64,
}

fn set_last_error(slot: &Arc<Mutex<Option<String>>>, message: String) {
    match slot.lock() {
        Ok(mut guard) => *guard = Some(message),
        Err(poisoned) => *poisoned.into_inner() = Some(message),
    }
}

/// Coordinates recording, audio analysis, Whisper inference, Core post-processing,
/// PLaMo translation, output routing (paste + async HTTP POST), and history persistence.
pub struct Orchestrator {
    storage: AppStorage,
    audio_capture: Arc<Mutex<dyn AudioCapture>>,
    audio_playback: Arc<Mutex<dyn AudioPlayback>>,
    whisper_engine: Arc<Mutex<dyn WhisperEngine>>,
    whisper_model_status: RwLock<(Option<PathBuf>, Option<ComputeBackend>)>,
    translation_engine: Arc<Mutex<dyn TranslationEngine>>,
    os_adapter: Arc<dyn OsAdapter>,
    endpoint_client: Arc<dyn EndpointClient>,
    delay_scheduler: Arc<dyn DelayScheduler>,
    clock: Arc<dyn Clock>,
    runtime_handle: Option<tokio::runtime::Handle>,
    config: RwLock<AppConfig>,
    glossary: RwLock<VoiceGlossary>,
    state: Mutex<AppState>,
    hotkey_adapter: Mutex<HotkeyTriggerAdapter>,
    active_session: Mutex<Option<RecordingSession>>,
    state_listeners: Mutex<Vec<StateListener>>,
    last_error: Arc<Mutex<Option<String>>>,
    startup_fatal_error: Mutex<Option<String>>,
    record_seq: AtomicU64,
    pending_http_tasks: Mutex<Vec<JoinHandle<()>>>,
    training: TrainingStore,
    last_training_error: Mutex<Option<String>>,
    glossary_editor: GlossaryEditor,
    last_glossary_error: Mutex<Option<String>>,
    recent_apps: Mutex<Vec<String>>,
}

impl Orchestrator {
    /// Creates a new [`Orchestrator`] after validating `initial_config`.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        storage: AppStorage,
        initial_config: AppConfig,
        initial_glossary: VoiceGlossary,
        audio_capture: Arc<Mutex<dyn AudioCapture>>,
        whisper_engine: Arc<Mutex<dyn WhisperEngine>>,
        translation_engine: Arc<Mutex<dyn TranslationEngine>>,
        os_adapter: Arc<dyn OsAdapter>,
        endpoint_client: Arc<dyn EndpointClient>,
        delay_scheduler: Arc<dyn DelayScheduler>,
        clock: Arc<dyn Clock>,
        runtime_handle: Option<tokio::runtime::Handle>,
    ) -> JuResult<Self> {
        validate_config(&initial_config)?;
        let trigger_mode = initial_config.trigger_mode.clone();
        let training = TrainingStore::new(storage.base_dir());
        let glossary_editor =
            GlossaryEditor::new(storage.base_dir().join(GLOSSARY_BACKUP_DIR_NAME));
        let whisper_model_status = {
            let engine = whisper_engine.lock().unwrap_or_else(|err| err.into_inner());
            (
                engine.loaded_model_path().map(Path::to_path_buf),
                engine.active_backend(),
            )
        };
        Ok(Self {
            storage,
            audio_capture,
            audio_playback: Arc::new(Mutex::new(CpalAudioPlayback::new())),
            whisper_engine,
            whisper_model_status: RwLock::new(whisper_model_status),
            translation_engine,
            os_adapter,
            endpoint_client,
            delay_scheduler,
            clock,
            runtime_handle,
            config: RwLock::new(initial_config),
            glossary: RwLock::new(initial_glossary),
            state: Mutex::new(AppState::Idle),
            hotkey_adapter: Mutex::new(HotkeyTriggerAdapter::new(trigger_mode)),
            active_session: Mutex::new(None),
            state_listeners: Mutex::new(Vec::new()),
            last_error: Arc::new(Mutex::new(None)),
            startup_fatal_error: Mutex::new(None),
            record_seq: AtomicU64::new(0),
            pending_http_tasks: Mutex::new(Vec::new()),
            training,
            last_training_error: Mutex::new(None),
            glossary_editor,
            last_glossary_error: Mutex::new(None),
            recent_apps: Mutex::new(Vec::new()),
        })
    }

    /// Replaces the audio playback adapter (intended for tests).
    pub fn with_audio_playback(mut self, playback: Arc<Mutex<dyn AudioPlayback>>) -> Self {
        self.audio_playback = playback;
        self
    }

    fn notify_state_listeners(&self, state: AppState) {
        let listeners = match self.state_listeners.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        };
        for listener in listeners {
            listener(state.clone());
        }
    }

    pub(crate) fn begin_startup(&self) {
        *self
            .startup_fatal_error
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        self.set_state(AppState::Preparing);
    }

    pub(crate) fn prepare_startup_audio(&self) -> JuResult<()> {
        let mut capture = self
            .audio_capture
            .lock()
            .map_err(|_| JuError::AudioError("audio capture lock poisoned".to_string()))?;
        let config = self.config();
        if config.pre_recording_enabled {
            capture.configure_pre_recording(
                config.input_device_name.as_deref(),
                config.pre_recording_seconds,
            )?;
        }
        Ok(())
    }

    pub(crate) fn finish_startup(&self) {
        if matches!(self.state(), AppState::Preparing) {
            let fatal = self
                .startup_fatal_error
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            let state = fatal.map_or(AppState::Idle, |message| AppState::Error { message });
            self.set_state(state);
        }
    }

    fn set_state(&self, next: AppState) {
        {
            match self.state.lock() {
                Ok(mut guard) => *guard = next.clone(),
                Err(poisoned) => *poisoned.into_inner() = next.clone(),
            }
        }
        self.notify_state_listeners(next);
    }

    fn fail_with_error(&self, err: &JuError) {
        let message = err.to_string();
        set_last_error(&self.last_error, message.clone());
        if let Ok(mut guard) = self.hotkey_adapter.lock() {
            guard.reset();
        }
        self.set_state(AppState::Error { message });
    }

    /// Returns a snapshot of the current [`AppState`].
    pub fn state(&self) -> AppState {
        match self.state.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// Registers a callback invoked on every state transition.
    pub fn on_state_change(&self, listener: StateListener) {
        match self.state_listeners.lock() {
            Ok(mut guard) => guard.push(listener),
            Err(poisoned) => poisoned.into_inner().push(listener),
        }
    }

    /// Returns the active config JSON file name managed by [`AppStorage`].
    pub fn config_file_name(&self) -> &str {
        self.storage.config_file_name()
    }

    /// Returns a snapshot of the current [`AppConfig`].
    pub fn config(&self) -> AppConfig {
        match self.config.read() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// Validates, persists, and applies a new [`AppConfig`].
    ///
    /// Also recovers from `AppState::Error` back to `AppState::Idle` when valid.
    pub fn update_config(&self, new_config: AppConfig) -> JuResult<()> {
        validate_config(&new_config)?;
        self.storage.save_config(&new_config)?;
        let log_turned_off = self.config().training.keep_log && !new_config.training.keep_log;
        let trigger_mode = new_config.trigger_mode.clone();
        {
            let mut capture = self
                .audio_capture
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            let seconds = if new_config.pre_recording_enabled {
                new_config.pre_recording_seconds
            } else {
                0
            };
            let _ =
                capture.configure_pre_recording(new_config.input_device_name.as_deref(), seconds);
            *self.config.write().unwrap_or_else(|err| err.into_inner()) = new_config;
        }
        if let Ok(mut adapter) = self.hotkey_adapter.lock() {
            adapter.set_mode(trigger_mode);
        }
        if matches!(self.state(), AppState::Error { .. }) {
            self.set_state(AppState::Idle);
        }
        if log_turned_off {
            if let Err(err) = self.training.clear_log() {
                self.set_training_error(&err);
            }
        }
        Ok(())
    }

    /// Returns a snapshot of the current [`VoiceGlossary`].
    pub fn glossary(&self) -> VoiceGlossary {
        match self.glossary.read() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// Replaces the active in-memory [`VoiceGlossary`] (e.g., from [`GlossaryWatcher`]).
    pub fn update_glossary(&self, glossary: VoiceGlossary) {
        match self.glossary.write() {
            Ok(mut guard) => *guard = glossary,
            Err(poisoned) => *poisoned.into_inner() = glossary,
        }
    }

    /// Loads the Whisper GGUF model at `model_path` into the inference worker.
    pub fn load_model(&self, model_path: &str) -> JuResult<ComputeBackend> {
        let res = {
            let mut engine = self
                .whisper_engine
                .lock()
                .map_err(|_| JuError::InferenceError("whisper engine lock poisoned".to_string()))?;
            engine.set_device_preference(self.config().whisper_device);
            let result = engine.load_model(model_path);
            self.update_whisper_model_status(&*engine);
            result
        };
        match res {
            Ok(backend) => {
                self.clear_error();
                Ok(backend)
            }
            Err(err) => {
                self.fail_with_error(&err);
                Err(err)
            }
        }
    }

    /// Loads the Whisper model for the non-blocking startup path without touching unrelated
    /// errors or interrupting an active recording session on failure.
    pub fn load_model_quietly(&self, model_path: &str) -> JuResult<ComputeBackend> {
        let mut engine = self
            .whisper_engine
            .lock()
            .map_err(|_| JuError::InferenceError("whisper engine lock poisoned".to_string()))?;
        engine.set_device_preference(self.config().whisper_device);
        let result = engine.load_model(model_path);
        self.update_whisper_model_status(&*engine);
        result
    }

    /// Reloads the currently configured Whisper GGUF model from disk.
    pub fn reload_model(&self) -> JuResult<ComputeBackend> {
        let res = {
            let mut engine = self
                .whisper_engine
                .lock()
                .map_err(|_| JuError::InferenceError("whisper engine lock poisoned".to_string()))?;
            engine.set_device_preference(self.config().whisper_device);
            let result = engine.reload_model();
            self.update_whisper_model_status(&*engine);
            result
        };
        match res {
            Ok(backend) => {
                self.clear_error();
                Ok(backend)
            }
            Err(err) => {
                self.fail_with_error(&err);
                Err(err)
            }
        }
    }

    /// Loads the PLaMo translation GGUF model and starts its `llama-server` process.
    ///
    /// Any previously running translation server is stopped first. On failure the error is
    /// recorded and the state transitions to [`AppState::Error`].
    pub fn load_translation_model(
        &self,
        model_path: &str,
        llama_server_path: Option<&str>,
    ) -> JuResult<()> {
        let res = {
            let mut engine = self.translation_engine.lock().map_err(|_| {
                JuError::InferenceError("translation engine lock poisoned".to_string())
            })?;
            engine.load_model(model_path, llama_server_path)
        };
        match res {
            Ok(()) => {
                self.clear_error();
                Ok(())
            }
            Err(err) => {
                self.fail_with_error(&err);
                Err(err)
            }
        }
    }

    /// Loads the translation model for the non-blocking startup path.
    ///
    /// Unlike [`Self::load_translation_model`], this neither clears unrelated errors on success
    /// nor records errors / changes state on failure: the caller decides via
    /// [`Self::record_error_if_inactive`] so that an in-flight recording session started while
    /// `llama-server` was booting is never interrupted.
    pub fn load_translation_model_quietly(&self) -> JuResult<()> {
        let mut engine = self
            .translation_engine
            .lock()
            .map_err(|_| JuError::InferenceError("translation engine lock poisoned".to_string()))?;
        let config = self.config();
        if config.default_language_output == LanguageOutputMode::JapaneseOnly
            || config.translation_model_path.trim().is_empty()
            || engine.is_ready()
        {
            return Ok(());
        }
        engine.load_model(
            &config.translation_model_path,
            config.llama_server_path.as_deref(),
        )
    }

    /// Records `message` as the last error and, only when the current state is `Idle` or
    /// `Error`, transitions to [`AppState::Error`] and resets the hotkey adapter.
    ///
    /// The state check and transition happen under the `state` lock, so an active
    /// `Recording` / `Transcribing` / `Outputting` session is left untouched (only `last_error`
    /// is updated). Returns `true` when the state was transitioned.
    pub fn record_error_if_inactive(&self, message: impl Into<String>) -> bool {
        let msg = message.into();
        set_last_error(&self.last_error, msg.clone());
        let next = AppState::Error {
            message: msg.clone(),
        };
        let transitioned = {
            let mut guard = match self.state.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            if matches!(*guard, AppState::Preparing) {
                *self
                    .startup_fatal_error
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some(msg);
                false
            } else if matches!(*guard, AppState::Idle | AppState::Error { .. }) {
                *guard = next.clone();
                true
            } else {
                false
            }
        };
        if transitioned {
            if let Ok(mut adapter) = self.hotkey_adapter.lock() {
                adapter.reset();
            }
            self.notify_state_listeners(next);
        }
        transitioned
    }

    /// Reloads the translation model using the current `translation_model_path` and
    /// `llama_server_path` from [`AppConfig`] (restarting `llama-server`).
    pub fn reload_translation_model(&self) -> JuResult<()> {
        let config = self.config();
        if config.translation_model_path.trim().is_empty() {
            let err =
                JuError::ValidationError("translation_model_path is not configured".to_string());
            self.fail_with_error(&err);
            return Err(err);
        }
        self.load_translation_model(
            &config.translation_model_path,
            config.llama_server_path.as_deref(),
        )
    }

    /// Stops the `llama-server` child process and releases translation model memory.
    pub fn unload_translation_model(&self) {
        match self.translation_engine.lock() {
            Ok(mut engine) => engine.unload_model(),
            Err(poisoned) => poisoned.into_inner().unload_model(),
        }
    }

    /// Returns `true` when the translation engine is loaded and ready.
    pub fn is_translation_model_loaded(&self) -> bool {
        match self.translation_engine.lock() {
            Ok(engine) => engine.is_ready(),
            Err(_) => false,
        }
    }

    /// Returns the canonical path of the loaded translation model, if any.
    pub fn loaded_translation_model_path(&self) -> Option<std::path::PathBuf> {
        let engine = self.translation_engine.lock().ok()?;
        engine.loaded_model_path().map(Path::to_path_buf)
    }

    /// Lists available audio input devices via the configured [`AudioCapture`].
    pub fn list_input_devices(&self) -> JuResult<Vec<AudioDeviceInfo>> {
        let capture = self
            .audio_capture
            .lock()
            .map_err(|_| JuError::AudioError("audio capture lock poisoned".to_string()))?;
        capture.list_input_devices()
    }

    /// Lists available audio output devices via the configured [`AudioPlayback`].
    pub fn list_output_devices(&self) -> JuResult<Vec<AudioDeviceInfo>> {
        let playback = self
            .audio_playback
            .lock()
            .map_err(|_| JuError::AudioError("audio playback lock poisoned".to_string()))?;
        playback.list_output_devices()
    }

    /// Reads persisted transcription history (newest-first, up to 20 items).
    pub fn history(&self) -> JuResult<Vec<TranscriptionRecord>> {
        self.storage.load_history()
    }

    /// Returns the most recent error message recorded by the pipeline or async HTTP tasks.
    pub fn last_error(&self) -> Option<String> {
        match self.last_error.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// Clears the recorded last error and returns from `Error` to `Idle` if applicable.
    pub fn clear_error(&self) {
        match self.last_error.lock() {
            Ok(mut guard) => *guard = None,
            Err(poisoned) => *poisoned.into_inner() = None,
        }
        *self
            .startup_fatal_error
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        if matches!(self.state(), AppState::Error { .. }) {
            self.set_state(AppState::Idle);
        }
    }

    /// Updates OS startup registration and persists `startup_enabled` in `config.json`.
    pub fn set_startup_enabled(&self, enabled: bool, exe_path: &Path) -> JuResult<()> {
        self.os_adapter.set_startup_enabled(enabled, exe_path)?;
        let mut updated = self.config();
        updated.startup_enabled = enabled;
        self.update_config(updated)
    }

    /// Synchronizes OS startup registration without mutating `config.json`.
    pub fn sync_startup_enabled(&self, enabled: bool, exe_path: &Path) -> JuResult<()> {
        self.os_adapter.set_startup_enabled(enabled, exe_path)
    }

    fn update_whisper_model_status(&self, engine: &dyn WhisperEngine) {
        *self
            .whisper_model_status
            .write()
            .unwrap_or_else(|err| err.into_inner()) = (
            engine.loaded_model_path().map(Path::to_path_buf),
            engine.active_backend(),
        );
    }

    /// Returns the loaded model path and backend without waiting for inference.
    pub fn whisper_model_status(&self) -> (Option<PathBuf>, Option<ComputeBackend>) {
        self.whisper_model_status
            .read()
            .unwrap_or_else(|err| err.into_inner())
            .clone()
    }

    /// Returns the canonical path of the currently loaded Whisper model, if any.
    pub fn loaded_model_path(&self) -> Option<PathBuf> {
        self.whisper_model_status().0
    }

    /// Returns the active compute backend of the currently loaded Whisper model, if any.
    pub fn active_backend(&self) -> Option<ComputeBackend> {
        self.whisper_model_status().1
    }

    /// Returns the host operating system family reported by [`OsAdapter`].
    pub fn target_os(&self) -> ju_core::features::routing::model::TargetOs {
        self.os_adapter.target_os()
    }

    /// Verifies that the OS grants input/accessibility permissions required to paste.
    pub fn check_accessibility_permission(&self) -> JuResult<()> {
        self.os_adapter.check_accessibility_permission()
    }

    /// Records an error message and transitions state to [`AppState::Error`].
    pub fn record_error(&self, message: impl Into<String>) {
        let msg = message.into();
        set_last_error(&self.last_error, msg.clone());
        if let Ok(mut guard) = self.hotkey_adapter.lock() {
            guard.reset();
        }
        self.set_state(AppState::Error { message: msg });
    }

    /// Records a warning/error message without transitioning [`AppState`] to `Error`.
    pub fn record_non_fatal_error(&self, message: impl Into<String>) {
        set_last_error(&self.last_error, message.into());
    }

    /// Translates a global hotkey key press/release into recording start or stop+process.
    pub fn handle_hotkey_event(
        &self,
        event: HotkeyKeyEvent,
    ) -> JuResult<Option<PipelineRunOutcome>> {
        if matches!(self.state(), AppState::Preparing) {
            return Ok(None);
        }

        let action = {
            let mut adapter = self
                .hotkey_adapter
                .lock()
                .map_err(|_| JuError::AudioError("hotkey adapter lock poisoned".to_string()))?;
            adapter.on_event(event)
        };

        match action {
            Some(HotkeyAction::StartRecording) => {
                if let Err(err) = self.start_recording() {
                    match self.hotkey_adapter.lock() {
                        Ok(mut adapter) => adapter.reset(),
                        Err(poisoned) => poisoned.into_inner().reset(),
                    }
                    return Err(err);
                }
                Ok(None)
            }
            Some(HotkeyAction::StopRecording) => self.stop_recording_and_process().map(Some),
            None => Ok(None),
        }
    }

    /// Captures the foreground app name, starts audio recording, and transitions to `Recording`.
    pub fn start_recording(&self) -> JuResult<()> {
        if !matches!(self.state(), AppState::Idle) {
            return Err(JuError::AudioError(
                "cannot start recording when orchestrator is not Idle".to_string(),
            ));
        }

        let active_app = match self.os_adapter.active_app_name() {
            Ok(app) => app,
            Err(err) => {
                self.fail_with_error(&err);
                return Err(err);
            }
        };

        let start_res = {
            let mut capture = self
                .audio_capture
                .lock()
                .map_err(|_| JuError::AudioError("audio capture lock poisoned".to_string()))?;
            let device_name = self.config().input_device_name;
            capture.start_recording(device_name.as_deref())
        };
        if let Err(err) = start_res {
            self.fail_with_error(&err);
            return Err(err);
        }

        match self.recent_apps.lock() {
            Ok(mut guard) => remember_recent_app(&mut guard, &active_app, MAX_RECENT_APPS),
            Err(poisoned) => {
                remember_recent_app(&mut poisoned.into_inner(), &active_app, MAX_RECENT_APPS)
            }
        }

        let started_at_ms = self.clock.now_ms();
        match self.active_session.lock() {
            Ok(mut guard) => {
                *guard = Some(RecordingSession {
                    active_app: active_app.clone(),
                    started_at_ms,
                })
            }
            Err(poisoned) => {
                *poisoned.into_inner() = Some(RecordingSession {
                    active_app: active_app.clone(),
                    started_at_ms,
                })
            }
        }

        match self.last_error.lock() {
            Ok(mut guard) => *guard = None,
            Err(poisoned) => *poisoned.into_inner() = None,
        }

        self.set_state(AppState::Recording {
            active_app,
            started_at_ms,
            elapsed_ms: 0,
        });
        Ok(())
    }

    /// Refreshes and returns the elapsed recording duration in milliseconds when recording.
    pub fn poll_recording_elapsed(&self) -> Option<u64> {
        let session = match self.active_session.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }?;

        let elapsed_ms = self.clock.now_ms().saturating_sub(session.started_at_ms);
        let updated_state = {
            let mut guard = match self.state.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            match &mut *guard {
                AppState::Recording {
                    started_at_ms,
                    elapsed_ms: state_elapsed_ms,
                    ..
                } if *started_at_ms == session.started_at_ms => {
                    *state_elapsed_ms = elapsed_ms;
                    Some(guard.clone())
                }
                _ => None,
            }
        }?;
        self.notify_state_listeners(updated_state);
        Some(elapsed_ms)
    }

    /// Stops recording and runs the full transcription, post-processing, output, and history flow.
    pub fn stop_recording_and_process(&self) -> JuResult<PipelineRunOutcome> {
        let session = match self.active_session.lock() {
            Ok(mut guard) => guard.take(),
            Err(poisoned) => poisoned.into_inner().take(),
        }
        .ok_or_else(|| JuError::AudioError("no active recording session".to_string()))?;

        let recorded = {
            let mut capture = self
                .audio_capture
                .lock()
                .map_err(|_| JuError::AudioError("audio capture lock poisoned".to_string()))?;
            capture.stop_recording()
        };
        let recorded = match recorded {
            Ok(audio) => audio,
            Err(err) => {
                self.fail_with_error(&err);
                return Err(err);
            }
        };

        let config = self.config();
        let glossary = self.glossary();

        let matched_mode = resolve_mode(&glossary, &session.active_app);
        let behavior = resolve_mode_behavior(&config, matched_mode.as_deref());

        if behavior.disabled {
            self.set_state(AppState::Idle);
            return Ok(PipelineRunOutcome::Skipped(
                OrchestratorSkipReason::ModeDisabled,
            ));
        }

        let analysis = analyze_pcm(
            &recorded.samples,
            recorded.sample_rate_hz,
            config.min_duration_ms,
            config.silence_rms_threshold,
        );
        if let Some(reason) = analysis.skip_reason {
            self.set_state(AppState::Idle);
            return Ok(PipelineRunOutcome::Skipped(OrchestratorSkipReason::Audio(
                reason,
            )));
        }

        self.set_state(AppState::Transcribing {
            active_app: session.active_app.clone(),
        });

        let transcribe_res = {
            let engine = self
                .whisper_engine
                .lock()
                .map_err(|_| JuError::InferenceError("whisper engine lock poisoned".to_string()))?;
            engine.transcribe(&recorded.samples, behavior.initial_prompt.as_deref())
        };
        let raw_text = match transcribe_res {
            Ok(out) => out.text,
            Err(err) => {
                self.fail_with_error(&err);
                return Err(err);
            }
        };

        let source_text = prepare_japanese_text(
            &raw_text,
            &config,
            &behavior,
            &glossary,
            matched_mode.as_deref(),
        );
        if source_text.is_empty() {
            self.set_state(AppState::Idle);
            return Ok(PipelineRunOutcome::Skipped(
                OrchestratorSkipReason::Pipeline(SkipReason::EmptyAfterProcessing),
            ));
        }

        let needs_translation = matches!(
            behavior.language_output,
            LanguageOutputMode::EnglishTranslationOnly | LanguageOutputMode::BilingualJaEn
        );
        let (translated_text, target_lang) = if needs_translation {
            let target_lang = resolve_translation_target_lang(&config, &behavior);
            let request = TranslationRequest {
                source_text: source_text.clone(),
                target_lang: target_lang.clone(),
            };
            let translate_res = match self.translation_engine.lock() {
                Ok(mut engine) => (|| {
                    let needs_load =
                        !engine.is_ready() && !config.translation_model_path.trim().is_empty();
                    if needs_load {
                        engine.load_model(
                            &config.translation_model_path,
                            config.llama_server_path.as_deref(),
                        )?;
                    }
                    let result = engine.translate(&request);
                    if needs_load
                        && self.config().default_language_output == LanguageOutputMode::JapaneseOnly
                    {
                        engine.unload_model();
                    }
                    result
                })(),
                Err(_) => Err(JuError::InferenceError(
                    "translation engine lock poisoned".to_string(),
                )),
            };
            match translate_res {
                Ok(text) => (Some(text.trim().to_string()), Some(target_lang)),
                Err(err) => {
                    self.fail_with_error(&err);
                    return Err(err);
                }
            }
        } else {
            (None, None)
        };

        let final_text = format_language_output(
            &behavior.language_output,
            &source_text,
            translated_text.as_deref(),
            &behavior.bilingual_template,
        );
        if final_text.trim().is_empty() {
            self.set_state(AppState::Idle);
            return Ok(PipelineRunOutcome::Skipped(
                OrchestratorSkipReason::Pipeline(SkipReason::EmptyAfterProcessing),
            ));
        }

        self.set_state(AppState::Outputting {
            active_app: session.active_app.clone(),
        });

        let output_plan = build_output_plan(
            &*self.clock,
            &config,
            &behavior,
            &session.active_app,
            matched_mode.clone(),
            source_text.clone(),
            final_text.clone(),
            translated_text.clone(),
            target_lang,
            analysis.metadata.clone(),
            self.os_adapter.target_os(),
        );

        if matches!(
            output_plan.destination,
            OutputDestination::ActiveWindowPaste | OutputDestination::Both
        ) {
            if let Err(err) = paste_with_optional_restore(
                Arc::clone(&self.os_adapter),
                &*self.delay_scheduler,
                &output_plan.payload.text,
                &output_plan.paste_shortcut,
                config.restore_clipboard,
                config.clipboard_restore_delay_ms,
            ) {
                self.fail_with_error(&err);
                return Err(err);
            }
        }

        if matches!(
            output_plan.destination,
            OutputDestination::HttpEndpoint | OutputDestination::Both
        ) {
            self.dispatch_http_async(
                output_plan.endpoint_url.clone(),
                config.allow_external_endpoints,
                output_plan.payload.clone(),
            );
        }

        let seq = self.record_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let record = TranscriptionRecord {
            id: format!("rec-{}-{seq}", self.clock.now_ms()),
            timestamp: self.clock.now_iso(),
            active_app: session.active_app,
            matched_mode,
            raw_text,
            translated_text,
            final_text,
            audio: analysis.metadata,
        };

        // Logged before history so a history failure still keeps the utterance (spec 004 §3.4).
        if config.training.keep_log {
            self.append_training_log(&record, &source_text, &recorded.samples);
        }

        if let Err(err) = self.storage.append_history(record.clone()) {
            self.fail_with_error(&err);
            return Err(err);
        }

        self.set_state(AppState::Idle);
        Ok(PipelineRunOutcome::Completed {
            record: Box::new(record),
            output_plan: Box::new(output_plan),
        })
    }

    fn set_training_error(&self, err: &JuError) {
        match self.last_training_error.lock() {
            Ok(mut guard) => *guard = Some(err.to_string()),
            Err(poisoned) => *poisoned.into_inner() = Some(err.to_string()),
        }
    }

    fn append_training_log(
        &self,
        record: &TranscriptionRecord,
        source_text: &str,
        samples: &[f32],
    ) {
        let has_audio = check_trainable_duration(record.audio.duration_ms).is_ok();
        let entry = UtteranceLogEntry {
            id: record.id.clone(),
            recorded_at: self.clock.now_iso(),
            recorded_at_ms: self.clock.now_ms(),
            duration_ms: record.audio.duration_ms,
            raw_text: record.raw_text.clone(),
            source_text: source_text.to_string(),
            has_audio,
        };
        let samples = has_audio.then_some(samples);
        if let Err(err) = self
            .training
            .append_log(entry, samples, self.clock.now_ms())
        {
            self.set_training_error(&err);
        }
    }

    /// Startup upkeep: prunes expired log entries, or clears the log when `keep_log` is off.
    pub fn run_training_startup_maintenance(&self) {
        let res = if self.config().training.keep_log {
            self.training.prune_log(self.clock.now_ms())
        } else {
            self.training.clear_log()
        };
        if let Err(err) = res {
            self.set_training_error(&err);
        }
    }

    /// Returns the last utterance log / training data failure (kept apart from `last_error`).
    pub fn last_training_error(&self) -> Option<String> {
        match self.last_training_error.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// Returns the utterance log (newest first) after pruning expired entries.
    pub fn training_log(&self) -> JuResult<Vec<UtteranceLogEntry>> {
        self.training.load_log(self.clock.now_ms())
    }

    /// Clears the utterance log, keeping the training stock.
    pub fn clear_training_log(&self) -> JuResult<()> {
        self.training.clear_log()
    }

    /// Stocks a logged utterance with the corrected `transcription`.
    pub fn stock_utterance(&self, id: &str, transcription: &str) -> JuResult<StockedUtterance> {
        self.training
            .stock(id, transcription, &self.clock.now_iso())
    }

    /// Returns the training stock (newest first).
    pub fn training_stock(&self) -> JuResult<Vec<StockedUtterance>> {
        self.training.load_stock()
    }

    /// Returns the WAV bytes of a logged or stocked utterance for playback.
    pub fn training_audio(&self, source: AudioSource, id: &str) -> JuResult<Vec<u8>> {
        self.training.read_audio(source, id)
    }

    /// Plays a logged or stocked utterance via the configured [`AudioPlayback`].
    pub fn play_training_audio(
        &self,
        source: AudioSource,
        id: &str,
        device_name: Option<&str>,
        on_finish: Option<PlaybackFinishCallback>,
    ) -> JuResult<()> {
        let wav_bytes = self.training.read_audio(source, id)?;
        let configured_device = self.config().output_device_name;
        let target_device = device_name
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .or(configured_device);
        let mut playback = self
            .audio_playback
            .lock()
            .map_err(|_| JuError::AudioError("audio playback lock poisoned".to_string()))?;
        playback.start_playback(&wav_bytes, target_device.as_deref(), on_finish)
    }

    /// Stops any active training audio playback.
    pub fn stop_training_audio(&self) {
        match self.audio_playback.lock() {
            Ok(mut playback) => playback.stop_playback(),
            Err(poisoned) => poisoned.into_inner().stop_playback(),
        }
    }

    /// Returns `true` when training audio playback is active.
    pub fn is_training_audio_playing(&self) -> bool {
        match self.audio_playback.lock() {
            Ok(playback) => playback.is_playing(),
            Err(poisoned) => poisoned.into_inner().is_playing(),
        }
    }

    /// Updates the text of a stocked utterance.
    pub fn update_training_transcription(&self, id: &str, text: &str) -> JuResult<()> {
        self.training.update_transcription(id, text)
    }

    /// Deletes a stocked utterance and its audio.
    pub fn delete_training_stock(&self, id: &str) -> JuResult<()> {
        self.training.delete(id)
    }

    /// Returns counts and total duration of the training stock.
    pub fn training_summary(&self) -> JuResult<StockSummary> {
        self.training.summary()
    }

    /// Exports the stock as a dataset folder inside `parent_dir`.
    pub fn export_training_data(
        &self,
        parent_dir: &Path,
        only_unexported: bool,
    ) -> JuResult<ExportResult> {
        self.training.export(
            parent_dir,
            only_unexported,
            &export_dir_name(self.clock.now_ms()),
            &self.clock.now_iso(),
            env!("CARGO_PKG_VERSION"),
        )
    }

    /// Returns foreground apps seen at recording start (newest first, in memory only).
    pub fn recent_apps(&self) -> Vec<String> {
        match self.recent_apps.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// Returns mode candidates; a failed window listing yields an empty `windows`.
    pub fn app_candidates(&self) -> AppCandidates {
        AppCandidates {
            recent: self.recent_apps(),
            windows: self.os_adapter.list_window_apps().unwrap_or_default(),
        }
    }

    /// Returns the glossary editor (tests use it to inject a concurrent change).
    pub fn glossary_editor(&self) -> &GlossaryEditor {
        &self.glossary_editor
    }

    /// Returns the last failed glossary save, if the latest one failed.
    pub fn last_glossary_error(&self) -> Option<String> {
        match self.last_glossary_error.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    fn set_last_glossary_error(&self, message: Option<String>) {
        match self.last_glossary_error.lock() {
            Ok(mut guard) => *guard = message,
            Err(poisoned) => *poisoned.into_inner() = message,
        }
    }

    fn edit_glossary(
        &self,
        f: impl FnOnce(&mut GlossaryDocument) -> JuResult<EditOutcome>,
    ) -> JuResult<EditOutcome> {
        let path = self.config().glossary_path;
        let mut edit_rejected = false;
        let result = self
            .glossary_editor
            .edit(&path, self.clock.now_ms(), |document| {
                let outcome = f(document);
                edit_rejected = outcome.is_err();
                outcome
            });
        match result {
            Ok((glossary, outcome)) => {
                self.update_glossary(glossary);
                self.set_last_glossary_error(None);
                Ok(outcome)
            }
            Err(err) => {
                // Edit-rejection messages quote terms and aliases; diagnostics must not carry them.
                let summary = if edit_rejected {
                    GLOSSARY_EDIT_REJECTED_SUMMARY.to_string()
                } else {
                    err.to_string()
                };
                self.set_last_glossary_error(Some(summary));
                Err(err)
            }
        }
    }

    /// Adds a term (or new aliases to an existing term) to the glossary file.
    pub fn add_glossary_term(
        &self,
        term: &str,
        aliases: &[String],
        context_only: bool,
        note: &str,
    ) -> JuResult<EditOutcome> {
        self.edit_glossary(|doc| add_term(doc, term, aliases, context_only, note))
    }

    /// Adds a term (or new aliases to an existing term) with an explicit [`AliasScope`].
    pub fn add_glossary_term_with_scope(
        &self,
        term: &str,
        aliases: &[String],
        scope: &AliasScope,
        note: &str,
    ) -> JuResult<EditOutcome> {
        self.edit_glossary(|doc| add_term_with_scope(doc, term, aliases, scope, note))
    }

    /// Captures an alias candidate from either the active selection or the clipboard.
    pub fn capture_quick_register_context(
        &self,
        from_selection: bool,
        poll_attempts: usize,
        poll_interval: Duration,
    ) -> QuickRegisterContext {
        if !from_selection {
            let candidate = self
                .os_adapter
                .get_clipboard_text()
                .ok()
                .flatten()
                .and_then(|raw| normalize_quick_alias_candidate(&raw));
            let (initial_alias, source) = match candidate {
                Some(text) => (text, "clipboard".to_string()),
                None => (String::new(), "none".to_string()),
            };
            return QuickRegisterContext {
                initial_alias,
                source,
                active_app: String::new(),
                matched_mode: None,
            };
        }

        let active_app = self.os_adapter.active_app_name().unwrap_or_default();
        let matched_mode = resolve_mode(&self.glossary(), &active_app);
        let config = self.config();
        let behavior = resolve_mode_behavior(&config, matched_mode.as_deref());
        let shortcut = resolve_copy_shortcut(
            &active_app,
            &config.wsl_terminal_processes,
            self.os_adapter.target_os(),
            behavior.paste_shortcut_override.as_ref(),
        );
        if !poll_interval.is_zero() {
            self.os_adapter
                .wait_for_modifiers_released(Duration::from_millis(250));
        }
        let candidate = capture_selection_with_restore(
            &*self.os_adapter,
            &shortcut,
            config.restore_clipboard,
            poll_attempts,
            poll_interval,
        )
        .ok()
        .flatten()
        .and_then(|raw| normalize_quick_alias_candidate(&raw));
        let (initial_alias, source) = match candidate {
            Some(text) => (text, "selection".to_string()),
            None => (String::new(), "none".to_string()),
        };
        QuickRegisterContext {
            initial_alias,
            source,
            active_app,
            matched_mode,
        }
    }

    /// Lists `(other term, text)` pairs that overlap the new aliases (no write).
    pub fn check_alias_collisions(
        &self,
        term: &str,
        aliases: &[String],
    ) -> JuResult<Vec<(String, String)>> {
        let document = self
            .glossary_editor
            .read_document(&self.config().glossary_path)?;
        Ok(alias_collisions(&document, term, aliases))
    }

    /// Removes every entry of `term` from the glossary file.
    pub fn remove_glossary_term(&self, term: &str) -> JuResult<EditOutcome> {
        self.edit_glossary(|doc| remove_term(doc, term).map(|_| EditOutcome::default()))
    }

    /// Removes one alias of `term` from the glossary file.
    pub fn remove_glossary_alias(&self, term: &str, alias: &str) -> JuResult<EditOutcome> {
        self.edit_glossary(|doc| remove_alias(doc, term, alias).map(|()| EditOutcome::default()))
    }

    /// Adds an empty mode to the glossary file.
    pub fn add_glossary_mode(&self, name: &str) -> JuResult<EditOutcome> {
        self.edit_glossary(|doc| add_mode(doc, name).map(|()| EditOutcome::default()))
    }

    /// Removes a mode from the glossary file (warns when a mode rule still uses the name).
    pub fn remove_glossary_mode(&self, name: &str) -> JuResult<EditOutcome> {
        let behavior_names: Vec<String> = self
            .config()
            .mode_behaviors
            .iter()
            .map(|behavior| behavior.mode_name.clone())
            .collect();
        self.edit_glossary(|doc| remove_mode(doc, name, &behavior_names))
    }

    /// Adds an app to a mode in the glossary file.
    pub fn add_app_to_mode(&self, mode: &str, app: &str) -> JuResult<EditOutcome> {
        self.edit_glossary(|doc| add_app_to_mode(doc, mode, app))
    }

    /// Removes an app from a mode in the glossary file.
    pub fn remove_app_from_mode(&self, mode: &str, app: &str) -> JuResult<EditOutcome> {
        self.edit_glossary(|doc| {
            remove_app_from_mode(doc, mode, app).map(|()| EditOutcome::default())
        })
    }

    fn dispatch_http_async(
        &self,
        endpoint_url: Option<String>,
        allow_external: bool,
        payload: ju_core::features::routing::model::EndpointPayload,
    ) {
        let Some(url) = endpoint_url else {
            set_last_error(
                &self.last_error,
                "output error: endpoint_url is not configured for HTTP output".to_string(),
            );
            return;
        };

        let handle = self
            .runtime_handle
            .clone()
            .or_else(|| tokio::runtime::Handle::try_current().ok());

        let Some(rt) = handle else {
            set_last_error(
                &self.last_error,
                "output error: no Tokio runtime available for HTTP endpoint delivery".to_string(),
            );
            return;
        };

        let client = Arc::clone(&self.endpoint_client);
        let last_error = Arc::clone(&self.last_error);
        let join_handle = rt.spawn(async move {
            if let Err(err) = client.post_payload(&url, allow_external, &payload).await {
                set_last_error(&last_error, err.to_string());
            }
        });

        if let Ok(mut pending) = self.pending_http_tasks.lock() {
            pending.retain(|task| !task.is_finished());
            pending.push(join_handle);
        }
    }

    /// Awaits all pending background HTTP endpoint tasks (for deterministic testing and shutdown).
    pub async fn flush_pending_http(&self) {
        let handles = match self.pending_http_tasks.lock() {
            Ok(mut guard) => std::mem::take(&mut *guard),
            Err(poisoned) => std::mem::take(&mut *poisoned.into_inner()),
        };
        for handle in handles {
            let _ = handle.await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::infra::audio_capture::MockAudioCapture;
    use crate::infra::http_client::MockEndpointClient;
    use crate::infra::os_adapter::{ManualDelayScheduler, MockOsAdapter};
    use crate::infra::translation_engine::MockTranslationEngine;
    use crate::infra::whisper_engine::MockWhisperEngine;
    use ju_core::features::audio::service::TARGET_SAMPLE_RATE_HZ;
    use ju_core::features::routing::model::TargetOs;
    use ju_core::shared::clock::FixedClock;
    use tempfile::TempDir;

    fn build_orchestrator() -> (TempDir, Orchestrator) {
        let temp = TempDir::new().expect("tempdir");
        let storage = AppStorage::new(temp.path().join("appdata")).expect("storage");
        let config = storage.load_or_init_config().expect("config");
        let orchestrator = Orchestrator::new(
            storage,
            config,
            VoiceGlossary::default(),
            Arc::new(Mutex::new(MockAudioCapture::new(
                Vec::new(),
                Vec::new(),
                TARGET_SAMPLE_RATE_HZ,
            ))),
            Arc::new(Mutex::new(MockWhisperEngine::new("", "test"))),
            Arc::new(Mutex::new(MockTranslationEngine::new("test"))),
            Arc::new(MockOsAdapter::new(TargetOs::Windows, "Code.exe")),
            Arc::new(MockEndpointClient::new()),
            Arc::new(ManualDelayScheduler::new()),
            Arc::new(FixedClock::new("2026-12-20T01:02:03Z", 1_797_728_523_000)),
            None,
        )
        .expect("orchestrator");
        (temp, orchestrator)
    }

    #[test]
    fn finish_startup_stays_idle_and_allows_recording_after_non_fatal_error() {
        let (_temp, orchestrator) = build_orchestrator();
        orchestrator.begin_startup();
        orchestrator.record_non_fatal_error("quick hotkey collision");
        orchestrator.finish_startup();

        assert_eq!(orchestrator.state(), AppState::Idle);
        assert_eq!(
            orchestrator.last_error().as_deref(),
            Some("quick hotkey collision")
        );
        assert!(orchestrator.start_recording().is_ok());
    }

    #[test]
    fn finish_startup_enters_error_after_fatal_startup_error() {
        let (_temp, orchestrator) = build_orchestrator();
        orchestrator.begin_startup();
        orchestrator.record_error_if_inactive("model missing");
        orchestrator.finish_startup();

        assert!(matches!(orchestrator.state(), AppState::Error { .. }));
        assert!(orchestrator.start_recording().is_err());
    }
}
