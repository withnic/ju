//! Phase 13: training audio playback store, command, log `has_audio`, and CSP tests.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use ju::infra::audio_capture::{AudioDeviceInfo, MockAudioCapture};
use ju::infra::audio_playback::MockAudioPlayback;
use ju::infra::http_client::MockEndpointClient;
use ju::infra::orchestrator::{Orchestrator, PipelineRunOutcome};
use ju::infra::os_adapter::{ManualDelayScheduler, MockOsAdapter};
use ju::infra::storage::AppStorage;
use ju::infra::training_store::{AudioSource, TrainingStore, MAX_PLAYBACK_WAV_BYTES};
use ju::infra::translation_engine::MockTranslationEngine;
use ju::infra::whisper_engine::{MockWhisperEngine, WhisperEngine};
use ju::presentation::commands::AppController;
use ju_core::features::audio::service::TARGET_SAMPLE_RATE_HZ;
use ju_core::features::glossary::model::VoiceGlossary;
use ju_core::features::routing::model::TargetOs;
use ju_core::features::training::model::UtteranceLogEntry;
use ju_core::shared::clock::Clock;
use ju_core::shared::error::JuError;
use tempfile::TempDir;

const START_MS: u64 = 1_765_170_000_000;
const SAMPLES_PER_MS: usize = 16;

struct FakeClock {
    ms: AtomicU64,
}

impl Clock for FakeClock {
    fn now_iso(&self) -> String {
        format!("2026-12-08T00:00:00.{:013}Z", self.now_ms())
    }

    fn now_ms(&self) -> u64 {
        self.ms.load(Ordering::SeqCst)
    }
}

struct Harness {
    temp: TempDir,
    base: PathBuf,
    orchestrator: Arc<Orchestrator>,
    controller: AppController,
}

impl Harness {
    fn run_id(&self) -> String {
        self.orchestrator.start_recording().expect("start");
        match self
            .orchestrator
            .stop_recording_and_process()
            .expect("pipeline")
        {
            PipelineRunOutcome::Completed { record, .. } => record.id,
            other => panic!("expected Completed, got {other:?}"),
        }
    }
}

fn voiced_samples_500ms() -> Vec<f32> {
    (0..500 * SAMPLES_PER_MS)
        .map(|i| if (i / 4) % 2 == 0 { 0.25 } else { -0.25 })
        .collect()
}

fn build_harness() -> Harness {
    build_harness_with_playback(None)
}

fn build_harness_with_playback(playback: Option<Arc<Mutex<MockAudioPlayback>>>) -> Harness {
    let temp = TempDir::new().expect("tempdir");
    let base = temp.path().join("appdata");
    let storage = AppStorage::new(&base).expect("storage");
    let mut config = storage.load_or_init_config().expect("config");
    config.training.keep_log = true;

    let model_path = temp.path().join("model.gguf");
    std::fs::write(&model_path, b"GGUF-MOCK").expect("model");
    let mut whisper = MockWhisperEngine::new("音声再生のテストです", "test");
    whisper
        .load_model(model_path.to_str().expect("utf8"))
        .expect("load model");

    let audio = MockAudioCapture::new(
        vec![AudioDeviceInfo {
            name: "Mic".to_string(),
            is_default: true,
        }],
        voiced_samples_500ms(),
        TARGET_SAMPLE_RATE_HZ,
    );
    let clock = Arc::new(FakeClock {
        ms: AtomicU64::new(START_MS),
    });
    let mut orchestrator = Orchestrator::new(
        storage,
        config,
        VoiceGlossary::default(),
        Arc::new(Mutex::new(audio)),
        Arc::new(Mutex::new(whisper)),
        Arc::new(Mutex::new(MockTranslationEngine::new("test"))),
        Arc::new(MockOsAdapter::new(TargetOs::Windows, "Code.exe")),
        Arc::new(MockEndpointClient::new()),
        Arc::new(ManualDelayScheduler::new()),
        clock,
        None,
    )
    .expect("orchestrator");
    if let Some(pb) = playback {
        orchestrator = orchestrator.with_audio_playback(pb);
    }
    let orchestrator = Arc::new(orchestrator);
    let home = temp.path().to_string_lossy().into_owned();
    let controller = AppController::new(
        Arc::clone(&orchestrator),
        PathBuf::from(r"C:\Program Files\ju\ju.exe"),
        vec![home],
    );
    Harness {
        temp,
        base,
        orchestrator,
        controller,
    }
}

fn log_entry(id: &str, duration_ms: u64, has_audio: bool) -> UtteranceLogEntry {
    UtteranceLogEntry {
        id: id.to_string(),
        recorded_at: "2026-12-08T00:00:00Z".to_string(),
        recorded_at_ms: START_MS,
        duration_ms,
        raw_text: format!("raw {id}"),
        source_text: format!("source {id}"),
        has_audio,
    }
}

