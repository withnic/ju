use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ju::infra::audio_capture::{AudioDeviceInfo, MockAudioCapture};
use ju::infra::http_client::MockEndpointClient;
use ju::infra::orchestrator::{AppState, Orchestrator, OrchestratorSkipReason, PipelineRunOutcome};
use ju::infra::os_adapter::{HotkeyKeyEvent, ManualDelayScheduler, MockOsAdapter};
use ju::infra::storage::AppStorage;
use ju::infra::translation_engine::MockTranslationEngine;
use ju::infra::whisper_engine::{ComputeBackend, MockWhisperEngine};
use ju::presentation::badge::badge_view_model_from_state;
use ju::presentation::commands::{AppController, GlossaryReloader, HotkeyReloader};
use ju_core::features::audio::model::AudioSkipReason;
use ju_core::features::audio::service::TARGET_SAMPLE_RATE_HZ;
use ju_core::features::config::model::{
    LanguageOutputMode, ModeBehavior, OutputDestination, PasteShortcut, RecordingTriggerMode,
};
use ju_core::features::glossary::model::VoiceGlossary;
use ju_core::features::glossary::service::parse_glossary_yaml;
use ju_core::features::routing::model::TargetOs;
use ju_core::shared::clock::Clock;
use ju_core::shared::error::{JuError, JuResult};
use tempfile::TempDir;

struct SteppingClock {
    ms: AtomicU64,
}

impl SteppingClock {
    fn new(start_ms: u64) -> Self {
        Self {
            ms: AtomicU64::new(start_ms),
        }
    }

    fn advance_ms(&self, delta: u64) {
        self.ms.fetch_add(delta, Ordering::SeqCst);
    }
}

impl Clock for SteppingClock {
    fn now_iso(&self) -> String {
        let ms = self.now_ms();
        format!(
            "2026-12-07T12:00:{:02}.{:03}Z",
            (ms / 1_000) % 60,
            ms % 1_000
        )
    }

    fn now_ms(&self) -> u64 {
        self.ms.load(Ordering::SeqCst)
    }
}

#[derive(Default)]
struct MockHotkeyReloader {
    registered: Mutex<Vec<String>>,
}

impl MockHotkeyReloader {
    fn registered_specs(&self) -> Vec<String> {
        match self.registered.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }
}

impl HotkeyReloader for MockHotkeyReloader {
    fn register_hotkey(&self, spec: &str) -> JuResult<()> {
        match self.registered.lock() {
            Ok(mut guard) => guard.push(spec.to_string()),
            Err(poisoned) => poisoned.into_inner().push(spec.to_string()),
        }
        Ok(())
    }
}

struct MockGlossaryReloader {
    yaml: String,
    stop_calls: AtomicUsize,
}

impl MockGlossaryReloader {
    fn new(yaml: String) -> Self {
        Self {
            yaml,
            stop_calls: AtomicUsize::new(0),
        }
    }

    fn stop_count(&self) -> usize {
        self.stop_calls.load(Ordering::SeqCst)
    }
}

impl GlossaryReloader for MockGlossaryReloader {
    fn reload_glossary_path(&self, path: &str) -> JuResult<VoiceGlossary> {
        if path == "broken.yaml" {
            return Err(JuError::GlossaryParseError(
                "simulated glossary parse error".to_string(),
            ));
        }
        parse_glossary_yaml(&self.yaml)
    }

