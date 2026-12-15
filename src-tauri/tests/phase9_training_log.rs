use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use ju::infra::audio_capture::{AudioDeviceInfo, MockAudioCapture};
use ju::infra::http_client::MockEndpointClient;
use ju::infra::orchestrator::{AppState, Orchestrator, PipelineRunOutcome};
use ju::infra::os_adapter::{ManualDelayScheduler, MockOsAdapter};
use ju::infra::storage::AppStorage;
use ju::infra::training_store::TrainingStore;
use ju::infra::translation_engine::MockTranslationEngine;
use ju::infra::whisper_engine::{MockWhisperEngine, WhisperEngine};
use ju_core::features::audio::service::TARGET_SAMPLE_RATE_HZ;
use ju_core::features::glossary::model::VoiceGlossary;
use ju_core::features::routing::model::TargetOs;
use ju_core::features::training::model::UtteranceLogEntry;
use ju_core::features::training::service::LOG_RETENTION_MS;
use ju_core::shared::clock::Clock;
use tempfile::TempDir;

const START_MS: u64 = 1_765_170_000_000;
const SAMPLES_PER_MS: usize = 16;
const CORRUPT: &str = "not json";

struct SteppingClock {
    ms: AtomicU64,
}

impl SteppingClock {
    fn advance_ms(&self, delta: u64) {
        self.ms.fetch_add(delta, Ordering::SeqCst);
    }
}

impl Clock for SteppingClock {
    fn now_iso(&self) -> String {
        format!("2026-12-08T00:00:00.{:013}Z", self.now_ms())
    }

    fn now_ms(&self) -> u64 {
        self.ms.load(Ordering::SeqCst)
    }
}

fn voiced_pcm(duration_ms: usize) -> Vec<f32> {
    (0..duration_ms * SAMPLES_PER_MS)
        .map(|i| if (i / 4) % 2 == 0 { 0.25 } else { -0.25 })
        .collect()
}

struct Harness {
    base: PathBuf,
    orchestrator: Orchestrator,
    clock: Arc<SteppingClock>,
    os_adapter: Arc<MockOsAdapter>,
}

impl Harness {
    fn run(&self) -> PipelineRunOutcome {
        self.orchestrator.start_recording().expect("start");
        self.orchestrator
            .stop_recording_and_process()
            .expect("pipeline")
    }

    fn run_id(&self) -> String {
        match self.run() {
            PipelineRunOutcome::Completed { record, .. } => record.id,
            other => panic!("expected Completed, got {other:?}"),
        }
    }

    fn log_dir(&self) -> PathBuf {
        self.base.join("utterance_log")
    }

    fn log_wav(&self, id: &str) -> PathBuf {
        self.log_dir().join("audio").join(format!("{id}.wav"))
    }

    fn stock_wav(&self, id: &str) -> PathBuf {
        self.base
            .join("training_stock")
            .join("audio")
            .join(format!("{id}.wav"))
    }

    fn stock_json(&self) -> PathBuf {
        self.base.join("training_stock").join("stock.json")
    }
}

fn build_harness(temp: &TempDir, keep_log: bool, samples: Vec<f32>) -> Harness {
    let base = temp.path().join("appdata");
    let storage = AppStorage::new(&base).expect("storage");
    let mut config = storage.load_or_init_config().expect("config");
    config.training.keep_log = keep_log;
    let model_path = temp.path().join("model.gguf");
    std::fs::write(&model_path, b"GGUF-MOCK").expect("model");
    let mut whisper = MockWhisperEngine::new("えーと テストです", "test");
    whisper
        .load_model(model_path.to_str().expect("utf8"))
        .expect("load model");
    let audio = MockAudioCapture::new(
        vec![AudioDeviceInfo {
            name: "Mic".to_string(),
            is_default: true,
        }],
        samples,
        TARGET_SAMPLE_RATE_HZ,
    );
    let os_adapter = Arc::new(MockOsAdapter::new(TargetOs::Windows, "Code.exe"));
    let clock = Arc::new(SteppingClock {
        ms: AtomicU64::new(START_MS),
    });
    let orchestrator = Orchestrator::new(
        storage,
        config,
        VoiceGlossary::default(),
        Arc::new(Mutex::new(audio)),
        Arc::new(Mutex::new(whisper)),
        Arc::new(Mutex::new(MockTranslationEngine::new("test"))),
        os_adapter.clone(),
        Arc::new(MockEndpointClient::new()),
        Arc::new(ManualDelayScheduler::new()),
        clock.clone(),
        None,
    )
    .expect("orchestrator");
    Harness {
        base,
        orchestrator,
        clock,
        os_adapter,
    }
}

