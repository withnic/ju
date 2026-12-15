//! Phase 10: training-data Tauri commands driven through [`AppController`]
//! with mock engines, a fake clock, and a temporary app-data folder.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use ju::infra::audio_capture::{AudioDeviceInfo, MockAudioCapture};
use ju::infra::http_client::MockEndpointClient;
use ju::infra::orchestrator::{Orchestrator, PipelineRunOutcome};
use ju::infra::os_adapter::{ManualDelayScheduler, MockOsAdapter};
use ju::infra::storage::AppStorage;
use ju::infra::training_store::TrainingStore;
use ju::infra::translation_engine::MockTranslationEngine;
use ju::infra::whisper_engine::{MockWhisperEngine, WhisperEngine};
use ju::presentation::commands::AppController;
use ju_core::features::audio::service::TARGET_SAMPLE_RATE_HZ;
use ju_core::features::glossary::model::VoiceGlossary;
use ju_core::features::routing::model::TargetOs;
use ju_core::features::training::model::UtteranceLogEntry;
use ju_core::shared::clock::Clock;
use tempfile::TempDir;

const START_MS: u64 = 1_765_170_000_000;
const SAMPLES_PER_MS: usize = 16;
const SPOKEN: &str = "ひみつの発話です";
const CORRECTED: &str = "直したひみつの文言";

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

impl FakeClock {
    fn advance_ms(&self, delta: u64) {
        self.ms.fetch_add(delta, Ordering::SeqCst);
    }
}

struct Harness {
    temp: TempDir,
    base: PathBuf,
    orchestrator: Arc<Orchestrator>,
    controller: AppController,
    clock: Arc<FakeClock>,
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

    fn temp_str(&self) -> String {
        self.temp.path().to_string_lossy().into_owned()
    }
}

fn build() -> Harness {
    let temp = TempDir::new().expect("tempdir");
    let base = temp.path().join("appdata");
    let storage = AppStorage::new(&base).expect("storage");
    let mut config = storage.load_or_init_config().expect("config");
    config.training.keep_log = true;
    let model_path = temp.path().join("model.gguf");
    std::fs::write(&model_path, b"GGUF-MOCK").expect("model");
    let mut whisper = MockWhisperEngine::new(SPOKEN, "test");
    whisper
        .load_model(model_path.to_str().expect("utf8"))
        .expect("load model");
    let samples: Vec<f32> = (0..500 * SAMPLES_PER_MS)
        .map(|i| if (i / 4) % 2 == 0 { 0.25 } else { -0.25 })
        .collect();
    let audio = MockAudioCapture::new(
        vec![AudioDeviceInfo {
            name: "Mic".to_string(),
            is_default: true,
        }],
        samples,
        TARGET_SAMPLE_RATE_HZ,
    );
    let clock = Arc::new(FakeClock {
        ms: AtomicU64::new(START_MS),
    });
    let orchestrator = Arc::new(
        Orchestrator::new(
            storage,
            config,
            VoiceGlossary::default(),
            Arc::new(Mutex::new(audio)),
            Arc::new(Mutex::new(whisper)),
            Arc::new(Mutex::new(MockTranslationEngine::new("test"))),
            Arc::new(MockOsAdapter::new(TargetOs::Windows, "Code.exe")),
            Arc::new(MockEndpointClient::new()),
            Arc::new(ManualDelayScheduler::new()),
            clock.clone(),
            None,
        )
        .expect("orchestrator"),
    );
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
        clock,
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

#[test]
fn training_commands_roundtrip() {
    let h = build();
    let store = TrainingStore::new(&h.base);
    for (id, ms) in [("short", 199), ("long", 30_001), ("noaudio", 500)] {
        store
            .append_log(log_entry(id, ms, false), None, START_MS)
            .expect("append");
    }
    h.clock.advance_ms(1);
    let id = h.run_id();

    let log = h.controller.get_training_log().expect("log");
    assert_eq!(log.len(), 4);
    let row = |want: &str| log.iter().find(|r| r.id == want).expect("row").clone();
    let ok = row(&id);
    assert!(ok.stockable && ok.reason.is_none() && !ok.stocked);
    assert_eq!(ok.duration_ms, 500);
    assert!(!ok.source_text.is_empty());
    for (want, reason) in [
        ("short", "短すぎます"),
        ("long", "30 秒を超えています"),
        ("noaudio", "音声がありません"),
    ] {
        let r = row(want);
        assert!(!r.stockable, "{want}");
        assert_eq!(r.reason.as_deref(), Some(reason));
    }

    let stocked = h.controller.stock_utterance(&id, CORRECTED).expect("stock");
    assert_eq!(stocked.transcription, CORRECTED);
    assert!(h.controller.stock_utterance("short", "x").is_err());
    let log = h.controller.get_training_log().expect("log");
    assert!(log.iter().find(|r| r.id == id).expect("row").stocked);

    let list = h.controller.list_training_stock().expect("list");
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, id);

    h.controller
        .update_training_stock(&id, "更新した文言")
        .expect("update");
    assert_eq!(
        h.controller.list_training_stock().expect("list")[0].transcription,
        "更新した文言"
    );

    let summary = h.controller.get_training_summary().expect("summary");
    assert_eq!(summary.log_count, 4);
    assert_eq!(summary.stock_count, 1);
    assert_eq!(summary.unexported_count, 1);
    assert_eq!(summary.total_duration_ms, 500);

    let parent = h.temp.path().join("out");
    std::fs::create_dir(&parent).expect("parent");
    let parent_str = parent.to_string_lossy().into_owned();
    let exported = h
        .controller
        .export_training_data(&parent_str, true)
        .expect("export");
    assert_eq!(exported.count, 1);
    assert_eq!(exported.train_count + exported.validation_count, 1);
    assert_eq!(exported.total_duration_ms, 500);
    assert!(PathBuf::from(&exported.dir).join("metadata.csv").exists());
    assert_eq!(
        h.controller
            .get_training_summary()
            .expect("summary")
            .unexported_count,
        0
    );

    for bad in ["../x", "a/b", "", "a\0b", "x".repeat(65).as_str()] {
        assert!(h.controller.stock_utterance(bad, "x").is_err(), "{bad:?}");
        assert!(h.controller.update_training_stock(bad, "x").is_err());
        assert!(h.controller.delete_training_stock(bad).is_err());
    }
    let traversal = format!("{parent_str}/../out");
    for bad in ["", "   ", traversal.as_str(), r"C:..\out"] {
        assert!(
            h.controller.export_training_data(bad, false).is_err(),
            "{bad:?}"
        );
    }

    h.controller.delete_training_stock(&id).expect("delete");
    assert!(h.controller.list_training_stock().expect("list").is_empty());

    h.controller.clear_training_log().expect("clear");
    assert!(h.controller.get_training_log().expect("log").is_empty());
    assert_eq!(
        h.controller
            .get_training_summary()
            .expect("summary")
            .log_count,
        0
    );
}