    fn stop_watching(&self) -> JuResult<()> {
        self.stop_calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

fn voiced_pcm_500ms() -> Vec<f32> {
    (0..8_000)
        .map(|i| if (i / 4) % 2 == 0 { 0.25 } else { -0.25 })
        .collect()
}

fn create_dummy_model_file(dir: &TempDir) -> String {
    let model_path = dir.path().join("custom.gguf");
    std::fs::write(&model_path, b"GGUF-MOCK").expect("write mock gguf");
    model_path.to_string_lossy().into_owned()
}

struct TestHarness {
    storage: AppStorage,
    orchestrator: Arc<Orchestrator>,
    controller: AppController,
    os_adapter: Arc<MockOsAdapter>,
    endpoint_client: Arc<MockEndpointClient>,
    delay_scheduler: Arc<ManualDelayScheduler>,
    clock: Arc<SteppingClock>,
    hotkey_reloader: Arc<MockHotkeyReloader>,
    glossary_reloader: Arc<MockGlossaryReloader>,
    whisper_engine: Arc<Mutex<MockWhisperEngine>>,
    translation_engine: Arc<Mutex<MockTranslationEngine>>,
}

struct HarnessOptions<'a> {
    target_os: TargetOs,
    active_app: &'a str,
    samples: Vec<f32>,
    transcribe_text: &'a str,
    translate_text: &'a str,
    runtime_handle: Option<tokio::runtime::Handle>,
    home_dirs: Vec<String>,
}

impl Default for HarnessOptions<'_> {
    fn default() -> Self {
        Self {
            target_os: TargetOs::Windows,
            active_app: "Code.exe",
            samples: voiced_pcm_500ms(),
            transcribe_text: "テスト",
            translate_text: "test",
            runtime_handle: None,
            home_dirs: Vec::new(),
        }
    }
}

fn build_harness(temp_dir: &TempDir, options: HarnessOptions<'_>) -> TestHarness {
    let storage = AppStorage::new(temp_dir.path().join("appdata")).expect("init storage");
    let config = storage.load_or_init_config().expect("init config");
    let devices = vec![
        AudioDeviceInfo {
            name: "Built-in Mic".to_string(),
            is_default: true,
        },
        AudioDeviceInfo {
            name: "USB Mic".to_string(),
            is_default: false,
        },
    ];
    let audio_capture = Arc::new(Mutex::new(MockAudioCapture::new(
        devices,
        options.samples,
        TARGET_SAMPLE_RATE_HZ,
    )));
    let whisper_engine = Arc::new(Mutex::new(MockWhisperEngine::new(
        options.transcribe_text,
        options.translate_text,
    )));
    let mut mock_translation = MockTranslationEngine::new(options.translate_text);
    mock_translation.mark_loaded("plamo-mock.gguf");
    let translation_engine = Arc::new(Mutex::new(mock_translation));
    let os_adapter = Arc::new(MockOsAdapter::new(options.target_os, options.active_app));
    let endpoint_client = Arc::new(MockEndpointClient::new());
    let delay_scheduler = Arc::new(ManualDelayScheduler::new());
    let clock = Arc::new(SteppingClock::new(1_000));

    let orchestrator = Arc::new(
        Orchestrator::new(
            storage.clone(),
            config,
            VoiceGlossary::default(),
            audio_capture,
            whisper_engine.clone(),
            translation_engine.clone(),
            os_adapter.clone(),
            endpoint_client.clone(),
            delay_scheduler.clone(),
            clock.clone(),
            options.runtime_handle,
        )
        .expect("orchestrator init"),
    );

    let hotkey_reloader = Arc::new(MockHotkeyReloader::default());
    let glossary_yaml = r#"
terms:
  - term: Rust
    aliases: ["ラスト", "らすと"]
    alias_modes:
      "ラスト": ["プログラミング"]
      "らすと": "global"
app_modes:
  "プログラミング": ["Code.exe", "WindowsTerminal.exe"]
"#
    .to_string();
    let glossary_reloader = Arc::new(MockGlossaryReloader::new(glossary_yaml));

    let controller = AppController::new(
        Arc::clone(&orchestrator),
        PathBuf::from(r"C:\Program Files\ju\ju.exe"),
        options.home_dirs,
    )
    .with_reloaders(
        Some(hotkey_reloader.clone()),
        Some(glossary_reloader.clone()),
    );

    TestHarness {
        storage,
        orchestrator,
        controller,
        os_adapter,
        endpoint_client,
        delay_scheduler,
        clock,
        hotkey_reloader,
        glossary_reloader,
        whisper_engine,
        translation_engine,
    }
}

