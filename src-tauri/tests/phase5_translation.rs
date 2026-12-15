//! Phase 5: Orchestrator x PLaMo translation pipeline integration tests (mock engines only).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use ju::infra::audio_capture::MockAudioCapture;
use ju::infra::http_client::MockEndpointClient;
use ju::infra::orchestrator::{AppState, Orchestrator, OrchestratorSkipReason, PipelineRunOutcome};
use ju::infra::os_adapter::{ManualDelayScheduler, MockOsAdapter};
use ju::infra::storage::AppStorage;
use ju::infra::translation_engine::MockTranslationEngine;
use ju::infra::whisper_engine::{MockWhisperEngine, WhisperEngine};
use ju_core::features::audio::service::TARGET_SAMPLE_RATE_HZ;
use ju_core::features::config::model::{
    AppConfig, LanguageOutputMode, ModeBehavior, OutputDestination,
};
use ju_core::features::glossary::service::parse_glossary_yaml;
use ju_core::features::pipeline::model::SkipReason;
use ju_core::features::routing::model::TargetOs;
use ju_core::shared::clock::Clock;
use ju_core::shared::error::JuError;
use tempfile::TempDir;

struct StepClock(AtomicU64);

impl Clock for StepClock {
    fn now_iso(&self) -> String {
        format!("2026-12-08T00:00:00.{:03}Z", self.now_ms() % 1_000)
    }

    fn now_ms(&self) -> u64 {
        self.0.fetch_add(1, Ordering::SeqCst)
    }
}

fn voiced_pcm_500ms() -> Vec<f32> {
    (0..8_000)
        .map(|i| if (i / 4) % 2 == 0 { 0.25 } else { -0.25 })
        .collect()
}

struct Harness {
    _temp: TempDir,
    orchestrator: Orchestrator,
    whisper: Arc<Mutex<MockWhisperEngine>>,
    translation: Arc<Mutex<MockTranslationEngine>>,
    os: Arc<MockOsAdapter>,
    endpoint: Arc<MockEndpointClient>,
    model_dir: std::path::PathBuf,
}

const GLOSSARY: &str = r#"
app_modes:
  翻訳:
    - Code.exe
  日英:
    - Slack.exe
  韓国語:
    - Kakao.exe
terms:
  - term: Rust
    aliases: ["ラスト"]
    alias_modes:
      ラスト: global
"#;

fn build(
    transcribe_text: &str,
    translation_loaded: bool,
    active_app: &str,
    runtime_handle: Option<tokio::runtime::Handle>,
) -> Harness {
    let temp = TempDir::new().expect("tempdir");
    let whisper_model = temp.path().join("whisper.bin");
    std::fs::write(&whisper_model, b"lmgg-mock").expect("write whisper model");

    let mut whisper =
        MockWhisperEngine::new(transcribe_text, "WHISPER TRANSLATION MUST NOT BE USED");
    whisper
        .load_model(&whisper_model.to_string_lossy())
        .expect("load whisper");
    let whisper = Arc::new(Mutex::new(whisper));

    let mut translation = MockTranslationEngine::new("I will write it in Rust");
    if translation_loaded {
        translation.mark_loaded("plamo-mock.gguf");
    }
    let translation = Arc::new(Mutex::new(translation));

    let os = Arc::new(MockOsAdapter::new(TargetOs::Windows, active_app));
    os.set_initial_clipboard(Some("ORIGINAL".to_string()));
    let endpoint = Arc::new(MockEndpointClient::new());

    let config = AppConfig {
        default_endpoint_url: Some("http://127.0.0.1:8787/ingest".to_string()),
        mode_behaviors: vec![
            ModeBehavior {
                mode_name: "翻訳".to_string(),
                language_output: LanguageOutputMode::EnglishTranslationOnly,
                strip_trailing_period: true,
                output_destination: OutputDestination::Both,
                ..ModeBehavior::default()
            },
            ModeBehavior {
                mode_name: "日英".to_string(),
                language_output: LanguageOutputMode::BilingualJaEn,
                bilingual_template: "{ja} / {en}".to_string(),
                strip_trailing_period: true,
                output_destination: OutputDestination::Both,
                ..ModeBehavior::default()
            },
            ModeBehavior {
                mode_name: "韓国語".to_string(),
                language_output: LanguageOutputMode::EnglishTranslationOnly,
                translation_target_lang: Some("ko".to_string()),
                ..ModeBehavior::default()
            },
        ],
        ..AppConfig::default()
    };

    let storage = AppStorage::new(temp.path().join("appdata")).expect("storage");
    let orchestrator = Orchestrator::new(
        storage,
        config,
        parse_glossary_yaml(GLOSSARY).expect("glossary"),
        Arc::new(Mutex::new(MockAudioCapture::new(
            vec![],
            voiced_pcm_500ms(),
            TARGET_SAMPLE_RATE_HZ,
        ))),
        whisper.clone(),
        translation.clone(),
        os.clone(),
        endpoint.clone(),
        Arc::new(ManualDelayScheduler::new()),
        Arc::new(StepClock(AtomicU64::new(1_000))),
        runtime_handle,
    )
    .expect("orchestrator");

    let model_dir = temp.path().to_path_buf();
    Harness {
        _temp: temp,
        orchestrator,
        whisper,
        translation,
        os,
        endpoint,
        model_dir,
    }
}