fn valid_wav_bytes(len: usize) -> Vec<u8> {
    assert!(len >= 12);
    let mut bytes = vec![0u8; len];
    bytes[0..4].copy_from_slice(b"RIFF");
    let riff_size = (len.saturating_sub(8)) as u32;
    bytes[4..8].copy_from_slice(&riff_size.to_le_bytes());
    bytes[8..12].copy_from_slice(b"WAVE");
    bytes
}

fn assert_wav_header(bytes: &[u8]) {
    assert!(bytes.len() >= 12);
    assert_eq!(&bytes[0..4], b"RIFF");
    assert_eq!(&bytes[8..12], b"WAVE");
}

fn assert_validation_err_without_path<T: std::fmt::Debug>(
    res: Result<T, JuError>,
    temp_root: &Path,
    label: &str,
) {
    let err = res.expect_err(&format!("expected ValidationError for {label}"));
    assert!(
        matches!(err, JuError::ValidationError(_)),
        "expected ValidationError for {label}, got {err:?}"
    );
    let msg = err.to_string();
    let root_str = temp_root.to_string_lossy();
    assert!(
        !msg.contains(root_str.as_ref()),
        "error message for {label} leaked temp path {root_str:?}: {msg:?}"
    );
}

fn try_create_file_symlink(link_path: &Path, target_path: &Path) -> bool {
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_file(target_path, link_path).is_ok()
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target_path, link_path).is_ok()
    }
}

#[test]
fn read_audio_log_and_stock() {
    let temp = TempDir::new().expect("tempdir");
    let base = temp.path().join("appdata");
    std::fs::create_dir_all(&base).expect("create appdata dir");
    let store = TrainingStore::new(&base);

    let samples = voiced_samples_500ms();
    store
        .append_log(log_entry("u1", 500, true), Some(&samples), START_MS)
        .expect("append log");
    store
        .stock("u1", "音声再生テスト", "2026-12-08T00:01:00Z")
        .expect("stock");

    let log_wav = store
        .read_audio(AudioSource::Log, "u1")
        .expect("read log wav");
    let stock_wav = store
        .read_audio(AudioSource::Stock, "u1")
        .expect("read stock wav");
    assert_wav_header(&log_wav);
    assert_eq!(log_wav, stock_wav);

    let exact_len = usize::try_from(MAX_PLAYBACK_WAV_BYTES).expect("fits usize");
    let exact_path = base
        .join("utterance_log")
        .join("audio")
        .join("exact_limit.wav");
    std::fs::write(&exact_path, valid_wav_bytes(exact_len)).expect("write exact limit wav");

    let exact_wav = store
        .read_audio(AudioSource::Log, "exact_limit")
        .expect("exact limit should succeed");
    assert_eq!(exact_wav.len(), exact_len);
    assert_wav_header(&exact_wav);
}

#[test]
fn read_audio_rejections() {
    let temp = TempDir::new().expect("tempdir");
    let base = temp.path().join("appdata");
    std::fs::create_dir_all(&base).expect("create appdata dir");
    let store = TrainingStore::new(&base);

    let samples = voiced_samples_500ms();
    store
        .append_log(log_entry("valid_src", 500, true), Some(&samples), START_MS)
        .expect("append valid");

    let missing_err = store
        .read_audio(AudioSource::Log, "missing")
        .expect_err("missing should fail");
    assert!(matches!(missing_err, JuError::ValidationError(_)));
    assert!(missing_err.to_string().contains("音声がありません"));
    assert!(!missing_err
        .to_string()
        .contains(temp.path().to_string_lossy().as_ref()));

    for bad_id in ["../x", "", "a/b", "bad.wav"] {
        assert_validation_err_without_path(
            store.read_audio(AudioSource::Log, bad_id),
            temp.path(),
            bad_id,
        );
    }

    let log_audio_dir = base.join("utterance_log").join("audio");
    std::fs::write(log_audio_dir.join("not_wav.wav"), b"NOT_A_WAV_FILE_HEADER")
        .expect("write non-wav");
    assert_validation_err_without_path(
        store.read_audio(AudioSource::Log, "not_wav"),
        temp.path(),
        "not_wav",
    );

    std::fs::write(
        log_audio_dir.join("short_hdr.wav"),
        b"RIFF\x00\x00\x00\x00WAV",
    )
    .expect("write short header");
    assert_validation_err_without_path(
        store.read_audio(AudioSource::Log, "short_hdr"),
        temp.path(),
        "short_hdr",
    );

    let over_len = usize::try_from(MAX_PLAYBACK_WAV_BYTES + 1).expect("fits usize");
    std::fs::write(
        log_audio_dir.join("too_large.wav"),
        valid_wav_bytes(over_len),
    )
    .expect("write oversized");
    assert_validation_err_without_path(
        store.read_audio(AudioSource::Log, "too_large"),
        temp.path(),
        "too_large",
    );

    let target = log_audio_dir.join("valid_src.wav");
    let link = log_audio_dir.join("sym_audio.wav");
    if try_create_file_symlink(&link, &target) {
        assert_validation_err_without_path(
            store.read_audio(AudioSource::Log, "sym_audio"),
            temp.path(),
            "symlink",
        );
    }
}