#[test]
fn scenario1_japanese_only_filler_removal_glossary_and_standard_paste() {
    let temp = TempDir::new().expect("tempdir");
    let model_path = create_dummy_model_file(&temp);
    let harness = build_harness(
        &temp,
        HarnessOptions {
            transcribe_text: "えーと ラスト で開発します。",
            translate_text: "Developing in Rust.",
            ..HarnessOptions::default()
        },
    );

    // Update configuration via Presentation AppController and reload model.
    let mut cfg = harness.controller.get_config();
    cfg.model_path = model_path;
    cfg.glossary_path = "voice-glossary.yaml".to_string();
    cfg.hotkey = "Ctrl+Alt+J".to_string();
    cfg.trigger_mode = RecordingTriggerMode::Hold;
    cfg.mode_behaviors.push(ModeBehavior {
        mode_name: "プログラミング".to_string(),
        initial_prompt: Some("Rust プログラミング".to_string()),
        language_output: LanguageOutputMode::JapaneseOnly,
        remove_fillers: true,
        strip_trailing_period: true,
        ..ModeBehavior::default()
    });
    harness
        .controller
        .save_config(cfg)
        .expect("save valid config");
    assert_eq!(
        harness.hotkey_reloader.registered_specs(),
        vec!["Ctrl+Alt+J".to_string()]
    );

    let reload_res = harness.controller.reload_model().expect("reload model");
    assert_eq!(reload_res.backend, ComputeBackend::Mock);

    let summary = harness.controller.get_glossary_summary();
    assert_eq!(summary.term_count, 1);
    assert_eq!(summary.modes.len(), 1);
    assert_eq!(summary.modes[0].mode_name, "プログラミング");

    let devices = harness
        .controller
        .list_input_devices()
        .expect("list devices");
    assert_eq!(devices.len(), 2);

    // Hold press -> recording -> Hold release -> transcribing/outputting -> Idle.
    assert!(harness
        .orchestrator
        .handle_hotkey_event(HotkeyKeyEvent::Pressed)
        .expect("press")
        .is_none());
    let outcome = harness
        .orchestrator
        .handle_hotkey_event(HotkeyKeyEvent::Released)
        .expect("release")
        .expect("pipeline outcome");

    match outcome {
        PipelineRunOutcome::Completed {
            record,
            output_plan,
        } => {
            assert_eq!(record.matched_mode.as_deref(), Some("プログラミング"));
            assert_eq!(record.final_text, "Rust で開発します");
            assert_eq!(output_plan.paste_shortcut, PasteShortcut::CtrlV);
        }
        other => panic!("expected Completed, got {other:?}"),
    }

    assert_eq!(
        harness.os_adapter.sent_shortcuts(),
        vec![PasteShortcut::CtrlV]
    );
    assert_eq!(
        harness.os_adapter.clipboard_text().as_deref(),
        Some("Rust で開発します")
    );

    let history = harness.controller.get_history().expect("history");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].final_text, "Rust で開発します");
}

