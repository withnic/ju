use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ju::infra::audio_capture::{AudioCapture, AudioDeviceInfo, MockAudioCapture};
use ju::infra::http_client::{EndpointClient, MockEndpointClient, ReqwestEndpointClient};
use ju::infra::orchestrator::{AppState, Orchestrator, OrchestratorSkipReason, PipelineRunOutcome};
use ju::infra::os_adapter::{
    format_windows_startup_command, parse_hotkey_spec, paste_with_optional_restore, DelayScheduler,
    HotkeyKeyEvent, ManualDelayScheduler, MockOsAdapter, OsAdapter,
};
use ju::infra::storage::AppStorage;
use ju::infra::translation_engine::{MockTranslationEngine, TranslationEngine};
use ju::infra::whisper_engine::{MockWhisperEngine, WhisperEngine};
use ju_core::features::audio::model::{AudioMetadata, AudioSkipReason};
use ju_core::features::audio::service::TARGET_SAMPLE_RATE_HZ;
use ju_core::features::config::model::{
    AppConfig, LanguageOutputMode, ModeBehavior, OutputDestination, PasteShortcut,
    RecordingTriggerMode,
};
use ju_core::features::glossary::model::VoiceGlossary;
use ju_core::features::glossary::service::parse_glossary_yaml;
use ju_core::features::routing::model::{EndpointPayload, TargetOs};
use ju_core::shared::clock::Clock;
use ju_core::shared::error::JuError;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

struct AdvancingClock {
    ms: AtomicU64,
}

impl AdvancingClock {
    fn new(start_ms: u64) -> Self {
        Self {
            ms: AtomicU64::new(start_ms),
        }
    }

    fn advance_ms(&self, delta: u64) {
        self.ms.fetch_add(delta, Ordering::SeqCst);
    }
}