fn default_harness(temp: &TempDir, keep_log: bool) -> Harness {
    build_harness(temp, keep_log, voiced_pcm(500))
}

fn read_u16(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn read_u32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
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

fn entry_count(dir: &Path) -> usize {
    std::fs::read_dir(dir)
        .map(|entries| entries.filter_map(Result::ok).count())
        .unwrap_or(0)
}

#[test]
fn log_appends_only_when_enabled() {
    let temp = TempDir::new().expect("tempdir");
    let on = default_harness(&temp, true);
    let id = on.run_id();

    let log = on.orchestrator.training_log().expect("log");
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].id, id);
    assert_eq!(log[0].raw_text, "えーと テストです");
    assert!(!log[0].source_text.is_empty());
    assert_eq!(log[0].recorded_at_ms, START_MS);
    assert_eq!(log[0].duration_ms, 500);
    assert!(log[0].has_audio);

    let wav = std::fs::read(on.log_wav(&id)).expect("wav");
    assert_eq!(&wav[0..4], b"RIFF");
    assert_eq!(&wav[8..12], b"WAVE");
    assert_eq!(read_u16(&wav, 22), 1, "mono");
    assert_eq!(read_u32(&wav, 24), 16_000, "16 kHz");
    assert_eq!(read_u16(&wav, 34), 16, "16-bit");
    assert_eq!(read_u32(&wav, 40), 500 * 16 * 2);

    let temp_off = TempDir::new().expect("tempdir");
    let off = default_harness(&temp_off, false);
    off.run_id();
    assert!(!off.log_dir().exists());
    assert!(off.orchestrator.training_log().expect("log").is_empty());
    assert!(off.orchestrator.last_training_error().is_none());
}

#[test]
fn out_of_range_logs_text_only() {
    let temp = TempDir::new().expect("tempdir");
    let harness = build_harness(&temp, true, voiced_pcm(30_001));
    let id = harness.run_id();
    let log = harness.orchestrator.training_log().expect("log");
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].duration_ms, 30_001);
    assert!(!log[0].has_audio);
    assert!(!harness.log_wav(&id).exists());
    assert!(harness.orchestrator.stock_utterance(&id, "テスト").is_err());
}

#[test]
fn expired_entries_and_audio_are_pruned() {
    let temp = TempDir::new().expect("tempdir");
    let harness = default_harness(&temp, true);
    let old = harness.run_id();
    let old_stocked = {
        harness.clock.advance_ms(1);
        harness.run_id()
    };
    harness
        .orchestrator
        .stock_utterance(&old_stocked, "ストック")
        .expect("stock");

    harness.clock.advance_ms(LOG_RETENTION_MS);
    // `old` is now 24 h + 1 ms old; `old_stocked` is exactly 24 h old and stays.
    let newer = harness.run_id();
    let ids: Vec<String> = harness
        .orchestrator
        .training_log()
        .expect("log")
        .into_iter()
        .map(|e| e.id)
        .collect();
    assert_eq!(ids, vec![newer.clone(), old_stocked.clone()]);
    assert!(!harness.log_wav(&old).exists());
    assert!(harness.log_wav(&old_stocked).exists());

    harness.clock.advance_ms(1);
    let ids: Vec<String> = harness
        .orchestrator
        .training_log()
        .expect("log")
        .into_iter()
        .map(|e| e.id)
        .collect();
    assert_eq!(ids, vec![newer.clone()]);
    assert!(!harness.log_wav(&old_stocked).exists());
    assert!(harness.log_wav(&newer).exists());
    assert!(harness.stock_wav(&old_stocked).exists());
    assert_eq!(
        harness.orchestrator.training_stock().expect("stock").len(),
        1
    );
}