#[test]
fn scenario2_english_translation_wsl_terminal_ctrl_shift_v_and_clipboard_restore() {
    let temp = TempDir::new().expect("tempdir");
    let model_path = create_dummy_model_file(&temp);
    let harness = build_harness(
        &temp,
        HarnessOptions {
            active_app: "WindowsTerminal.exe",
            transcribe_text: "カーゴ テストを実行してください",
            translate_text: "Please run cargo test",
            ..HarnessOptions::default()
        },
    );
    harness
        .os_adapter
        .set_initial_clipboard(Some("ORIGINAL_CLIPBOARD".to_string()));

    let mut cfg = harness.controller.get_config();
    cfg.model_path = model_path;
    cfg.glossary_path = "voice-glossary.yaml".to_string();
    cfg.trigger_mode = RecordingTriggerMode::Toggle;
    cfg.restore_clipboard = true;
    cfg.clipboard_restore_delay_ms = 150;
    cfg.mode_behaviors.push(ModeBehavior {
        mode_name: "プログラミング".to_string(),
        language_output: LanguageOutputMode::EnglishTranslationOnly,
        ..ModeBehavior::default()
    });
    harness.controller.save_config(cfg).expect("save config");
    harness.controller.reload_model().expect("reload model");

    // Toggle press 1 (start) -> release (ignored) -> press 2 (stop).
    harness
        .orchestrator
        .handle_hotkey_event(HotkeyKeyEvent::Pressed)
        .expect("start");
    harness
        .orchestrator
        .handle_hotkey_event(HotkeyKeyEvent::Released)
        .expect("release ignored");
    let outcome = harness
        .orchestrator
        .handle_hotkey_event(HotkeyKeyEvent::Pressed)
        .expect("stop")
        .expect("outcome");

    match outcome {
        PipelineRunOutcome::Completed {
            record,
            output_plan,
        } => {
            assert_eq!(record.final_text, "Please run cargo test");
            assert_eq!(output_plan.paste_shortcut, PasteShortcut::CtrlShiftV);
        }
        other => panic!("expected Completed, got {other:?}"),
    }

    // Before delay flush, clipboard holds pasted text and scheduler holds 150ms task.
    assert_eq!(
        harness.os_adapter.sent_shortcuts(),
        vec![PasteShortcut::CtrlShiftV]
    );
    assert_eq!(
        harness.os_adapter.clipboard_text().as_deref(),
        Some("Please run cargo test")
    );
    assert_eq!(
        harness.delay_scheduler.pending_delays(),
        vec![Duration::from_millis(150)]
    );

    // Flush delayed restore without real-time sleep.
    harness.delay_scheduler.flush();
    assert_eq!(
        harness.os_adapter.clipboard_text().as_deref(),
        Some("ORIGINAL_CLIPBOARD")
    );
}

#[tokio::test]
async fn scenario3_bilingual_template_and_async_http_post_with_audio_metadata() {
    let temp = TempDir::new().expect("tempdir");
    let model_path = create_dummy_model_file(&temp);
    let harness = build_harness(
        &temp,
        HarnessOptions {
            transcribe_text: "ラスト ビルド成功",
            translate_text: "Rust build succeeded",
            runtime_handle: Some(tokio::runtime::Handle::current()),
            ..HarnessOptions::default()
        },
    );

    let mut cfg = harness.controller.get_config();
    cfg.model_path = model_path;
    cfg.glossary_path = "voice-glossary.yaml".to_string();
    cfg.mode_behaviors.push(ModeBehavior {
        mode_name: "プログラミング".to_string(),
        language_output: LanguageOutputMode::BilingualJaEn,
        bilingual_template: "[JA] {ja} / [EN] {en}".to_string(),
        output_destination: OutputDestination::HttpEndpoint,
        endpoint_url: Some("http://127.0.0.1:8787/ingest".to_string()),
        ..ModeBehavior::default()
    });
    harness.controller.save_config(cfg).expect("save config");
    harness.controller.reload_model().expect("reload model");

    harness.orchestrator.start_recording().expect("start");
    let outcome = harness
        .orchestrator
        .stop_recording_and_process()
        .expect("stop");

    match outcome {
        PipelineRunOutcome::Completed { record, .. } => {
            assert_eq!(
                record.final_text,
                "[JA] Rust ビルド成功 / [EN] Rust build succeeded"
            );
            assert_eq!(record.audio.duration_ms, 500);
        }
        other => panic!("expected Completed, got {other:?}"),
    }

    // HttpEndpoint only: no paste shortcut emitted.
    assert!(harness.os_adapter.sent_shortcuts().is_empty());

    harness.orchestrator.flush_pending_http().await;
    let calls = harness.endpoint_client.recorded_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].url, "http://127.0.0.1:8787/ingest");
    assert_eq!(
        calls[0].payload.text,
        "[JA] Rust ビルド成功 / [EN] Rust build succeeded"
    );
    assert_eq!(
        calls[0].payload.translated_text.as_deref(),
        Some("Rust build succeeded")
    );
    assert_eq!(calls[0].payload.source_text, "Rust ビルド成功");
    assert_eq!(calls[0].payload.target_lang.as_deref(), Some("en"));
    let translation_requests = harness
        .translation_engine
        .lock()
        .expect("lock translation")
        .recorded_requests();
    assert_eq!(translation_requests.len(), 1);
    assert_eq!(translation_requests[0].source_text, "Rust ビルド成功");
    assert_eq!(calls[0].payload.audio.duration_ms, 500);
    assert!(calls[0].payload.audio.normalized_volume > 0.0);
    assert!(!calls[0].payload.audio.estimated_emotion.is_empty());
}