fn run_once(h: &Harness) -> Result<PipelineRunOutcome, JuError> {
    h.orchestrator.start_recording().expect("start");
    h.orchestrator.stop_recording_and_process()
}

fn whisper_requests(h: &Harness) -> Vec<bool> {
    h.whisper
        .lock()
        .unwrap()
        .recorded_requests()
        .iter()
        .map(|r| r.translate)
        .collect()
}

#[tokio::test]
async fn english_mode_translates_prepared_japanese_and_sends_payload_fields() {
    let h = build(
        "えーと、ラストで書きます。",
        true,
        "Code.exe",
        Some(tokio::runtime::Handle::current()),
    );

    let outcome = run_once(&h).expect("run");
    h.orchestrator.flush_pending_http().await;

    let PipelineRunOutcome::Completed {
        record,
        output_plan,
    } = outcome
    else {
        panic!("expected Completed");
    };

    // Whisper only transcribes (no translate=true inference).
    assert_eq!(whisper_requests(&h), vec![false]);

    // PLaMo receives filler-removed, glossary-replaced, period-stripped Japanese.
    let requests = h.translation.lock().unwrap().recorded_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].source_text, "Rustで書きます");
    assert_eq!(requests[0].target_lang, "en");

    assert_eq!(record.raw_text, "えーと、ラストで書きます。");
    assert_eq!(record.final_text, "I will write it in Rust");
    assert_eq!(
        record.translated_text.as_deref(),
        Some("I will write it in Rust")
    );

    let payload = &output_plan.payload;
    assert_eq!(payload.source_text, "Rustで書きます");
    assert_eq!(payload.text, "I will write it in Rust");
    assert_eq!(
        payload.translated_text.as_deref(),
        Some("I will write it in Rust")
    );
    assert_eq!(payload.target_lang.as_deref(), Some("en"));
    assert_eq!(payload.audio.duration_ms, 500);

    assert_eq!(
        h.os.clipboard_text().as_deref(),
        Some("I will write it in Rust")
    );
    let calls = h.endpoint.recorded_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].payload.source_text, "Rustで書きます");
    assert_eq!(calls[0].payload.target_lang.as_deref(), Some("en"));
    assert_eq!(h.orchestrator.history().unwrap().len(), 1);
    assert_eq!(h.orchestrator.state(), AppState::Idle);
}