#[test]
fn get_training_audio_command() {
    let h = build_harness();
    let id = h.run_id();
    h.controller
        .stock_utterance(&id, "音声確認")
        .expect("stock");

    let log_bytes = h
        .controller
        .get_training_audio("log", &id)
        .expect("get log audio");
    let stock_bytes = h
        .controller
        .get_training_audio("stock", &id)
        .expect("get stock audio");
    assert_wav_header(&log_bytes);
    assert_eq!(log_bytes, stock_bytes);

    for bad_source in ["LOG", "", "other", "Stock"] {
        assert_validation_err_without_path(
            h.controller.get_training_audio(bad_source, &id),
            h.temp.path(),
            bad_source,
        );
    }
    for bad_id in ["../x", ""] {
        assert_validation_err_without_path(
            h.controller.get_training_audio("log", bad_id),
            h.temp.path(),
            bad_id,
        );
    }
}

#[test]
fn training_log_reports_has_audio() {
    let h = build_harness();
    let store = TrainingStore::new(&h.base);
    store
        .append_log(log_entry("no_audio", 500, false), None, START_MS)
        .expect("append without audio");
    let voiced_id = h.run_id();

    let items = h.controller.get_training_log().expect("get log");
    let no_audio = items
        .iter()
        .find(|item| item.id == "no_audio")
        .expect("no_audio row");
    assert!(!no_audio.has_audio);

    let voiced = items
        .iter()
        .find(|item| item.id == voiced_id)
        .expect("voiced row");
    assert!(voiced.has_audio);
}

#[test]
fn csp_allows_blob_media_only() {
    let conf: serde_json::Value =
        serde_json::from_str(include_str!("../tauri.conf.json")).expect("valid tauri.conf.json");
    let csp = conf["app"]["security"]["csp"]
        .as_str()
        .expect("csp string present");

    let mut directives = HashMap::new();
    for raw in csp.split(';') {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let (name, value) = trimmed
            .split_once(char::is_whitespace)
            .expect("directive has name and value");
        let prev = directives.insert(name, value.trim());
        assert!(prev.is_none(), "duplicate CSP directive: {name}");
    }

    let expected = HashMap::from([
        ("default-src", "'self'"),
        ("script-src", "'self'"),
        ("style-src", "'self'"),
        ("img-src", "'self' data:"),
        ("media-src", "'self' blob:"),
        ("connect-src", "'self'"),
        ("object-src", "'none'"),
        ("base-uri", "'none'"),
        ("frame-ancestors", "'none'"),
    ]);
    assert_eq!(directives, expected);

    for (name, value) in &directives {
        if *name != "media-src" {
            assert!(
                !value.contains("blob:"),
                "unexpected blob: in directive {name}: {value}"
            );
        }
    }
}

#[test]
fn play_and_stop_training_audio_with_output_device() {
    let mock_devices = vec![
        AudioDeviceInfo {
            name: "Speakers".to_string(),
            is_default: true,
        },
        AudioDeviceInfo {
            name: "Headphones".to_string(),
            is_default: false,
        },
    ];
    let playback = Arc::new(Mutex::new(MockAudioPlayback::new(mock_devices.clone())));
    let h = build_harness_with_playback(Some(Arc::clone(&playback)));

    assert_eq!(
        h.controller.list_output_devices().expect("list outputs"),
        mock_devices
    );

    let id = h.run_id();
    h.controller
        .stock_utterance(&id, "出力デバイス再生テスト")
        .expect("stock");

    let mut cfg = h.orchestrator.config();
    cfg.output_device_name = Some("Speakers".to_string());
    h.orchestrator.update_config(cfg).expect("update config");

    // Uses configured output_device_name when device_name is None.
    h.controller
        .play_training_audio("log", &id, None, None)
        .expect("play from log with configured device");
    assert!(h.orchestrator.is_training_audio_playing());

    // Explicit device_name overrides configured output_device_name.
    h.controller
        .play_training_audio("stock", &id, Some("Headphones"), None)
        .expect("play from stock with explicit device");

    h.controller.stop_training_audio();
    assert!(!h.orchestrator.is_training_audio_playing());

    for bad_source in ["LOG", ""] {
        assert_validation_err_without_path(
            h.controller
                .play_training_audio(bad_source, &id, None, None),
            h.temp.path(),
            bad_source,
        );
    }
    assert_validation_err_without_path(
        h.controller.play_training_audio("log", "../x", None, None),
        h.temp.path(),
        "../x",
    );

    let guard = playback.lock().unwrap();
    assert_eq!(guard.recorded_calls().len(), 2);
    assert_eq!(
        guard.recorded_calls()[0].device_name.as_deref(),
        Some("Speakers")
    );
    assert_wav_header(&guard.recorded_calls()[0].wav_bytes);
    assert_eq!(
        guard.recorded_calls()[1].device_name.as_deref(),
        Some("Headphones")
    );
    assert_eq!(
        guard.recorded_calls()[0].wav_bytes,
        guard.recorded_calls()[1].wav_bytes
    );
    assert_eq!(guard.stop_count(), 1);
}