#[test]
fn scenario4_silence_short_duration_and_disabled_mode_skip() {
    let temp = TempDir::new().expect("tempdir");
    let model_path = create_dummy_model_file(&temp);

    // Part A: Silent 500ms audio -> AudioSkipReason::Silence -> no inference, paste, or history.
    let silent_pcm = vec![0.0_f32; 8_000];
    let harness_silent = build_harness(
        &temp,
        HarnessOptions {
            samples: silent_pcm,
            transcribe_text: "無音幻覚",
            translate_text: "hallucination",
            ..HarnessOptions::default()
        },
    );
    let mut cfg = harness_silent.controller.get_config();
    cfg.model_path = model_path.clone();
    harness_silent.controller.save_config(cfg).expect("save");
    harness_silent.controller.reload_model().expect("reload");

    harness_silent
        .orchestrator
        .start_recording()
        .expect("start");
    let outcome = harness_silent
        .orchestrator
        .stop_recording_and_process()
        .expect("stop");
    assert_eq!(
        outcome,
        PipelineRunOutcome::Skipped(OrchestratorSkipReason::Audio(AudioSkipReason::Silence))
    );
    assert!(harness_silent
        .whisper_engine
        .lock()
        .unwrap()
        .recorded_requests()
        .is_empty());
    assert!(harness_silent.os_adapter.sent_shortcuts().is_empty());
    assert!(harness_silent.controller.get_history().unwrap().is_empty());

    // Part B: Too-short voiced audio (100ms < 250ms) -> AudioSkipReason::TooShort.
    let temp_short = TempDir::new().expect("tempdir short");
    let model_short = create_dummy_model_file(&temp_short);
    let short_pcm = vec![0.3_f32; 1_600];
    let harness_short = build_harness(
        &temp_short,
        HarnessOptions {
            samples: short_pcm,
            transcribe_text: "あ",
            translate_text: "a",
            ..HarnessOptions::default()
        },
    );
    let mut cfg_short = harness_short.controller.get_config();
    cfg_short.model_path = model_short;
    harness_short
        .controller
        .save_config(cfg_short)
        .expect("save");
    harness_short.controller.reload_model().expect("reload");

    harness_short.orchestrator.start_recording().expect("start");
    let outcome_short = harness_short
        .orchestrator
        .stop_recording_and_process()
        .expect("stop");
    assert_eq!(
        outcome_short,
        PipelineRunOutcome::Skipped(OrchestratorSkipReason::Audio(AudioSkipReason::TooShort))
    );
    assert!(harness_short.controller.get_history().unwrap().is_empty());

    // Part C: Disabled mode skips inference, paste, and history even for loud 500ms audio.
    let temp_disabled = TempDir::new().expect("tempdir disabled");
    let model_disabled = create_dummy_model_file(&temp_disabled);
    let harness_disabled = build_harness(
        &temp_disabled,
        HarnessOptions {
            transcribe_text: "出力されない",
            translate_text: "skipped",
            ..HarnessOptions::default()
        },
    );
    let mut cfg_disabled = harness_disabled.controller.get_config();
    cfg_disabled.model_path = model_disabled;
    cfg_disabled.glossary_path = "voice-glossary.yaml".to_string();
    cfg_disabled.mode_behaviors.push(ModeBehavior {
        mode_name: "プログラミング".to_string(),
        disabled: true,
        ..ModeBehavior::default()
    });
    harness_disabled
        .controller
        .save_config(cfg_disabled)
        .expect("save");
    harness_disabled.controller.reload_model().expect("reload");

    harness_disabled
        .orchestrator
        .start_recording()
        .expect("start");
    let outcome_disabled = harness_disabled
        .orchestrator
        .stop_recording_and_process()
        .expect("stop");
    assert_eq!(
        outcome_disabled,
        PipelineRunOutcome::Skipped(OrchestratorSkipReason::ModeDisabled)
    );
    assert!(harness_disabled
        .whisper_engine
        .lock()
        .unwrap()
        .recorded_requests()
        .is_empty());
    assert!(harness_disabled
        .controller
        .get_history()
        .unwrap()
        .is_empty());
}

