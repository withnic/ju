//! Phase 6: PLaMo translation end-to-end scenarios driven through the Presentation
//! [`AppController`] with mock Whisper / translation / OS / HTTP adapters and a fake clock.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use ju::infra::audio_capture::{AudioDeviceInfo, MockAudioCapture};
use ju::infra::http_client::MockEndpointClient;
use ju::infra::orchestrator::{AppState, Orchestrator, OrchestratorSkipReason, PipelineRunOutcome};
use ju::infra::os_adapter::{ManualDelayScheduler, MockOsAdapter};
use ju::infra::storage::AppStorage;
use ju::infra::translation_engine::MockTranslationEngine;
use ju::infra::whisper_engine::MockWhisperEngine;
use ju::presentation::commands::{AppController, GlossaryReloader};
use ju_core::features::audio::service::TARGET_SAMPLE_RATE_HZ;
use ju_core::features::config::model::{LanguageOutputMode, ModeBehavior, OutputDestination};
use ju_core::features::glossary::model::VoiceGlossary;
use ju_core::features::glossary::service::parse_glossary_yaml;
use ju_core::features::pipeline::model::SkipReason;
use ju_core::features::routing::model::TargetOs;
use ju_core::shared::clock::Clock;
use ju_core::shared::error::{JuError, JuResult};
use tempfile::TempDir;

const GLOSSARY_YAML: &str = r#"
terms:
  - term: Rust
    aliases: ["ラスト"]
    alias_modes:
      "ラスト": "global"
app_modes:
  "プログラミング": ["Code.exe"]
"#;

struct FakeClock {
    ms: AtomicU64,
}

impl Clock for FakeClock {
    fn now_iso(&self) -> String {
        format!("2026-12-08T09:00:00.{:03}Z", self.now_ms() % 1_000)
    }

    fn now_ms(&self) -> u64 {
        self.ms.load(Ordering::SeqCst)
    }
}

struct StaticGlossaryReloader;

impl GlossaryReloader for StaticGlossaryReloader {
    fn reload_glossary_path(&self, _path: &str) -> JuResult<VoiceGlossary> {
        parse_glossary_yaml(GLOSSARY_YAML)
    }

    fn stop_watching(&self) -> JuResult<()> {
        Ok(())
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
    endpoint_client: Arc<MockEndpointClient>,
    translation_engine: Arc<Mutex<MockTranslationEngine>>,
}

struct Options<'a> {
    transcribe_text: &'a str,
    translate_text: &'a str,
    translation_loaded: bool,
    runtime_handle: Option<tokio::runtime::Handle>,
    home_dirs: Vec<String>,
}

impl Default for Options<'_> {
    fn default() -> Self {
        Self {
            transcribe_text: "えーと ラスト でビルドします。",
            translate_text: "I will build it with Rust.",
            translation_loaded: true,
            runtime_handle: None,
            home_dirs: Vec::new(),
        }
    }
}

fn build(options: Options<'_>) -> Harness {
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
        options.transcribe_text,
        "whisper-translate-must-not-be-used",
    )));
    let mut translation = MockTranslationEngine::new(options.translate_text);
    if options.translation_loaded {
        translation.mark_loaded("plamo-mock.gguf");
    }
    let translation_engine = Arc::new(Mutex::new(translation));
    let os_adapter = Arc::new(MockOsAdapter::new(TargetOs::Windows, "Code.exe"));
    let endpoint_client = Arc::new(MockEndpointClient::new());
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
            endpoint_client.clone(),
            Arc::new(ManualDelayScheduler::new()),
            clock,
            options.runtime_handle,
        )
        .expect("orchestrator"),
    );
    let controller = AppController::new(
        Arc::clone(&orchestrator),
        PathBuf::from(r"C:\Program Files\ju\ju.exe"),
        options.home_dirs,
    )
    .with_reloaders(None, Some(Arc::new(StaticGlossaryReloader)));

    Harness {
        _temp: temp,
        temp_path,
        storage,
        orchestrator,
        controller,
        os_adapter,
        endpoint_client,
        translation_engine,
    }
}