impl Clock for AdvancingClock {
    fn now_iso(&self) -> String {
        let ms = self.now_ms();
        format!(
            "2026-12-07T00:00:{:02}.{:03}Z",
            (ms / 1_000) % 60,
            ms % 1_000
        )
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

fn create_dummy_model_file(dir: &TempDir) -> String {
    let model_path = dir.path().join("test-model.gguf");
    std::fs::write(&model_path, b"GGUF-MOCK").expect("write mock gguf");
    model_path.to_string_lossy().into_owned()
}

struct TestInfraDeps {
    audio: Arc<Mutex<dyn AudioCapture>>,
    whisper: Arc<Mutex<dyn WhisperEngine>>,
    translation: Arc<Mutex<dyn TranslationEngine>>,
    os_adapter: Arc<dyn OsAdapter>,
    endpoint_client: Arc<dyn EndpointClient>,
    delay_scheduler: Arc<dyn DelayScheduler>,
    clock: Arc<dyn Clock>,
    runtime_handle: Option<tokio::runtime::Handle>,
}

fn build_orchestrator(
    temp_dir: &TempDir,
    config: AppConfig,
    glossary: VoiceGlossary,
    deps: TestInfraDeps,
) -> Orchestrator {
    let storage = AppStorage::new(temp_dir.path().join("appdata")).expect("init storage");
    Orchestrator::new(
        storage,
        config,
        glossary,
        deps.audio,
        deps.whisper,
        deps.translation,
        deps.os_adapter,
        deps.endpoint_client,
        deps.delay_scheduler,
        deps.clock,
        deps.runtime_handle,
    )
    .expect("create orchestrator")
}

#[test]
fn wsl_terminal_and_msrdc_paste_switching_with_delayed_clipboard_restore() {
    let temp = TempDir::new().expect("tempdir");
    let model_path = create_dummy_model_file(&temp);

    let os = Arc::new(MockOsAdapter::new(TargetOs::Windows, "WindowsTerminal.exe"));
    os.set_initial_clipboard(Some("ORIGINAL_CLIPBOARD".to_string()));

    let scheduler = Arc::new(ManualDelayScheduler::new());
    let audio = Arc::new(Mutex::new(MockAudioCapture::new(
        vec![AudioDeviceInfo {
            name: "Default Mic".to_string(),
            is_default: true,
        }],
        voiced_pcm_500ms(),
        TARGET_SAMPLE_RATE_HZ,
    )));

    let mut mock_whisper = MockWhisperEngine::new("ハローワールド。", "Hello world.");
    mock_whisper
        .load_model(&model_path)
        .expect("load mock model");
    let whisper = Arc::new(Mutex::new(mock_whisper));

    let endpoint = Arc::new(MockEndpointClient::new());
    let clock = Arc::new(AdvancingClock::new(1_000));
    let config = AppConfig {
        restore_clipboard: true,
        clipboard_restore_delay_ms: 150,
        ..AppConfig::default()
    };

    let orchestrator = build_orchestrator(
        &temp,
        config,
        VoiceGlossary::default(),
        TestInfraDeps {
            audio,
            whisper,
            translation: Arc::new(Mutex::new(MockTranslationEngine::new(""))),
            os_adapter: os.clone(),
            endpoint_client: endpoint,
            delay_scheduler: scheduler.clone(),
            clock,
            runtime_handle: None,
        },
    );

    // 1. WindowsTerminal.exe -> CtrlShiftV + delayed clipboard restore
    orchestrator
        .handle_hotkey_event(HotkeyKeyEvent::Pressed)
        .expect("hold press");
    let outcome = orchestrator
        .handle_hotkey_event(HotkeyKeyEvent::Released)
        .expect("hold release")
        .expect("completed outcome");

    match outcome {
        PipelineRunOutcome::Completed { output_plan, .. } => {
            assert_eq!(output_plan.paste_shortcut, PasteShortcut::CtrlShiftV);
        }
        other => panic!("expected Completed, got {other:?}"),
    }
    assert_eq!(os.sent_shortcuts(), vec![PasteShortcut::CtrlShiftV]);
    assert_eq!(os.clipboard_text().as_deref(), Some("ハローワールド。"));
    assert_eq!(scheduler.pending_delays(), vec![Duration::from_millis(150)]);

    scheduler.flush();
    assert_eq!(os.clipboard_text().as_deref(), Some("ORIGINAL_CLIPBOARD"));

    // 2. msrdc.exe (WSLg GUI) -> CtrlV
    os.clear_sent_shortcuts();
    os.set_active_app("msrdc.exe");
    os.set_initial_clipboard(Some("BEFORE_WSL_GUI".to_string()));

    orchestrator
        .handle_hotkey_event(HotkeyKeyEvent::Pressed)
        .expect("hold press");
    let outcome_gui = orchestrator
        .handle_hotkey_event(HotkeyKeyEvent::Released)
        .expect("hold release")
        .expect("completed outcome");

    match outcome_gui {
        PipelineRunOutcome::Completed { output_plan, .. } => {
            assert_eq!(output_plan.paste_shortcut, PasteShortcut::CtrlV);
        }
        other => panic!("expected Completed, got {other:?}"),
    }
    assert_eq!(os.sent_shortcuts(), vec![PasteShortcut::CtrlV]);
    assert_eq!(os.clipboard_text().as_deref(), Some("ハローワールド。"));

    scheduler.flush();
    assert_eq!(os.clipboard_text().as_deref(), Some("BEFORE_WSL_GUI"));
}

#[test]
fn macos_cmdv_and_accessibility_permission_error_and_startup_quoting() {
    let os = Arc::new(MockOsAdapter::new(TargetOs::MacOs, "Terminal"));
    os.set_initial_clipboard(Some("KEEP_ME".to_string()));
    let scheduler = ManualDelayScheduler::new();

    // Missing accessibility permission returns explicit OutputError without touching clipboard.
    os.set_accessibility_granted(false);
    let denied = paste_with_optional_restore(
        os.clone(),
        &scheduler,
        "new text",
        &PasteShortcut::CmdV,
        true,
        150,
    );
    assert!(matches!(denied, Err(JuError::OutputError(_))));
    assert_eq!(os.clipboard_text().as_deref(), Some("KEEP_ME"));
    assert!(os.sent_shortcuts().is_empty());
    assert_eq!(scheduler.pending_count(), 0);

    // When granted, CmdV is sent and restored on flush.
    os.set_accessibility_granted(true);
    paste_with_optional_restore(
        os.clone(),
        &scheduler,
        "new text",
        &PasteShortcut::CmdV,
        true,
        150,
    )
    .expect("paste succeeds");
    assert_eq!(os.sent_shortcuts(), vec![PasteShortcut::CmdV]);
    assert_eq!(os.clipboard_text().as_deref(), Some("new text"));
    scheduler.flush();
    assert_eq!(os.clipboard_text().as_deref(), Some("KEEP_ME"));

    // Startup quoting handles spaces safely and rejects NUL / embedded quotes.
    let quoted =
        format_windows_startup_command(std::path::Path::new(r"C:\Program Files\ju\ju.exe"))
            .expect("valid startup path");
    assert_eq!(quoted, r#""C:\Program Files\ju\ju.exe" --autostart"#);
    assert!(matches!(
        format_windows_startup_command(std::path::Path::new("bad\"path.exe")),
        Err(JuError::ValidationError(_))
    ));
    assert!(matches!(
        format_windows_startup_command(std::path::Path::new("bad\0path.exe")),
        Err(JuError::ValidationError(_))
    ));

    // Hotkey parsing sanity check.
    assert!(parse_hotkey_spec("Alt+Space").is_ok());
    assert!(matches!(
        parse_hotkey_spec("   "),
        Err(JuError::ValidationError(_))
    ));
}

#[tokio::test]
async fn reqwest_client_enforces_loopback_policy_disables_redirects_and_posts_payload() {
    let client = ReqwestEndpointClient::with_timeout(Duration::from_millis(200)).expect("client");
    let sample_payload = EndpointPayload {
        timestamp: "2026-12-07T00:00:00.000Z".to_string(),
        active_app: "Code.exe".to_string(),
        mode_name: Some("プログラミング".to_string()),
        source_text: "テスト出力".to_string(),
        text: "テスト出力".to_string(),
        translated_text: Some("Test output".to_string()),
        target_lang: Some("en".to_string()),
        audio: AudioMetadata {
            duration_ms: 500,
            rms_db: -12.0,
            normalized_volume: 0.8,
            estimated_emotion: "joy".to_string(),
        },
    };

    // 1. External URL rejected when allow_external == false.
    let blocked_external = client
        .post_payload("https://api.example.com/ingest", false, &sample_payload)
        .await;
    assert!(matches!(blocked_external, Err(JuError::ValidationError(_))));

    let blocked_spoof = client
        .post_payload("http://127.0.0.1.evil.com/ingest", false, &sample_payload)
        .await;
    assert!(matches!(blocked_spoof, Err(JuError::ValidationError(_))));

    // 2. Valid 127.0.0.1 endpoint receives full structured EndpointPayload JSON.
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind local server");
    let addr = listener.local_addr().expect("local addr");

    let server_task = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("accept");
        let mut buf = vec![0u8; 8192];
        let mut collected = Vec::new();
        loop {
            let n = socket.read(&mut buf).await.expect("read");
            if n == 0 {
                break;
            }
            collected.extend_from_slice(&buf[..n]);
            let text = String::from_utf8_lossy(&collected);
            if let Some(header_end) = text.find("\r\n\r\n") {
                let headers = &text[..header_end];
                let content_len = headers
                    .lines()
                    .find_map(|line| {
                        let lower = line.to_ascii_lowercase();
                        lower
                            .strip_prefix("content-length:")
                            .and_then(|v| v.trim().parse::<usize>().ok())
                    })
                    .unwrap_or(0);
                let body_start = header_end + 4;
                if collected.len() >= body_start + content_len {
                    let body = collected[body_start..body_start + content_len].to_vec();
                    let _ = socket
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                        )
                        .await;
                    let _ = socket.shutdown().await;
                    return body;
                }
            }
        }
        Vec::new()
    });