#[test]
fn reconcile_startup_registration_reapplies_saved_flag_with_running_exe() {
    let temp = TempDir::new().expect("tempdir");
    let harness = build_harness(&temp, HarnessOptions::default());

    harness
        .controller
        .reconcile_startup_registration()
        .expect("reconcile disabled");
    assert_eq!(
        harness.os_adapter.startup_calls(),
        vec![(false, r"C:\Program Files\ju\ju.exe".to_string())]
    );

    let mut enabled = harness.controller.get_config();
    enabled.startup_enabled = true;
    harness
        .controller
        .save_config(enabled)
        .expect("enable startup");
    harness
        .controller
        .reconcile_startup_registration()
        .expect("reconcile enabled");
    let registered = (
        true,
        r#""C:\Program Files\ju\ju.exe" --autostart"#.to_string(),
    );
    assert_eq!(
        harness.os_adapter.startup_calls(),
        vec![
            (false, r"C:\Program Files\ju\ju.exe".to_string()),
            registered.clone(),
            registered,
        ]
    );
}

#[test]
fn login_launch_keeps_settings_window_hidden() {
    let temp = TempDir::new().expect("tempdir");
    let harness = build_harness(&temp, HarnessOptions::default());
    assert!(harness.controller.show_window_on_launch());

    let at_login = AppController::new(
        Arc::clone(harness.controller.orchestrator()),
        PathBuf::from(r"C:\Program Files\ju\ju.exe"),
        Vec::new(),
    )
    .with_launched_at_login(true);
    assert!(!at_login.show_window_on_launch());
}

#[test]
fn scenario5_invalid_config_save_rejected_preserves_existing_and_startup_sync_works() {
    let temp = TempDir::new().expect("tempdir");
    let harness = build_harness(
        &temp,
        HarnessOptions {
            transcribe_text: "ok",
            translate_text: "ok",
            ..HarnessOptions::default()
        },
    );

    // Save a valid baseline config with startup_enabled = true.
    let mut valid = harness.controller.get_config();
    valid.hotkey = "Ctrl+Alt+K".to_string();
    valid.startup_enabled = true;
    harness
        .controller
        .save_config(valid.clone())
        .expect("baseline valid save");
    assert_eq!(
        harness.os_adapter.startup_calls(),
        vec![(
            true,
            r#""C:\Program Files\ju\ju.exe" --autostart"#.to_string()
        )]
    );

    // Attempt 1: Path traversal in model_path.
    let mut bad_path = valid.clone();
    bad_path.model_path = "../secret/model.gguf".to_string();
    let err_path = harness
        .controller
        .save_config(bad_path)
        .expect_err("path traversal must fail");
    assert!(matches!(err_path, JuError::ValidationError(_)));

    // Attempt 2: External URL when allow_external_endpoints is false.
    let mut bad_url = valid.clone();
    bad_url.default_endpoint_url = Some("https://example.com/webhook".to_string());
    bad_url.allow_external_endpoints = false;
    let err_url = harness
        .controller
        .save_config(bad_url)
        .expect_err("external endpoint without opt-in must fail");
    assert!(matches!(err_url, JuError::ValidationError(_)));

    // Existing in-memory and persisted config.json remain untouched.
    assert_eq!(harness.controller.get_config(), valid);
    let persisted = harness
        .storage
        .load_or_init_config()
        .expect("reload persisted config");
    assert_eq!(persisted, valid);
}