#[test]
fn diagnostics_exclude_text_and_paths() {
    let h = build();
    let id = h.run_id();
    h.controller.stock_utterance(&id, CORRECTED).expect("stock");
    let parent = h.temp.path().join("out");
    std::fs::create_dir(&parent).expect("parent");
    let exported = h
        .controller
        .export_training_data(&parent.to_string_lossy(), false)
        .expect("export");

    // Block the log folder so the next utterance records a training error with a path.
    std::fs::remove_dir_all(h.base.join("utterance_log")).expect("remove log");
    std::fs::write(h.base.join("utterance_log"), b"not a folder").expect("blocker");
    h.clock.advance_ms(1);
    h.run_id();
    assert!(h.orchestrator.last_training_error().is_some());

    let diag = h.controller.get_diagnostics();
    assert!(diag.contains("training_stock_count: 1"), "{diag}");
    assert!(diag.contains("training_unexported_count: 0"), "{diag}");
    assert!(diag.contains("training_total_duration_ms: 500"), "{diag}");
    assert!(
        diag.contains("training_log_count: 読み込めません"),
        "{diag}"
    );
    assert!(!diag.contains("training_last_error: none"), "{diag}");
    for secret in [SPOKEN, CORRECTED, exported.dir.as_str(), &h.temp_str()] {
        assert!(!diag.contains(secret), "diagnostics leaked {secret:?}");
    }

    std::fs::write(h.base.join("training_stock").join("stock.json"), "broken").expect("corrupt");
    let diag = h.controller.get_diagnostics();
    assert!(
        diag.contains("training_stock_count: 読み込めません"),
        "{diag}"
    );
    assert!(diag.contains("training_unexported_count: 読み込めません"));
    assert!(diag.contains("training_total_duration_ms: 読み込めません"));
}