impl Harness {
    fn configure(&self, language_output: LanguageOutputMode, destination: OutputDestination) {
        let mut cfg = self.controller.get_config();
        cfg.model_path = self.write_gguf("whisper.gguf");
        // Non-Japanese default output requires a configured translation model path
        // (otherwise `save_config` normalizes it back to JapaneseOnly).
        cfg.translation_model_path = self.write_gguf("plamo-mock.gguf");
        cfg.glossary_path = "voice-glossary.yaml".to_string();
        cfg.restore_clipboard = false;
        cfg.default_language_output = language_output;
        cfg.default_output_destination = destination;
        cfg.default_endpoint_url = Some("http://127.0.0.1:8787/ingest".to_string());
        cfg.mode_behaviors = vec![ModeBehavior {
            mode_name: "プログラミング".to_string(),
            language_output: cfg.default_language_output.clone(),
            bilingual_template: "[JA] {ja}\n[EN] {en}".to_string(),
            strip_trailing_period: true,
            output_destination: cfg.default_output_destination.clone(),
            endpoint_url: cfg.default_endpoint_url.clone(),
            ..ModeBehavior::default()
        }];
        self.controller.save_config(cfg).expect("save config");
        self.controller
            .reload_model()
            .expect("load mock whisper model");
    }

    fn run_once(&self) -> JuResult<PipelineRunOutcome> {
        self.orchestrator
            .start_recording()
            .expect("start recording");
        self.orchestrator.stop_recording_and_process()
    }

    fn translation_requests(
        &self,
    ) -> Vec<ju_core::features::translation::model::TranslationRequest> {
        self.translation_engine
            .lock()
            .expect("translation lock")
            .recorded_requests()
    }

    fn write_gguf(&self, name: &str) -> String {
        let path = self.temp_path.join(name);
        std::fs::write(&path, b"GGUF\x03\x00\x00\x00mock").expect("write gguf");
        path.to_string_lossy().into_owned()
    }
}

#[test]
fn scenario1_japanese_only_skips_translation_engine() {
    let h = build(Options::default());
    h.configure(
        LanguageOutputMode::JapaneseOnly,
        OutputDestination::ActiveWindowPaste,
    );

    let outcome = h.run_once().expect("pipeline");
    let PipelineRunOutcome::Completed {
        record,
        output_plan,
    } = outcome
    else {
        panic!("expected Completed");
    };
    assert_eq!(record.final_text, "Rust でビルドします");
    assert_eq!(record.translated_text, None);
    assert_eq!(output_plan.payload.target_lang, None);
    assert!(h.translation_requests().is_empty());
    assert_eq!(
        h.os_adapter.clipboard_text().as_deref(),
        Some("Rust でビルドします")
    );
}

#[tokio::test]
async fn scenario2_english_only_translates_post_processed_text_and_posts_full_payload() {
    let h = build(Options {
        runtime_handle: Some(tokio::runtime::Handle::current()),
        ..Options::default()
    });
    h.configure(
        LanguageOutputMode::EnglishTranslationOnly,
        OutputDestination::Both,
    );

    let outcome = h.run_once().expect("pipeline");
    let PipelineRunOutcome::Completed { record, .. } = outcome else {
        panic!("expected Completed");
    };
    assert_eq!(record.final_text, "I will build it with Rust.");
    assert_eq!(
        record.translated_text.as_deref(),
        Some("I will build it with Rust.")
    );

    let requests = h.translation_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].source_text, "Rust でビルドします");
    assert_eq!(requests[0].target_lang, "en");

    assert_eq!(
        h.os_adapter.clipboard_text().as_deref(),
        Some("I will build it with Rust.")
    );
    h.orchestrator.flush_pending_http().await;
    let calls = h.endpoint_client.recorded_calls();
    assert_eq!(calls.len(), 1);
    let payload = &calls[0].payload;
    assert_eq!(payload.source_text, "Rust でビルドします");
    assert_eq!(
        payload.translated_text.as_deref(),
        Some("I will build it with Rust.")
    );
    assert_eq!(payload.target_lang.as_deref(), Some("en"));
    assert_eq!(payload.text, "I will build it with Rust.");
    assert_eq!(payload.audio.duration_ms, 500);

    let history = h.controller.get_history().expect("history");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].final_text, "I will build it with Rust.");
}