#[test]
fn scenario6_history_20_entry_cap_and_diagnostics_masks_secrets_and_omits_transcripts() {
    let temp = TempDir::new().expect("tempdir");
    let model_path = create_dummy_model_file(&temp);
    let harness = build_harness(
        &temp,
        HarnessOptions {
            transcribe_text: "機密の文字起こし本文",
            translate_text: "confidential translation",
            home_dirs: vec![r"C:\Users\me".to_string(), "/home/alice".to_string()],
            ..HarnessOptions::default()
        },
    );

    let mut cfg = harness.controller.get_config();
    cfg.model_path = r"C:\Users\me\models\private.gguf".to_string();
    cfg.glossary_path = "/home/alice/docs/voice-glossary.yaml".to_string();
    // Simulate recording an error containing URL credentials & home path.
    harness.orchestrator.record_error(
        r"failed POST to https://alice:s3cr3t@127.0.0.1:9000/hook reading C:\Users\me\secret.key",
    );
    // Save valid config without touching filesystem validation of model_path yet (validate_config is lexical).
    harness.controller.save_config(cfg).expect("save config");

    // Load actual temp model directly so 22 pipeline runs succeed.
    harness
        .orchestrator
        .load_model(&model_path)
        .expect("load dummy model");

    for i in 1..=22 {
        harness.clock.advance_ms(1_000);
        harness.orchestrator.start_recording().expect("start");
        let outcome = harness
            .orchestrator
            .stop_recording_and_process()
            .expect("stop");
        assert!(matches!(outcome, PipelineRunOutcome::Completed { .. }));
        let hist = harness.controller.get_history().expect("history");
        assert_eq!(hist.len(), i.min(20));
    }

    let final_history = harness.controller.get_history().expect("final history");
    assert_eq!(final_history.len(), 20);
    // Newest first (highest timestamp/sequence is first).
    assert!(final_history[0].id.ends_with("-22"));
    assert!(final_history[19].id.ends_with("-3"));

    // Restore a masked error right before checking diagnostics.
    harness.orchestrator.record_error(
        r"failed POST to https://alice:s3cr3t@127.0.0.1:9000/hook reading C:\Users\me\secret.key",
    );

    // Re-save config with home path values to confirm diagnostics masks configured paths too.
    let mut diag_cfg = harness.controller.get_config();
    diag_cfg.model_path = r"C:\Users\me\models\private.gguf".to_string();
    diag_cfg.glossary_path = "/home/alice/docs/voice-glossary.yaml".to_string();
    harness
        .orchestrator
        .update_config(diag_cfg)
        .expect("update");

    let diagnostics = harness.controller.get_diagnostics();
    assert!(!diagnostics.contains(r"C:\Users\me"));
    assert!(!diagnostics.contains("/home/alice"));
    assert!(!diagnostics.contains("s3cr3t"));
    assert!(!diagnostics.contains("機密の文字起こし本文"));
    assert!(!diagnostics.contains("confidential translation"));
    assert!(diagnostics.contains(r"~\models\private.gguf"));
    assert!(diagnostics.contains("~/docs/voice-glossary.yaml"));
    assert!(diagnostics.contains("https://***@127.0.0.1:9000/hook"));
}