    let url = format!("http://{addr}/ingest");
    client
        .post_payload(&url, false, &sample_payload)
        .await
        .expect("loopback POST succeeds");

    let body_bytes = server_task.await.expect("server join");
    let received: EndpointPayload =
        serde_json::from_slice(&body_bytes).expect("parse EndpointPayload");
    assert_eq!(received, sample_payload);

    // 3. Redirect response (302) must NOT be followed (Policy::none()).
    let target_hits = Arc::new(AtomicUsize::new(0));
    let target_hits_clone = Arc::clone(&target_hits);
    let target_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind redirect target");
    let target_addr = target_listener.local_addr().expect("target addr");
    let target_task = tokio::spawn(async move {
        if let Ok((mut sock, _)) = target_listener.accept().await {
            target_hits_clone.fetch_add(1, Ordering::SeqCst);
            let _ = sock
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                .await;
        }
    });

    let redirect_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind redirector");
    let redirect_addr = redirect_listener.local_addr().expect("redirect addr");
    let redirect_task = tokio::spawn(async move {
        let (mut sock, _) = redirect_listener.accept().await.expect("accept redirect");
        let mut buf = [0u8; 2048];
        let _ = sock.read(&mut buf).await;
        let resp = format!(
            "HTTP/1.1 302 Found\r\nLocation: http://{target_addr}/secret\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        let _ = sock.write_all(resp.as_bytes()).await;
        let _ = sock.shutdown().await;
    });

    let redirect_url = format!("http://{redirect_addr}/start");
    let redirect_res = client
        .post_payload(&redirect_url, false, &sample_payload)
        .await;
    assert!(matches!(redirect_res, Err(JuError::OutputError(_))));
    redirect_task.await.expect("redirect task");
    target_task.abort();
    assert_eq!(target_hits.load(Ordering::SeqCst), 0);

    // 4. Stalled server triggers client timeout quickly without real multi-second wait.
    let stall_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind stall listener");
    let stall_addr = stall_listener.local_addr().expect("stall addr");
    let (done_tx, done_rx) = tokio::sync::oneshot::channel::<()>();
    let stall_task = tokio::spawn(async move {
        let (_sock, _) = stall_listener.accept().await.expect("accept stall");
        let _ = done_rx.await;
    });

    let fast_timeout_client =
        ReqwestEndpointClient::with_timeout(Duration::from_millis(50)).expect("timeout client");
    let stall_url = format!("http://{stall_addr}/slow");
    let timeout_res = fast_timeout_client
        .post_payload(&stall_url, false, &sample_payload)
        .await;
    assert!(matches!(timeout_res, Err(JuError::OutputError(_))));
    let _ = done_tx.send(());
    let _ = stall_task.await;
}

#[tokio::test]
async fn orchestrator_http_failure_does_not_block_paste_or_idle_recovery() {
    let temp = TempDir::new().expect("tempdir");
    let model_path = create_dummy_model_file(&temp);

    let os = Arc::new(MockOsAdapter::new(TargetOs::Windows, "Code.exe"));
    os.set_initial_clipboard(Some("PREV".to_string()));
    let scheduler = Arc::new(ImmediateDelaySchedulerWrapper::new());
    let audio = Arc::new(Mutex::new(MockAudioCapture::new(
        vec![],
        voiced_pcm_500ms(),
        TARGET_SAMPLE_RATE_HZ,
    )));
    let mut mock_whisper = MockWhisperEngine::new("テスト成功。", "Test succeeded.");
    mock_whisper.load_model(&model_path).expect("load model");
    let whisper = Arc::new(Mutex::new(mock_whisper));

    let endpoint = Arc::new(MockEndpointClient::new());
    endpoint.set_fail_with(Some("simulated endpoint outage".to_string()));

    let clock = Arc::new(AdvancingClock::new(5_000));
    let config = AppConfig {
        default_output_destination: OutputDestination::Both,
        default_endpoint_url: Some("http://127.0.0.1:9999/hook".to_string()),
        ..AppConfig::default()
    };

    let orchestrator = build_orchestrator(
        &temp,
        config,
        VoiceGlossary::default(),
        TestInfraDeps {
            audio,
            whisper,
            translation: Arc::new(Mutex::new(MockTranslationEngine::new(""))),
            os_adapter: os.clone(),
            endpoint_client: endpoint,
            delay_scheduler: scheduler,
            clock,
            runtime_handle: Some(tokio::runtime::Handle::current()),
        },
    );

    orchestrator.start_recording().expect("start recording");
    let outcome = orchestrator
        .stop_recording_and_process()
        .expect("paste and pipeline succeed even when HTTP fails");
    assert!(matches!(outcome, PipelineRunOutcome::Completed { .. }));
    assert_eq!(orchestrator.state(), AppState::Idle);
    assert_eq!(os.sent_shortcuts(), vec![PasteShortcut::CtrlV]);
    assert_eq!(orchestrator.history().expect("load history").len(), 1);

    orchestrator.flush_pending_http().await;
    assert!(orchestrator
        .last_error()
        .as_deref()
        .is_some_and(|msg| msg.contains("simulated endpoint outage")));
}

struct ImmediateDelaySchedulerWrapper {
    inner: ManualDelayScheduler,
}

impl ImmediateDelaySchedulerWrapper {
    fn new() -> Self {
        Self {
            inner: ManualDelayScheduler::new(),
        }
    }
}

impl DelayScheduler for ImmediateDelaySchedulerWrapper {
    fn schedule(&self, delay: Duration, task: Box<dyn FnOnce() + Send + 'static>) {
        self.inner.schedule(delay, task);
        self.inner.flush();
    }
}

#[tokio::test]
async fn pipeline_scenarios_hold_toggle_silence_bilingual_disabled_and_history_cap() {
    let temp = TempDir::new().expect("tempdir");
    let model_path = create_dummy_model_file(&temp);

    let glossary = parse_glossary_yaml(
        r#"
app_modes:
  バイリンガル:
    - Code.exe
  ゲーム:
    - Game.exe
terms:
  - term: "ju"
    aliases: ["じゅ"]
    alias_modes:
      じゅ: global
"#,
    )
    .expect("valid glossary");

    let config = AppConfig {
        trigger_mode: RecordingTriggerMode::Hold,
        default_output_destination: OutputDestination::ActiveWindowPaste,
        mode_behaviors: vec![
            ModeBehavior {
                mode_name: "バイリンガル".to_string(),
                initial_prompt: Some("Rust and Whisper glossary".to_string()),
                language_output: LanguageOutputMode::BilingualJaEn,
                bilingual_template: "{ja} | {en}".to_string(),
                strip_trailing_period: true,
                output_destination: OutputDestination::Both,
                endpoint_url: Some("http://127.0.0.1:8765/bilingual".to_string()),
                ..ModeBehavior::default()
            },
            ModeBehavior {
                mode_name: "ゲーム".to_string(),
                disabled: true,
                ..ModeBehavior::default()
            },
        ],
        ..AppConfig::default()
    };

    let os = Arc::new(MockOsAdapter::new(TargetOs::Windows, "Code.exe"));
    let scheduler = Arc::new(ManualDelayScheduler::new());
    let audio = Arc::new(Mutex::new(MockAudioCapture::new(
        vec![],
        voiced_pcm_500ms(),
        TARGET_SAMPLE_RATE_HZ,
    )));
    let mut mock_whisper = MockWhisperEngine::new("えーと、じゅを起動します。", "Start ju.");
    mock_whisper.load_model(&model_path).expect("load model");
    let whisper = Arc::new(Mutex::new(mock_whisper));
    let mut mock_translation = MockTranslationEngine::new("Start ju.");
    mock_translation.mark_loaded("plamo-mock.gguf");
    let translation = Arc::new(Mutex::new(mock_translation));
    let endpoint = Arc::new(MockEndpointClient::new());
    let clock = Arc::new(AdvancingClock::new(10_000));

    let orchestrator = build_orchestrator(
        &temp,
        config.clone(),
        glossary,
        TestInfraDeps {
            audio: audio.clone(),
            whisper: whisper.clone(),
            translation: translation.clone(),
            os_adapter: os.clone(),
            endpoint_client: endpoint.clone(),
            delay_scheduler: scheduler.clone(),
            clock: clock.clone(),
            runtime_handle: Some(tokio::runtime::Handle::current()),
        },
    );

    let observed_states = Arc::new(Mutex::new(Vec::<AppState>::new()));
    let observed_clone = Arc::clone(&observed_states);
    orchestrator.on_state_change(Arc::new(move |state| {
        if let Ok(mut guard) = observed_clone.lock() {
            guard.push(state);
        }
    }));

    // 1. Hold + BilingualJaEn + elapsed polling
    assert!(orchestrator
        .handle_hotkey_event(HotkeyKeyEvent::Pressed)
        .expect("hold start")
        .is_none());
    clock.advance_ms(320);
    assert_eq!(orchestrator.poll_recording_elapsed(), Some(320));

    let bilingual_outcome = orchestrator
        .handle_hotkey_event(HotkeyKeyEvent::Released)
        .expect("hold stop")
        .expect("bilingual outcome");
    orchestrator.flush_pending_http().await;

    match bilingual_outcome {
        PipelineRunOutcome::Completed {
            record,
            output_plan,
        } => {
            assert_eq!(record.matched_mode.as_deref(), Some("バイリンガル"));
            assert_eq!(record.final_text, "juを起動します | Start ju.");
            assert_eq!(record.translated_text.as_deref(), Some("Start ju."));
            assert_eq!(output_plan.payload.text, "juを起動します | Start ju.");
            assert_eq!(
                output_plan.payload.translated_text.as_deref(),
                Some("Start ju.")
            );
        }
        other => panic!("expected Completed, got {other:?}"),
    }

    let requests = whisper
        .lock()
        .expect("lock whisper")
        .recorded_requests()
        .len();
    assert_eq!(requests, 1); // transcribe only (translation goes through PLaMo)
    let translation_requests = translation
        .lock()
        .expect("lock translation")
        .recorded_requests();
    assert_eq!(translation_requests.len(), 1);
    assert_eq!(translation_requests[0].source_text, "juを起動します");
    assert_eq!(translation_requests[0].target_lang, "en");
    assert_eq!(endpoint.recorded_calls().len(), 1);
    assert_eq!(
        endpoint.recorded_calls()[0].url,
        "http://127.0.0.1:8765/bilingual"
    );

    let state_sequence = observed_states.lock().expect("lock states").clone();
    assert!(matches!(state_sequence[0], AppState::Recording { .. }));
    assert!(matches!(
        state_sequence[1],
        AppState::Recording {
            elapsed_ms: 320,
            ..
        }
    ));
    assert!(matches!(state_sequence[2], AppState::Transcribing { .. }));
    assert!(matches!(state_sequence[3], AppState::Outputting { .. }));
    assert_eq!(state_sequence[4], AppState::Idle);

    // 2. Disabled mode skips inference, output, and history
    os.set_active_app("Game.exe");
    orchestrator
        .handle_hotkey_event(HotkeyKeyEvent::Pressed)
        .expect("disabled start");
    let disabled_outcome = orchestrator
        .handle_hotkey_event(HotkeyKeyEvent::Released)
        .expect("disabled stop")
        .expect("disabled outcome");
    assert_eq!(
        disabled_outcome,
        PipelineRunOutcome::Skipped(OrchestratorSkipReason::ModeDisabled)
    );
    assert_eq!(
        whisper
            .lock()
            .expect("lock whisper")
            .recorded_requests()
            .len(),
        1
    );
    assert_eq!(orchestrator.history().expect("history").len(), 1);

    // 3. Toggle mode + Silence skip
    let mut toggle_cfg = orchestrator.config();
    toggle_cfg.trigger_mode = RecordingTriggerMode::Toggle;
    orchestrator
        .update_config(toggle_cfg)
        .expect("update toggle mode");

    *audio.lock().expect("lock audio") = MockAudioCapture::new(
        vec![],
        vec![0.0005_f32; 8_000], // silent 500ms
        TARGET_SAMPLE_RATE_HZ,
    );
    os.set_active_app("Notepad.exe");
    assert!(orchestrator
        .handle_hotkey_event(HotkeyKeyEvent::Pressed)
        .expect("toggle 1st press")
        .is_none());
    assert!(orchestrator
        .handle_hotkey_event(HotkeyKeyEvent::Released)
        .expect("toggle 1st release ignored")
        .is_none());
    let silence_outcome = orchestrator
        .handle_hotkey_event(HotkeyKeyEvent::Pressed)
        .expect("toggle 2nd press stops")
        .expect("silence outcome");
    assert_eq!(
        silence_outcome,
        PipelineRunOutcome::Skipped(OrchestratorSkipReason::Audio(AudioSkipReason::Silence))
    );
    assert_eq!(orchestrator.state(), AppState::Idle);
    assert_eq!(orchestrator.history().expect("history").len(), 1);

    // 4. History capped at 20 items after 21 total completed runs (1 existing + 20 more)
    *audio.lock().expect("lock audio") =
        MockAudioCapture::new(vec![], voiced_pcm_500ms(), TARGET_SAMPLE_RATE_HZ);
    for _ in 0..20 {
        clock.advance_ms(100);
        orchestrator.start_recording().expect("start");
        let run = orchestrator.stop_recording_and_process().expect("process");
        assert!(matches!(run, PipelineRunOutcome::Completed { .. }));
    }
    let history = orchestrator.history().expect("history");
    assert_eq!(history.len(), 20);
    assert_eq!(history[0].active_app, "Notepad.exe");
}

#[test]
fn hotkey_start_failure_resets_adapter_and_recovers_in_toggle_and_hold_modes() {
    let temp = TempDir::new().expect("tempdir");
    let model_path = create_dummy_model_file(&temp);
    let missing_path = temp.path().join("missing.gguf");
    let missing_str = missing_path.to_string_lossy().into_owned();

    let os = Arc::new(MockOsAdapter::new(TargetOs::Windows, "Code.exe"));
    let scheduler = Arc::new(ManualDelayScheduler::new());
    let audio = Arc::new(Mutex::new(MockAudioCapture::new(
        vec![],
        voiced_pcm_500ms(),
        TARGET_SAMPLE_RATE_HZ,
    )));
    let mut mock_whisper = MockWhisperEngine::new("テスト復帰。", "Recovery test.");
    mock_whisper.load_model(&model_path).expect("load model");
    let whisper = Arc::new(Mutex::new(mock_whisper));
    let endpoint = Arc::new(MockEndpointClient::new());
    let clock = Arc::new(AdvancingClock::new(20_000));

    let config = AppConfig {
        trigger_mode: RecordingTriggerMode::Toggle,
        ..AppConfig::default()
    };

    let orchestrator = build_orchestrator(
        &temp,
        config,
        VoiceGlossary::default(),
        TestInfraDeps {
            audio,
            whisper,
            translation: Arc::new(Mutex::new(MockTranslationEngine::new(""))),
            os_adapter: os,
            endpoint_client: endpoint,
            delay_scheduler: scheduler,
            clock,
            runtime_handle: None,
        },
    );

    assert_eq!(orchestrator.poll_recording_elapsed(), None);

    // 1. Toggle mode: fail while in Error state, clear error, then record normally.
    assert!(orchestrator.load_model(&missing_str).is_err());
    assert!(matches!(orchestrator.state(), AppState::Error { .. }));
    assert_eq!(orchestrator.poll_recording_elapsed(), None);
    assert!(matches!(orchestrator.state(), AppState::Error { .. }));

    let err = orchestrator
        .handle_hotkey_event(HotkeyKeyEvent::Pressed)
        .expect_err("cannot start recording in Error state");
    assert!(matches!(err, JuError::AudioError(_)));

    orchestrator.clear_error();
    assert_eq!(orchestrator.state(), AppState::Idle);

    assert!(orchestrator
        .handle_hotkey_event(HotkeyKeyEvent::Pressed)
        .expect("toggle start after recovery")
        .is_none());
    assert!(matches!(orchestrator.state(), AppState::Recording { .. }));
    assert!(orchestrator
        .handle_hotkey_event(HotkeyKeyEvent::Released)
        .expect("toggle ignores release")
        .is_none());
    let toggle_outcome = orchestrator
        .handle_hotkey_event(HotkeyKeyEvent::Pressed)
        .expect("toggle stop")
        .expect("completed toggle outcome");
    assert!(matches!(
        toggle_outcome,
        PipelineRunOutcome::Completed { .. }
    ));
    assert_eq!(orchestrator.state(), AppState::Idle);

    // 2. Hold mode: fail while in Error state, clear error, then record normally.
    let mut hold_cfg = orchestrator.config();
    hold_cfg.trigger_mode = RecordingTriggerMode::Hold;
    orchestrator
        .update_config(hold_cfg)
        .expect("switch to Hold mode");

    assert!(orchestrator.load_model(&missing_str).is_err());
    assert!(matches!(orchestrator.state(), AppState::Error { .. }));

    let err = orchestrator
        .handle_hotkey_event(HotkeyKeyEvent::Pressed)
        .expect_err("cannot start recording in Error state");
    assert!(matches!(err, JuError::AudioError(_)));

    orchestrator.clear_error();
    assert_eq!(orchestrator.state(), AppState::Idle);

    assert!(orchestrator
        .handle_hotkey_event(HotkeyKeyEvent::Pressed)
        .expect("hold start after recovery")
        .is_none());
    assert!(matches!(orchestrator.state(), AppState::Recording { .. }));
    let hold_outcome = orchestrator
        .handle_hotkey_event(HotkeyKeyEvent::Released)
        .expect("hold stop")
        .expect("completed hold outcome");
    assert!(matches!(hold_outcome, PipelineRunOutcome::Completed { .. }));
    assert_eq!(orchestrator.state(), AppState::Idle);
}