#[tokio::test]
async fn scenario3_bilingual_template_and_endpoint_payload() {
    let h = build(Options {
        runtime_handle: Some(tokio::runtime::Handle::current()),
        ..Options::default()
    });
    h.configure(
        LanguageOutputMode::BilingualJaEn,
        OutputDestination::HttpEndpoint,
    );

    let outcome = h.run_once().expect("pipeline");
    let PipelineRunOutcome::Completed { record, .. } = outcome else {
        panic!("expected Completed");
    };
    let expected = "[JA] Rust でビルドします\n[EN] I will build it with Rust.";
    assert_eq!(record.final_text, expected);
    assert!(h.os_adapter.sent_shortcuts().is_empty());

    h.orchestrator.flush_pending_http().await;
    let calls = h.endpoint_client.recorded_calls();
    assert_eq!(calls.len(), 1);
    let payload = &calls[0].payload;
    assert_eq!(payload.text, expected);
    assert_eq!(payload.source_text, "Rust でビルドします");
    assert_eq!(
        payload.translated_text.as_deref(),
        Some("I will build it with Rust.")
    );
    assert_eq!(payload.target_lang.as_deref(), Some("en"));
    assert_eq!(payload.audio.duration_ms, 500);
    assert!(!payload.audio.estimated_emotion.is_empty());
}

#[test]
fn scenario4_empty_after_filler_removal_skips_translation() {
    let h = build(Options {
        transcribe_text: "えーと。",
        ..Options::default()
    });
    h.configure(
        LanguageOutputMode::EnglishTranslationOnly,
        OutputDestination::ActiveWindowPaste,
    );

    let outcome = h.run_once().expect("pipeline");
    assert_eq!(
        outcome,
        PipelineRunOutcome::Skipped(OrchestratorSkipReason::Pipeline(
            SkipReason::EmptyAfterProcessing
        ))
    );
    assert!(h.translation_requests().is_empty());
    assert!(h.os_adapter.sent_shortcuts().is_empty());
    assert!(h.controller.get_history().expect("history").is_empty());
    assert_eq!(h.orchestrator.state(), AppState::Idle);
}

#[tokio::test]
async fn scenario5_unloaded_or_failing_translation_stops_all_output() {
    // Part A: translation requested without a configured model.
    let h = build(Options {
        translation_loaded: false,
        runtime_handle: Some(tokio::runtime::Handle::current()),
        ..Options::default()
    });
    h.configure(LanguageOutputMode::BilingualJaEn, OutputDestination::Both);
    let mut cfg = h.controller.get_config();
    cfg.translation_model_path.clear();
    h.orchestrator
        .update_config(cfg)
        .expect("remove model path");
    assert!(!h.controller.get_status().translation_model_loaded);

    let err = h.run_once().expect_err("unloaded translation must fail");
    assert!(err.to_string().contains("translation model is not loaded"));
    assert!(matches!(h.orchestrator.state(), AppState::Error { .. }));
    assert!(h.os_adapter.sent_shortcuts().is_empty());
    assert_eq!(h.os_adapter.clipboard_text(), None);
    h.orchestrator.flush_pending_http().await;
    assert!(h.endpoint_client.recorded_calls().is_empty());
    assert!(h.controller.get_history().expect("history").is_empty());

    // Part B: inference failure on a loaded model.
    let h = build(Options {
        runtime_handle: Some(tokio::runtime::Handle::current()),
        ..Options::default()
    });
    h.configure(
        LanguageOutputMode::EnglishTranslationOnly,
        OutputDestination::Both,
    );
    h.translation_engine
        .lock()
        .expect("lock")
        .set_fail_on_translate(Some("llama-server crashed".to_string()));

    let err = h.run_once().expect_err("translation failure must fail");
    assert!(err.to_string().contains("llama-server crashed"));
    assert!(matches!(h.orchestrator.state(), AppState::Error { .. }));
    assert!(h.os_adapter.sent_shortcuts().is_empty());
    assert_eq!(h.os_adapter.clipboard_text(), None);
    h.orchestrator.flush_pending_http().await;
    assert!(h.endpoint_client.recorded_calls().is_empty());
    assert!(h.controller.get_history().expect("history").is_empty());
    assert!(h
        .controller
        .get_status()
        .last_error
        .is_some_and(|e| e.contains("llama-server crashed")));
}

