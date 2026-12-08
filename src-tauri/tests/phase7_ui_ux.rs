//! Phase 7: UI/UX improvement scenarios (automatic JapaneseOnly fallback when the
//! translation model stops, and badge position persistence) driven through the
//! Presentation [`AppController`] with mock adapters and a fake clock.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use ju::infra::audio_capture::{AudioDeviceInfo, MockAudioCapture};
use ju::infra::http_client::MockEndpointClient;
use ju::infra::orchestrator::{AppState, Orchestrator, PipelineRunOutcome};
use ju::infra::os_adapter::{ManualDelayScheduler, MockOsAdapter};
use ju::infra::storage::AppStorage;
use ju::infra::translation_engine::MockTranslationEngine;
use ju::infra::whisper_engine::MockWhisperEngine;
use ju::presentation::commands::AppController;
use ju_core::features::audio::service::TARGET_SAMPLE_RATE_HZ;
use ju_core::features::config::model::{
    BadgePosition, LanguageOutputMode, ModeBehavior, OutputDestination,
};
use ju_core::features::glossary::model::VoiceGlossary;
use ju_core::features::routing::model::TargetOs;
use ju_core::shared::clock::Clock;
use tempfile::TempDir;

struct FakeClock {
    ms: AtomicU64,
}

impl Clock for FakeClock {
    fn now_iso(&self) -> String {
        format!("2026-12-08T10:00:00.{:03}Z", self.now_ms() % 1_000)
    }

    fn now_ms(&self) -> u64 {
        self.ms.load(Ordering::SeqCst)
    }
}

fn voiced_pcm_500ms() -> Vec<f32> {
    (0..8_000)
        .map(|i| if (i / 4) % 2 == 0 { 0.25 } else { -0.25 })
        .collect()
}

struct Harness {
    _temp: TempDir,
    temp_path: PathBuf,
    storage: AppStorage,
    orchestrator: Arc<Orchestrator>,
    controller: AppController,
    os_adapter: Arc<MockOsAdapter>,
    translation_engine: Arc<Mutex<MockTranslationEngine>>,
}

fn build() -> Harness {
    let temp = TempDir::new().expect("tempdir");
    let temp_path = temp.path().to_path_buf();
    let storage = AppStorage::new(temp_path.join("appdata")).expect("storage");
    let config = storage.load_or_init_config().expect("config");
    let audio_capture = Arc::new(Mutex::new(MockAudioCapture::new(
        vec![AudioDeviceInfo {
            name: "Mic".to_string(),
            is_default: true,
        }],
        voiced_pcm_500ms(),
        TARGET_SAMPLE_RATE_HZ,
    )));
    let whisper_engine = Arc::new(Mutex::new(MockWhisperEngine::new(
        "今日はいい天気です。",
        "whisper-translate-must-not-be-used",
    )));
    let translation_engine = Arc::new(Mutex::new(MockTranslationEngine::new(
        "It is nice weather today.",
    )));
    let os_adapter = Arc::new(MockOsAdapter::new(TargetOs::Windows, "notepad.exe"));
    let clock = Arc::new(FakeClock {
        ms: AtomicU64::new(5_000),
    });

    let orchestrator = Arc::new(
        Orchestrator::new(
            storage.clone(),
            config,
            VoiceGlossary::default(),
            audio_capture,
            whisper_engine,
            translation_engine.clone(),
            os_adapter.clone(),
            Arc::new(MockEndpointClient::new()),
            Arc::new(ManualDelayScheduler::new()),
            clock,
            None,
        )
        .expect("orchestrator"),
    );
    let controller = AppController::new(
        Arc::clone(&orchestrator),
        PathBuf::from(r"C:\Program Files\ju\ju.exe"),
        Vec::new(),
    );

    Harness {
        _temp: temp,
        temp_path,
        storage,
        orchestrator,
        controller,
        os_adapter,
        translation_engine,
    }
}

impl Harness {
    fn write_gguf(&self, name: &str) -> String {
        let path = self.temp_path.join(name);
        std::fs::write(&path, b"GGUF\x03\x00\x00\x00mock").expect("write gguf");
        path.to_string_lossy().into_owned()
    }

    fn english_mode_behavior() -> ModeBehavior {
        ModeBehavior {
            mode_name: "翻訳".to_string(),
            language_output: LanguageOutputMode::EnglishTranslationOnly,
            output_destination: OutputDestination::ActiveWindowPaste,
            ..ModeBehavior::default()
        }
    }

    /// Configures Whisper + translation models with English-only default output and loads both.
    fn configure_english_with_translation(&self) {
        let mut cfg = self.controller.get_config();
        cfg.model_path = self.write_gguf("whisper.gguf");
        cfg.translation_model_path = self.write_gguf("plamo-3-translate.gguf");
        cfg.restore_clipboard = false;
        cfg.default_language_output = LanguageOutputMode::EnglishTranslationOnly;
        cfg.mode_behaviors = vec![Self::english_mode_behavior()];
        let saved = self.controller.save_config(cfg).expect("save config");
        assert_eq!(
            saved.default_language_output,
            LanguageOutputMode::EnglishTranslationOnly
        );
        self.controller.reload_model().expect("load whisper");
        self.controller
            .reload_translation_model()
            .expect("load translation model");
        assert!(self.controller.get_status().translation_model_loaded);
    }
}