#[tokio::test]
async fn bilingual_mode_formats_template_with_translation() {
    let h = build(
        "ラストで書きます。",
        true,
        "Slack.exe",
        Some(tokio::runtime::Handle::current()),
    );
    let PipelineRunOutcome::Completed {
        record,
        output_plan,
    } = run_once(&h).expect("run")
    else {
        panic!("expected Completed");
    };
    h.orchestrator.flush_pending_http().await;

    assert_eq!(
        record.final_text,
        "Rustで書きます / I will write it in Rust"
    );
    assert_eq!(output_plan.payload.source_text, "Rustで書きます");
    assert_eq!(output_plan.payload.target_lang.as_deref(), Some("en"));
    assert_eq!(h.endpoint.recorded_calls().len(), 1);
}

#[test]
fn mode_target_lang_override_is_passed_to_engine() {
    let h = build("ありがとう", true, "Kakao.exe", None);
    run_once(&h).expect("run");
    let requests = h.translation.lock().unwrap().recorded_requests();
    assert_eq!(requests[0].target_lang, "ko");
}

#[test]
fn japanese_only_skips_translation_even_when_engine_unloaded() {
    let h = build("ラストで書きます。", false, "Notepad.exe", None);
    let PipelineRunOutcome::Completed {
        record,
        output_plan,
    } = run_once(&h).expect("run")
    else {
        panic!("expected Completed");
    };
    assert_eq!(record.final_text, "Rustで書きます。");
    assert_eq!(record.translated_text, None);
    assert_eq!(output_plan.payload.source_text, "Rustで書きます。");
    assert_eq!(output_plan.payload.target_lang, None);
    assert!(h.translation.lock().unwrap().recorded_requests().is_empty());
    assert_eq!(whisper_requests(&h), vec![false]);
}

#[test]
fn default_language_output_applies_when_no_mode_matches() {
    let h = build("ラスト", true, "Notepad.exe", None);
    let mut cfg = h.orchestrator.config();
    cfg.default_language_output = LanguageOutputMode::EnglishTranslationOnly;
    cfg.translation_target_lang = "zh-Hans".to_string();
    h.orchestrator.update_config(cfg).expect("update config");

    let PipelineRunOutcome::Completed { record, .. } = run_once(&h).expect("run") else {
        panic!("expected Completed");
    };
    assert_eq!(record.final_text, "I will write it in Rust");
    let requests = h.translation.lock().unwrap().recorded_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].source_text, "Rust");
    assert_eq!(requests[0].target_lang, "zh-Hans");
}

#[test]
fn empty_after_filler_removal_skips_translation() {
    let h = build("えーと、あのー。", true, "Code.exe", None);
    let outcome = run_once(&h).expect("run");
    assert_eq!(
        outcome,
        PipelineRunOutcome::Skipped(OrchestratorSkipReason::Pipeline(
            SkipReason::EmptyAfterProcessing
        ))
    );
    assert!(h.translation.lock().unwrap().recorded_requests().is_empty());
    assert!(h.os.sent_shortcuts().is_empty());
    assert!(h.orchestrator.history().unwrap().is_empty());
    assert_eq!(h.orchestrator.state(), AppState::Idle);
}

#[test]
fn punctuation_only_and_whisper_hallucination_skip_translation() {
    for raw_text in ["。。。", "ご視聴ありがとうございました。"] {
        let h = build(raw_text, true, "Code.exe", None);
        let outcome = run_once(&h).expect("run");
        assert_eq!(
            outcome,
            PipelineRunOutcome::Skipped(OrchestratorSkipReason::Pipeline(
                SkipReason::EmptyAfterProcessing
            )),
            "expected skip for {raw_text:?}"
        );
        assert!(h.translation.lock().unwrap().recorded_requests().is_empty());
        assert!(h.os.sent_shortcuts().is_empty());
        assert!(h.orchestrator.history().unwrap().is_empty());
        assert_eq!(h.orchestrator.state(), AppState::Idle);
    }
}