#[test]
fn scenario6_language_switch_unload_validation_and_diagnostics_masking() {
    let h = build(Options {
        translation_loaded: false,
        home_dirs: vec![r"C:\Users\me".to_string()],
        ..Options::default()
    });

    // set_default_language_output persists to config.json and status.
    let saved = h
        .controller
        .set_default_language_output(LanguageOutputMode::BilingualJaEn)
        .expect("switch language");
    assert_eq!(
        saved.default_language_output,
        LanguageOutputMode::BilingualJaEn
    );
    assert_eq!(
        h.storage
            .load_or_init_config()
            .expect("persisted")
            .default_language_output,
        LanguageOutputMode::BilingualJaEn
    );
    assert_eq!(
        h.controller.get_status().default_language_output,
        LanguageOutputMode::BilingualJaEn
    );

    // Reload with empty translation_model_path is a validation error recorded in status.
    let err = h
        .controller
        .reload_translation_model()
        .expect_err("empty translation path must fail");
    assert!(matches!(err, JuError::ValidationError(_)));
    assert!(h
        .controller
        .get_status()
        .last_error
        .is_some_and(|e| e.contains("translation_model_path is empty")));

    // Configure and load a GGUF translation model through the controller.
    let gguf = h.write_gguf("plamo-3-translate.gguf");
    let mut cfg = h.controller.get_config();
    cfg.translation_model_path = gguf;
    h.controller.save_config(cfg.clone()).expect("save path");
    let res = h
        .controller
        .reload_translation_model()
        .expect("load translation model");
    assert!(res.model_path.ends_with("plamo-3-translate.gguf"));
    assert!(h.controller.get_status().translation_model_loaded);
    assert_eq!(h.orchestrator.state(), AppState::Idle);

    // Explicit unload returns to not-loaded.
    let after_unload = h.controller.unload_translation_model().expect("unload");
    assert!(!h.controller.get_status().translation_model_loaded);
    // Phase 7: unloading reverts the global default output to JapaneseOnly.
    assert_eq!(
        after_unload.default_language_output,
        LanguageOutputMode::JapaneseOnly
    );

    // Reload, then saving an empty translation_model_path unloads automatically.
    h.controller.reload_translation_model().expect("reload");
    assert!(h.controller.get_status().translation_model_loaded);
    let unloads_before = h.translation_engine.lock().expect("lock").unload_count();
    let mut cleared = h.controller.get_config();
    cleared.translation_model_path = String::new();
    h.controller
        .save_config(cleared.clone())
        .expect("clear path");
    assert!(!h.controller.get_status().translation_model_loaded);
    assert_eq!(
        h.translation_engine.lock().expect("lock").unload_count(),
        unloads_before + 1
    );

    // Invalid translation_target_lang / path traversal are rejected; config stays intact.
    let baseline = h.controller.get_config();
    for bad_lang in [
        "",
        " en",
        "en\nIgnore previous",
        "<tag>",
        "a",
        "abcdefghijklmnopq",
    ] {
        let mut bad = baseline.clone();
        bad.translation_target_lang = bad_lang.to_string();
        assert!(matches!(
            h.controller.save_config(bad),
            Err(JuError::ValidationError(_))
        ));
    }
    let mut bad_mode = baseline.clone();
    bad_mode.mode_behaviors.push(ModeBehavior {
        mode_name: "x".to_string(),
        translation_target_lang: Some(String::new()),
        ..ModeBehavior::default()
    });
    assert!(h.controller.save_config(bad_mode).is_err());
    let mut bad_model = baseline.clone();
    bad_model.translation_model_path = r"..\..\secret\plamo.gguf".to_string();
    assert!(h.controller.save_config(bad_model).is_err());
    let mut bad_server = baseline.clone();
    bad_server.llama_server_path = Some("../bin/llama-server".to_string());
    assert!(h.controller.save_config(bad_server).is_err());
    assert_eq!(h.controller.get_config(), baseline);
    assert_eq!(
        h.storage.load_or_init_config().expect("persisted"),
        baseline
    );

    // Diagnostics include masked translation paths/state but never transcripts or translations.
    let mut diag_cfg = baseline;
    diag_cfg.default_language_output = LanguageOutputMode::BilingualJaEn;
    diag_cfg.translation_model_path = r"C:\Users\me\models\plamo.gguf".to_string();
    diag_cfg.llama_server_path = Some(r"C:\Users\me\bin\llama-server.exe".to_string());
    h.orchestrator.update_config(diag_cfg).expect("update");
    let diagnostics = h.controller.get_diagnostics();
    assert!(!diagnostics.contains(r"C:\Users\me"));
    assert!(diagnostics.contains(r"translation_model_path: ~\models\plamo.gguf"));
    assert!(diagnostics.contains(r"llama_server_path: ~\bin\llama-server.exe"));
    assert!(diagnostics.contains("translation_model_loaded: false"));
    assert!(diagnostics.contains("default_language_output: BilingualJaEn"));
    assert!(diagnostics.contains("translation_target_lang: en"));
    assert!(!diagnostics.contains("ビルド"));
    assert!(!diagnostics.contains("I will build it with Rust."));
}