#[test]
fn startup_prunes_or_clears_log() {
    let temp = TempDir::new().expect("tempdir");
    let on = default_harness(&temp, true);
    on.orchestrator.run_training_startup_maintenance();
    assert!(on.orchestrator.last_training_error().is_none());
    assert!(!on.log_dir().exists());

    let old = on.run_id();
    on.clock.advance_ms(LOG_RETENTION_MS);
    let kept = on.run_id();
    on.clock.advance_ms(1);
    // Startup pruning reads the files directly, not via `training_log`.
    on.orchestrator.run_training_startup_maintenance();
    let raw = std::fs::read_to_string(on.log_dir().join("log.json")).expect("log.json");
    assert!(!raw.contains(&old));
    assert!(raw.contains(&kept));
    assert!(!on.log_wav(&old).exists());
    assert!(on.log_wav(&kept).exists());
    assert!(on.orchestrator.last_training_error().is_none());
    drop(on);

    let off = default_harness(&temp, false);
    off.orchestrator.run_training_startup_maintenance();
    assert!(off.orchestrator.last_training_error().is_none());
    assert_eq!(
        std::fs::read_to_string(off.log_dir().join("log.json")).expect("log.json"),
        "[]\n"
    );
    assert!(!off.log_wav(&kept).exists());

    let temp_empty = TempDir::new().expect("tempdir");
    let empty = default_harness(&temp_empty, false);
    empty.orchestrator.run_training_startup_maintenance();
    assert!(empty.orchestrator.last_training_error().is_none());
    assert!(!empty.log_dir().exists());
}

#[test]
fn stock_update_delete_and_rejections() {
    let temp = TempDir::new().expect("tempdir");
    let base = temp.path().join("data");
    std::fs::create_dir(&base).expect("base");
    let store = TrainingStore::new(&base);
    let samples = voiced_pcm(500);
    store
        .append_log(log_entry("short", 199, false), None, START_MS)
        .expect("short");
    store
        .append_log(log_entry("long", 30_001, false), None, START_MS)
        .expect("long");
    store
        .append_log(log_entry("noaudio", 500, false), None, START_MS)
        .expect("noaudio");
    store
        .append_log(log_entry("ok", 500, true), Some(&samples), START_MS)
        .expect("ok");

    for (id, text) in [
        ("short", "テキスト"),
        ("long", "テキスト"),
        ("noaudio", "テキスト"),
        ("missing", "テキスト"),
        ("../x", "テキスト"),
        ("ok", " \n\t "),
    ] {
        assert!(
            store.stock(id, text, "t1").is_err(),
            "{id} must be rejected"
        );
    }
    assert!(!base.join("training_stock").exists(), "nothing written");

    let item = store.stock("ok", "  正しい\n文言 ", "t1").expect("stock");
    assert_eq!(item.transcription, "正しい 文言");
    assert_eq!(item.duration_ms, 500);
    assert_eq!(item.raw_text, "raw ok");
    let stock_wav = base.join("training_stock").join("audio").join("ok.wav");
    let log_wav = base.join("utterance_log").join("audio").join("ok.wav");
    assert_eq!(
        std::fs::read(&stock_wav).expect("stock wav"),
        std::fs::read(&log_wav).expect("log wav")
    );

    // A second stock only updates the text, even after the log audio is gone.
    store.clear_log().expect("clear");
    assert!(!log_wav.exists());
    let again = store.stock("ok", "直した文言", "t2").expect("restock");
    assert_eq!(again.transcription, "直した文言");
    assert_eq!(again.stocked_at, "t1");
    assert_eq!(store.load_stock().expect("stock").len(), 1);

    store.update_transcription("ok", "更新").expect("update");
    assert_eq!(store.load_stock().expect("stock")[0].transcription, "更新");
    assert!(store.update_transcription("ok", "").is_err());
    assert!(store.update_transcription("missing", "x").is_err());
    assert!(store.update_transcription("../x", "x").is_err());
    assert_eq!(store.summary().expect("summary").count, 1);
    assert_eq!(store.summary().expect("summary").total_duration_ms, 500);

    assert!(store.delete("../x").is_err());
    store.delete("ok").expect("delete");
    assert!(store.load_stock().expect("stock").is_empty());
    assert!(!stock_wav.exists());
}