#[test]
fn empty_translation_result_is_skipped_without_output() {
    let h = build("ラスト", true, "Code.exe", None);
    h.translation.lock().unwrap().set_response("   ");
    let outcome = run_once(&h).expect("run");
    assert_eq!(
        outcome,
        PipelineRunOutcome::Skipped(OrchestratorSkipReason::Pipeline(
            SkipReason::EmptyAfterProcessing
        ))
    );
    assert!(h.os.sent_shortcuts().is_empty());
    assert!(h.orchestrator.history().unwrap().is_empty());
}

#[tokio::test]
async fn unloaded_translation_engine_errors_and_blocks_all_output() {
    let h = build(
        "ラストで書きます。",
        false,
        "Code.exe",
        Some(tokio::runtime::Handle::current()),
    );
    let err = run_once(&h).expect_err("translation must fail");
    h.orchestrator.flush_pending_http().await;

    assert!(matches!(err, JuError::InferenceError(_)));
    assert!(matches!(h.orchestrator.state(), AppState::Error { .. }));
    assert!(h.orchestrator.last_error().is_some());
    assert!(h.os.sent_shortcuts().is_empty());
    assert_eq!(h.os.clipboard_text().as_deref(), Some("ORIGINAL"));
    assert!(h.endpoint.recorded_calls().is_empty());
    assert!(h.orchestrator.history().unwrap().is_empty());
}

#[tokio::test]
async fn translation_failure_errors_and_blocks_all_output() {
    let h = build(
        "ラストで書きます。",
        true,
        "Slack.exe",
        Some(tokio::runtime::Handle::current()),
    );
    h.translation
        .lock()
        .unwrap()
        .set_fail_on_translate(Some("llama-server crashed".to_string()));

    let err = run_once(&h).expect_err("translation must fail");
    h.orchestrator.flush_pending_http().await;

    assert!(err.to_string().contains("llama-server crashed"));
    assert!(matches!(h.orchestrator.state(), AppState::Error { .. }));
    assert!(h.os.sent_shortcuts().is_empty());
    assert!(h.endpoint.recorded_calls().is_empty());
    assert!(h.orchestrator.history().unwrap().is_empty());
}

#[test]
fn translation_model_load_reload_and_unload_lifecycle() {
    let h = build("テスト", false, "Code.exe", None);
    assert!(!h.orchestrator.is_translation_model_loaded());
    assert!(h.orchestrator.loaded_translation_model_path().is_none());

    // reload without configured path -> Error state
    let err = h
        .orchestrator
        .reload_translation_model()
        .expect_err("no path configured");
    assert!(matches!(err, JuError::ValidationError(_)));
    assert!(matches!(h.orchestrator.state(), AppState::Error { .. }));

    // Non-GGUF model is rejected
    let bad = h.model_dir.join("whisper-like.bin");
    std::fs::write(&bad, b"lmgg").expect("write bad");
    assert!(h
        .orchestrator
        .load_translation_model(&bad.to_string_lossy(), None)
        .is_err());
    assert!(!h.orchestrator.is_translation_model_loaded());

    // Valid GGUF via config -> loaded and error cleared
    let gguf = h.model_dir.join("plamo.gguf");
    std::fs::write(&gguf, b"GGUF\x03\x00\x00\x00").expect("write gguf");
    let mut cfg = h.orchestrator.config();
    cfg.translation_model_path = gguf.to_string_lossy().into_owned();
    h.orchestrator.update_config(cfg).expect("update config");
    h.orchestrator
        .reload_translation_model()
        .expect("reload translation model");
    assert!(h.orchestrator.is_translation_model_loaded());
    assert!(h.orchestrator.loaded_translation_model_path().is_some());
    assert_eq!(h.orchestrator.state(), AppState::Idle);

    h.orchestrator.unload_translation_model();
    assert!(!h.orchestrator.is_translation_model_loaded());
    assert!(h.orchestrator.loaded_translation_model_path().is_none());
    assert_eq!(h.translation.lock().unwrap().unload_count(), 1);
}