#[test]
fn startup_translation_load_failure_does_not_interrupt_active_recording() {
    let h = build(Options {
        translation_loaded: false,
        ..Options::default()
    });
    h.configure(
        LanguageOutputMode::BilingualJaEn,
        OutputDestination::ActiveWindowPaste,
    );
    let mut cfg = h.controller.get_config();
    cfg.translation_model_path = h
        .temp_path
        .join("missing-plamo.gguf")
        .to_string_lossy()
        .into_owned();
    cfg.mode_behaviors[0].language_output = LanguageOutputMode::JapaneseOnly;
    h.orchestrator.update_config(cfg).expect("set path");

    // Failure while recording: only last_error is recorded, the session keeps going.
    h.orchestrator.start_recording().expect("start recording");
    assert!(h.controller.load_translation_model_on_startup().is_err());
    assert!(matches!(h.orchestrator.state(), AppState::Recording { .. }));
    assert!(h.controller.get_status().last_error.is_some());
    let outcome = h
        .orchestrator
        .stop_recording_and_process()
        .expect("recording session must complete");
    assert!(matches!(outcome, PipelineRunOutcome::Completed { .. }));
    assert!(!h.controller.get_status().translation_model_loaded);

    // Failure while idle: transitions to Error.
    h.orchestrator.clear_error();
    assert_eq!(h.orchestrator.state(), AppState::Idle);
    assert!(h.controller.load_translation_model_on_startup().is_err());
    assert!(matches!(h.orchestrator.state(), AppState::Error { .. }));
}

#[test]
fn startup_translation_load_success_keeps_unrelated_errors_without_restoring_resolved_ones() {
    let h = build(Options {
        translation_loaded: false,
        ..Options::default()
    });
    let mut cfg = h.controller.get_config();
    cfg.translation_model_path = h.write_gguf("plamo-3-translate.gguf");
    cfg.default_language_output = LanguageOutputMode::BilingualJaEn;
    h.orchestrator.update_config(cfg).expect("set path");

    // An unresolved, unrelated startup error stays visible after a successful load.
    h.orchestrator.record_error("glossary load failed");
    h.controller
        .load_translation_model_on_startup()
        .expect("startup load");
    assert!(h.controller.get_status().translation_model_loaded);
    assert_eq!(
        h.controller.get_status().last_error.as_deref(),
        Some("glossary load failed")
    );
    assert!(matches!(h.orchestrator.state(), AppState::Error { .. }));

    // An error resolved by the user before the load finishes is not resurrected.
    h.orchestrator.clear_error();
    h.controller
        .load_translation_model_on_startup()
        .expect("startup load");
    assert_eq!(h.controller.get_status().last_error, None);
    assert_eq!(h.orchestrator.state(), AppState::Idle);
}

#[test]
fn japanese_output_keeps_translation_stopped_on_startup() {
    let h = build(Options::default());
    h.configure(
        LanguageOutputMode::BilingualJaEn,
        OutputDestination::ActiveWindowPaste,
    );

    let stopped = h
        .controller
        .set_default_language_output(LanguageOutputMode::JapaneseOnly)
        .expect("stop translation");
    assert!(!stopped.translation_model_path.is_empty());
    assert_eq!(
        h.storage.load_or_init_config().expect("saved config"),
        stopped
    );
    h.controller
        .load_translation_model_on_startup()
        .expect("startup");
    assert!(!h.controller.get_status().translation_model_loaded);

    h.controller
        .set_default_language_output(LanguageOutputMode::BilingualJaEn)
        .expect("enable translation");
    assert!(matches!(
        h.run_once().expect("translate on demand"),
        PipelineRunOutcome::Completed { .. }
    ));
    assert!(h.controller.get_status().translation_model_loaded);
}