fn stocked_harness(temp: &TempDir, count: usize) -> (Harness, Vec<String>) {
    let harness = default_harness(temp, true);
    let mut ids = Vec::new();
    for n in 0..count {
        let id = harness.run_id();
        harness
            .orchestrator
            .stock_utterance(&id, &format!("文言{n},\"引用\""))
            .expect("stock");
        ids.push(id);
        harness.clock.advance_ms(1_000);
    }
    (harness, ids)
}

#[test]
fn export_writes_dataset_and_marks_exported() {
    let temp = TempDir::new().expect("tempdir");
    let (harness, ids) = stocked_harness(&temp, 2);
    let parent = temp.path().join("out");
    std::fs::create_dir(&parent).expect("parent");

    let result = harness
        .orchestrator
        .export_training_data(&parent, false)
        .expect("export");
    assert_eq!(result.count, 2);
    assert_eq!(result.train_count + result.validation_count, 2);
    assert_eq!(result.total_duration_ms, 1_000);
    assert!(!result.dir.to_string_lossy().starts_with(r"\\?\"));
    let name = result
        .dir
        .file_name()
        .and_then(|n| n.to_str())
        .expect("dir name")
        .to_string();
    assert!(
        name.starts_with("ju-dataset-") && name.ends_with('Z'),
        "{name}"
    );
    let dir = parent.join(&name);

    let csv = std::fs::read_to_string(dir.join("metadata.csv")).expect("csv");
    let lines: Vec<&str> = csv.lines().collect();
    assert_eq!(lines[0], "file_name,transcription,split");
    assert_eq!(lines.len(), 3);
    assert!(lines[1].starts_with(&format!("audio/{}.wav,\"文言0,\"\"引用\"\"\",", ids[0])));
    assert!(!csv.contains('\r'));

    let manifest = std::fs::read_to_string(dir.join("ju_manifest.jsonl")).expect("manifest");
    let rows: Vec<serde_json::Value> = manifest
        .lines()
        .map(|l| serde_json::from_str(l).expect("json line"))
        .collect();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["id"], ids[0].as_str());
    assert_eq!(rows[0]["source"], "ju");
    assert_eq!(rows[0]["file_name"], format!("audio/{}.wav", ids[0]));
    assert_eq!(rows[0]["duration_ms"], 500);
    assert_eq!(rows[0]["ju_version"], env!("CARGO_PKG_VERSION"));

    for id in &ids {
        assert_eq!(
            std::fs::read(dir.join("audio").join(format!("{id}.wav"))).expect("exported wav"),
            std::fs::read(harness.stock_wav(id)).expect("stock wav")
        );
    }
    let stock = harness.orchestrator.training_stock().expect("stock");
    assert!(stock.iter().all(|s| s.exported_at.is_some()));
    assert_eq!(
        harness
            .orchestrator
            .training_summary()
            .expect("summary")
            .unexported_count,
        0
    );
}

#[test]
fn export_only_unexported_and_empty() {
    let temp = TempDir::new().expect("tempdir");
    let parent = temp.path().join("out");
    std::fs::create_dir(&parent).expect("parent");

    let empty = default_harness(&temp, true);
    assert!(empty
        .orchestrator
        .export_training_data(&parent, false)
        .is_err());
    assert_eq!(entry_count(&parent), 0, "no folder for an empty export");
    drop(empty);

    let temp2 = TempDir::new().expect("tempdir");
    let (harness, _) = stocked_harness(&temp2, 1);
    harness
        .orchestrator
        .export_training_data(&parent, true)
        .expect("first export");
    harness.clock.advance_ms(1_000);
    assert!(harness
        .orchestrator
        .export_training_data(&parent, true)
        .is_err());
    assert_eq!(entry_count(&parent), 1);

    let new_id = harness.run_id();
    harness
        .orchestrator
        .stock_utterance(&new_id, "新しい")
        .expect("stock");
    harness.clock.advance_ms(1_000);
    let only_new = harness
        .orchestrator
        .export_training_data(&parent, true)
        .expect("unexported export");
    assert_eq!(only_new.count, 1);
    harness.clock.advance_ms(1_000);
    let all = harness
        .orchestrator
        .export_training_data(&parent, false)
        .expect("full export");
    assert_eq!(all.count, 2);
}

#[test]
fn export_rejects_bad_parent() {
    let temp = TempDir::new().expect("tempdir");
    let (harness, _) = stocked_harness(&temp, 1);
    let missing = temp.path().join("missing");
    assert!(harness
        .orchestrator
        .export_training_data(&missing, false)
        .is_err());
    assert!(!missing.exists());

    let file = temp.path().join("file.txt");
    std::fs::write(&file, b"x").expect("file");
    assert!(harness
        .orchestrator
        .export_training_data(&file, false)
        .is_err());

    let parent = temp.path().join("out");
    std::fs::create_dir(&parent).expect("parent");
    let link = temp.path().join("link");
    #[cfg(windows)]
    let linked = std::os::windows::fs::symlink_dir(&parent, &link).is_ok();
    #[cfg(unix)]
    let linked = std::os::unix::fs::symlink(&parent, &link).is_ok();
    if linked {
        assert!(harness
            .orchestrator
            .export_training_data(&link, false)
            .is_err());
        assert_eq!(entry_count(&parent), 0);
    }

    let traversal = parent.join("..").join("out");
    assert!(harness
        .orchestrator
        .export_training_data(&traversal, false)
        .is_err());

    let first = harness
        .orchestrator
        .export_training_data(&parent, false)
        .expect("export");
    harness
        .orchestrator
        .update_training_transcription(
            &harness.orchestrator.training_stock().expect("s")[0].id,
            "変更",
        )
        .expect("edit");
    // Same clock -> same folder name -> must not overwrite.
    assert!(harness
        .orchestrator
        .export_training_data(&parent, false)
        .is_err());
    assert!(first.dir.join("metadata.csv").exists());
    assert!(harness.orchestrator.training_stock().expect("s")[0]
        .exported_at
        .is_none());
}

#[test]
fn export_after_edit_includes_only_changed() {
    let temp = TempDir::new().expect("tempdir");
    let (harness, ids) = stocked_harness(&temp, 3);
    let parent = temp.path().join("out");
    std::fs::create_dir(&parent).expect("parent");
    harness
        .orchestrator
        .export_training_data(&parent, false)
        .expect("export");

    harness
        .orchestrator
        .update_training_transcription(&ids[1], "直した")
        .expect("edit");
    let unchanged = harness.orchestrator.training_stock().expect("s");
    let same_text = unchanged
        .iter()
        .find(|s| s.id == ids[2])
        .expect("item")
        .transcription
        .clone();
    harness
        .orchestrator
        .update_training_transcription(&ids[2], &same_text)
        .expect("same text");

    harness.clock.advance_ms(1_000);
    let result = harness
        .orchestrator
        .export_training_data(&parent, true)
        .expect("export changed");
    assert_eq!(result.count, 1);
    let csv = std::fs::read_to_string(result.dir.join("metadata.csv")).expect("csv");
    assert!(csv.contains(&format!("audio/{}.wav,直した,", ids[1])));
    assert!(!csv.contains(&ids[0]) && !csv.contains(&ids[2]));
}

#[test]
fn clear_log_keeps_stock() {
    let temp = TempDir::new().expect("tempdir");
    let harness = default_harness(&temp, true);
    let id = harness.run_id();
    harness
        .orchestrator
        .stock_utterance(&id, "残す")
        .expect("stock");
    harness.orchestrator.clear_training_log().expect("clear");
    assert!(harness.orchestrator.training_log().expect("log").is_empty());
    assert!(!harness.log_wav(&id).exists());
    assert!(harness.stock_wav(&id).exists());
    assert_eq!(
        harness.orchestrator.training_stock().expect("stock").len(),
        1
    );

    // keep_log off clears the log (a corrupt one too) but keeps the stock.
    let id2 = harness.run_id();
    std::fs::write(harness.log_dir().join("log.json"), CORRUPT).expect("corrupt");
    let mut config = harness.orchestrator.config();
    config.training.keep_log = false;
    harness
        .orchestrator
        .update_config(config)
        .expect("save config");
    assert!(harness.orchestrator.last_training_error().is_none());
    assert_eq!(
        std::fs::read_to_string(harness.log_dir().join("log.json")).expect("log.json"),
        "[]\n"
    );
    assert!(!harness.log_wav(&id2).exists());
    assert!(harness.stock_wav(&id).exists());
    assert_eq!(
        harness.orchestrator.training_stock().expect("stock").len(),
        1
    );

    harness.run_id();
    assert!(harness.orchestrator.training_log().expect("log").is_empty());
}

#[test]
fn corrupt_files_are_not_overwritten() {
    let temp = TempDir::new().expect("tempdir");
    let harness = default_harness(&temp, true);
    let id = harness.run_id();
    harness
        .orchestrator
        .stock_utterance(&id, "文言")
        .expect("stock");
    let parent = temp.path().join("out");
    std::fs::create_dir(&parent).expect("parent");

    // Corrupt log.json: appends fail before writing any WAV.
    let log_json = harness.log_dir().join("log.json");
    std::fs::write(&log_json, CORRUPT).expect("corrupt log");
    let store = TrainingStore::new(&harness.base);
    let samples = voiced_pcm(500);
    assert!(store
        .append_log(log_entry("fresh", 500, true), Some(&samples), START_MS)
        .is_err());
    assert!(!harness.log_wav("fresh").exists());
    harness.clock.advance_ms(1);
    let outcome = harness.run();
    assert!(matches!(outcome, PipelineRunOutcome::Completed { .. }));
    assert!(harness.orchestrator.last_training_error().is_some());
    assert!(harness.orchestrator.training_log().is_err());
    assert!(harness
        .orchestrator
        .stock_utterance("another", "x")
        .is_err());
    assert_eq!(std::fs::read_to_string(&log_json).expect("log"), CORRUPT);
    assert_eq!(entry_count(&harness.log_dir().join("audio")), 1);

    // Corrupt stock.json: every stock operation fails without touching it.
    std::fs::write(harness.stock_json(), CORRUPT).expect("corrupt stock");
    assert!(harness.orchestrator.stock_utterance(&id, "x").is_err());
    assert!(harness
        .orchestrator
        .update_training_transcription(&id, "x")
        .is_err());
    assert!(harness.orchestrator.delete_training_stock(&id).is_err());
    assert!(harness.orchestrator.training_summary().is_err());
    assert!(harness
        .orchestrator
        .export_training_data(&parent, false)
        .is_err());
    assert_eq!(
        std::fs::read_to_string(harness.stock_json()).expect("stock"),
        CORRUPT
    );
    assert!(harness.stock_wav(&id).exists());
    assert_eq!(entry_count(&parent), 0);
}

#[test]
fn log_failure_does_not_stop_pipeline() {
    let temp = TempDir::new().expect("tempdir");
    let harness = default_harness(&temp, true);
    std::fs::write(harness.log_dir(), b"not a folder").expect("blocker");

    let outcome = harness.run();
    let record = match outcome {
        PipelineRunOutcome::Completed { record, .. } => record,
        other => panic!("expected Completed, got {other:?}"),
    };
    assert!(!harness.os_adapter.sent_shortcuts().is_empty(), "pasted");
    let history = harness.orchestrator.history().expect("history");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].id, record.id);
    assert_eq!(harness.orchestrator.state(), AppState::Idle);
    assert!(harness.orchestrator.last_error().is_none());
    assert!(harness.orchestrator.last_training_error().is_some());
}

#[test]
fn history_failure_still_logs() {
    let temp = TempDir::new().expect("tempdir");
    let harness = default_harness(&temp, true);
    std::fs::create_dir(harness.base.join("history.json")).expect("blocker");

    harness.orchestrator.start_recording().expect("start");
    assert!(harness.orchestrator.stop_recording_and_process().is_err());
    let log = harness.orchestrator.training_log().expect("log");
    assert_eq!(log.len(), 1);
    assert!(harness.log_wav(&log[0].id).exists());
}