#[test]
fn badge_elapsed_seconds_and_macos_accessibility_guidance_without_real_time_wait() {
    let temp = TempDir::new().expect("tempdir");
    let harness = build_harness(
        &temp,
        HarnessOptions {
            target_os: TargetOs::MacOs,
            active_app: "Terminal",
            ..HarnessOptions::default()
        },
    );

    // Idle state badge.
    let idle_vm = badge_view_model_from_state(&harness.orchestrator.state(), &[]);
    assert_eq!(idle_vm.kind, "idle");
    assert_eq!(idle_vm.label, "待機");

    // Start recording and advance SteppingClock by 2.4s then 5.1s (no sleep!).
    harness.orchestrator.start_recording().expect("start");
    assert_eq!(
        badge_view_model_from_state(&harness.orchestrator.state(), &[]).elapsed_secs,
        Some(0)
    );

    harness.clock.advance_ms(2_400);
    assert_eq!(harness.orchestrator.poll_recording_elapsed(), Some(2_400));
    let rec_2s = badge_view_model_from_state(&harness.orchestrator.state(), &[]);
    assert_eq!(rec_2s.kind, "recording");
    assert_eq!(rec_2s.label, "録音中");
    assert_eq!(rec_2s.elapsed_secs, Some(2));

    harness.clock.advance_ms(2_700);
    assert_eq!(harness.orchestrator.poll_recording_elapsed(), Some(5_100));
    assert_eq!(
        badge_view_model_from_state(&harness.orchestrator.state(), &[]).elapsed_secs,
        Some(5)
    );

    // Verify macOS accessibility denied guidance in get_status().
    harness.os_adapter.set_accessibility_granted(false);
    let status = harness.controller.get_status();
    assert_eq!(status.target_os, "macos");
    assert!(!status.accessibility_ok);
    let guidance = status
        .accessibility_guidance
        .expect("macOS guidance should be present");
    assert!(guidance.contains("アクセシビリティ"));

    // Also verify Transcribing state badge mapping explicitly.
    let transcribing_vm = badge_view_model_from_state(
        &AppState::Transcribing {
            active_app: "Terminal".to_string(),
        },
        &[],
    );
    assert_eq!(transcribing_vm.kind, "transcribing");
    assert_eq!(transcribing_vm.label, "認識中");
}

#[test]
fn glossary_clear_stops_watcher_broken_glossary_preserves_config_and_empty_model_records_error() {
    let temp = TempDir::new().expect("tempdir");
    let harness = build_harness(&temp, HarnessOptions::default());

    // 1. Save valid glossary path and verify summary is populated.
    let mut active_cfg = harness.controller.get_config();
    active_cfg.glossary_path = "voice-glossary.yaml".to_string();
    harness
        .controller
        .save_config(active_cfg.clone())
        .expect("save valid glossary");
    let summary = harness.controller.get_glossary_summary();
    assert_eq!(summary.term_count, 1);
    assert_eq!(summary.modes.len(), 1);
    assert_eq!(harness.glossary_reloader.stop_count(), 0);

    // 2. Saving a broken glossary path must fail before persisting config.json.
    let mut broken_cfg = active_cfg.clone();
    broken_cfg.glossary_path = "broken.yaml".to_string();
    broken_cfg.hotkey = "Ctrl+Alt+Z".to_string();
    let broken_err = harness
        .controller
        .save_config(broken_cfg)
        .expect_err("broken glossary must fail");
    assert!(matches!(broken_err, JuError::GlossaryParseError(_)));
    assert_eq!(harness.controller.get_config(), active_cfg);
    assert_eq!(
        harness.storage.load_or_init_config().expect("persisted"),
        active_cfg
    );
    assert!(harness
        .controller
        .get_status()
        .last_error
        .as_deref()
        .is_some_and(|e| e.contains("simulated glossary parse error")));

    // 3. Clearing glossary_path to empty stops the previous watcher and resets glossary.
    let mut cleared_cfg = active_cfg;
    cleared_cfg.glossary_path = String::new();
    harness
        .controller
        .save_config(cleared_cfg)
        .expect("clear glossary path");
    assert_eq!(harness.glossary_reloader.stop_count(), 1);
    let cleared_summary = harness.controller.get_glossary_summary();
    assert_eq!(cleared_summary.term_count, 0);
    assert!(cleared_summary.modes.is_empty());

    // 4. Reloading model with empty model_path records an error in status.
    let model_err = harness
        .controller
        .reload_model()
        .expect_err("empty model_path must fail");
    assert!(matches!(model_err, JuError::ValidationError(_)));
    assert!(harness
        .controller
        .get_status()
        .last_error
        .as_deref()
        .is_some_and(|e| e.contains("model_path is empty")));

    // 5. Saving a valid configuration clears the stale error and recovers to Idle.
    let mut recovered_cfg = harness.controller.get_config();
    recovered_cfg.hotkey = "Ctrl".to_string();
    harness
        .controller
        .save_config(recovered_cfg)
        .expect("saving valid hotkey config recovers from error");
    let recovered_status = harness.controller.get_status();
    assert_eq!(recovered_status.state, AppState::Idle);
    assert_eq!(recovered_status.last_error, None);
}