#[test]
fn scenario1_unload_reverts_to_japanese_only_and_next_recording_succeeds() {
    let h = build();
    h.configure_english_with_translation();
    let unloads_before = h.translation_engine.lock().expect("lock").unload_count();

    let updated = h.controller.unload_translation_model().expect("unload");

    // Engine stopped, global default reverted and persisted, status reflects it.
    assert!(!h.controller.get_status().translation_model_loaded);
    assert_eq!(
        h.translation_engine.lock().expect("lock").unload_count(),
        unloads_before + 1
    );
    assert_eq!(
        updated.default_language_output,
        LanguageOutputMode::JapaneseOnly
    );
    let persisted = h.storage.load_or_init_config().expect("persisted");
    assert_eq!(
        persisted.default_language_output,
        LanguageOutputMode::JapaneseOnly
    );
    assert_eq!(
        h.controller.get_status().default_language_output,
        LanguageOutputMode::JapaneseOnly
    );
    // Per-mode overrides and the configured model path are untouched.
    assert_eq!(
        persisted.mode_behaviors,
        vec![Harness::english_mode_behavior()]
    );
    assert!(!persisted.translation_model_path.is_empty());

    // The next recording (no mode match) completes as a Japanese transcription.
    h.orchestrator.start_recording().expect("start recording");
    let outcome = h
        .orchestrator
        .stop_recording_and_process()
        .expect("recording must not fail after unload");
    let PipelineRunOutcome::Completed { record, .. } = outcome else {
        panic!("expected Completed");
    };
    assert_eq!(record.translated_text, None);
    assert_eq!(record.final_text, "今日はいい天気です。");
    assert_eq!(
        h.os_adapter.clipboard_text().as_deref(),
        Some("今日はいい天気です。")
    );
    assert!(h
        .translation_engine
        .lock()
        .expect("lock")
        .recorded_requests()
        .is_empty());
    assert_eq!(h.orchestrator.state(), AppState::Idle);

    // Already JapaneseOnly: unloading again succeeds without changing anything.
    let again = h
        .controller
        .unload_translation_model()
        .expect("unload again");
    assert_eq!(
        again.default_language_output,
        LanguageOutputMode::JapaneseOnly
    );
    assert_eq!(h.storage.load_or_init_config().expect("persisted"), again);
}

#[test]
fn scenario2_saving_empty_translation_path_unloads_and_normalizes_to_japanese_only() {
    let h = build();
    h.configure_english_with_translation();
    let unloads_before = h.translation_engine.lock().expect("lock").unload_count();

    let mut cleared = h.controller.get_config();
    cleared.translation_model_path = "   ".to_string();
    cleared.default_language_output = LanguageOutputMode::BilingualJaEn;
    let saved = h.controller.save_config(cleared).expect("save cleared");

    assert_eq!(
        saved.default_language_output,
        LanguageOutputMode::JapaneseOnly
    );
    assert!(!h.controller.get_status().translation_model_loaded);
    assert_eq!(
        h.translation_engine.lock().expect("lock").unload_count(),
        unloads_before + 1
    );
    let persisted = h.storage.load_or_init_config().expect("persisted");
    assert_eq!(
        persisted.default_language_output,
        LanguageOutputMode::JapaneseOnly
    );
    assert_eq!(
        persisted.mode_behaviors,
        vec![Harness::english_mode_behavior()]
    );
    assert_eq!(h.controller.get_config(), persisted);

    // Saving with an empty path from the start also normalizes (no model was ever set).
    let mut again = h.controller.get_config();
    again.translation_model_path = String::new();
    again.default_language_output = LanguageOutputMode::EnglishTranslationOnly;
    let saved = h.controller.save_config(again).expect("save again");
    assert_eq!(
        saved.default_language_output,
        LanguageOutputMode::JapaneseOnly
    );
}

#[test]
fn scenario3_badge_position_is_saved_and_reported_in_diagnostics() {
    let h = build();
    assert_eq!(
        h.controller.get_config().badge_position,
        BadgePosition::BottomRight
    );
    assert!(h
        .controller
        .get_diagnostics()
        .contains("badge_position: BottomRight"));

    for (pos, label) in [
        (BadgePosition::BottomCenter, "BottomCenter"),
        (BadgePosition::BottomLeft, "BottomLeft"),
        (BadgePosition::TopRight, "TopRight"),
        (BadgePosition::TopCenter, "TopCenter"),
        (BadgePosition::TopLeft, "TopLeft"),
        (BadgePosition::BottomRight, "BottomRight"),
    ] {
        let mut cfg = h.controller.get_config();
        cfg.badge_position = pos.clone();
        let saved = h.controller.save_config(cfg).expect("save badge position");
        assert_eq!(saved.badge_position, pos);
        assert_eq!(
            h.storage
                .load_or_init_config()
                .expect("persisted")
                .badge_position,
            pos
        );
        assert!(h
            .controller
            .get_diagnostics()
            .contains(&format!("badge_position: {label}")));
    }
}
