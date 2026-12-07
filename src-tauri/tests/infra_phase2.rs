use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::sync::{mpsc, Arc};
use std::time::Duration;

use ju::infra::audio_capture::{
    downmix_to_mono, resample_to_16khz, AudioCapture, AudioDeviceInfo, MockAudioCapture,
};
use ju::infra::glossary_watcher::{
    DebounceScheduler, GlossaryReloadEvent, GlossaryWatcher, ImmediateDebounceScheduler,
    ThreadedDebounceScheduler,
};
use ju::infra::storage::{
    atomic_write_bytes, validate_existing_file_path, validate_existing_file_within_base,
    AppStorage, CONFIG_FILE_NAME, HISTORY_FILE_NAME,
};
use ju::infra::whisper_engine::{
    ComputeBackend, MockWhisperEngine, WhisperEngine, WhisperRsEngine,
};
use ju_core::features::audio::service::{analyze_pcm, TARGET_SAMPLE_RATE_HZ};
use ju_core::features::config::model::{
    AppConfig, LanguageOutputMode, ModeBehavior, TranscriptionRecord,
};
use ju_core::features::config::service::MAX_HISTORY_RECORDS;
use ju_core::features::pipeline::model::PipelineInput;
use ju_core::features::pipeline::service::run_pipeline;
use ju_core::shared::clock::{Clock, FixedClock};
use ju_core::shared::error::JuError;
use tempfile::TempDir;

fn try_create_file_symlink(original: &Path, link: &Path) -> bool {
    #[cfg(windows)]
    let res = std::os::windows::fs::symlink_file(original, link);
    #[cfg(unix)]
    let res = std::os::unix::fs::symlink(original, link);

    match res {
        Ok(()) => true,
        Err(err)
            if err.kind() == ErrorKind::PermissionDenied || err.raw_os_error() == Some(1314) =>
        {
            false
        }
        Err(err) => panic!("unexpected symlink_file error: {err}"),
    }
}

fn try_create_dir_symlink(original: &Path, link: &Path) -> bool {
    #[cfg(windows)]
    let res = std::os::windows::fs::symlink_dir(original, link);
    #[cfg(unix)]
    let res = std::os::unix::fs::symlink(original, link);

    match res {
        Ok(()) => true,
        Err(err)
            if err.kind() == ErrorKind::PermissionDenied || err.raw_os_error() == Some(1314) =>
        {
            false
        }
        Err(err) => panic!("unexpected symlink_dir error: {err}"),
    }
}

fn sample_record(idx: usize) -> TranscriptionRecord {
    let clock = FixedClock::new(
        format!("2026-12-07T00:00:{idx:02}Z"),
        1_796_601_600_000 + idx as u64,
    );
    let analysis = analyze_pcm(&vec![0.1_f32; 8_000], TARGET_SAMPLE_RATE_HZ, 250, 0.01);
    TranscriptionRecord {
        id: format!("id-{idx}"),
        timestamp: clock.now_iso(),
        active_app: "Code.exe".to_string(),
        matched_mode: Some("プログラミング".to_string()),
        raw_text: format!("raw-{idx}"),
        translated_text: Some(format!("en-{idx}")),
        final_text: format!("final-{idx}"),
        audio: analysis.metadata,
    }
}

#[test]
fn security_rejects_traversal_missing_paths_and_symlinks() {
    let dir = TempDir::new().expect("temp dir");
    let storage = AppStorage::new(dir.path()).expect("storage init");

    // Traversal and invalid lexical paths
    for bad in [
        "",
        "   ",
        "../secret.gguf",
        r"models\..\secret.gguf",
        r"C:..\secret.gguf",
        "model\0.gguf",
    ] {
        assert!(
            matches!(
                validate_existing_file_path(bad, "model_path"),
                Err(JuError::ValidationError(_))
            ),
            "expected '{bad}' to be rejected"
        );
    }

    // Non-existent file and directory targets
    let missing = dir.path().join("does-not-exist.gguf");
    assert!(matches!(
        validate_existing_file_path(missing.to_str().unwrap(), "model_path"),
        Err(JuError::ValidationError(_))
    ));
    assert!(matches!(
        validate_existing_file_path(dir.path().to_str().unwrap(), "model_path"),
        Err(JuError::ValidationError(_))
    ));

    // Outside file and symlink escape checks
    let outside_dir = TempDir::new().expect("outside temp dir");
    let outside_file = outside_dir.path().join("outside.txt");
    fs::write(&outside_file, "secret").expect("write outside file");

    assert!(matches!(
        validate_existing_file_within_base(
            storage.base_dir(),
            outside_file.to_str().unwrap(),
            "config_path",
        ),
        Err(JuError::ValidationError(_))
    ));

    // Direct symlink target for config.json must be rejected on save/load
    let symlink_config = dir.path().join(CONFIG_FILE_NAME);
    if try_create_file_symlink(&outside_file, &symlink_config) {
        assert!(matches!(
            validate_existing_file_path(symlink_config.to_str().unwrap(), "glossary_path"),
            Err(JuError::ValidationError(_))
        ));
        assert!(matches!(
            storage.load_or_init_config(),
            Err(JuError::ValidationError(_))
        ));
        assert!(matches!(
            storage.save_config(&AppConfig::default()),
            Err(JuError::ValidationError(_))
        ));
        fs::remove_file(&symlink_config).expect("remove symlink");
    }

    // Symlinked directory escaping base_dir must be rejected for atomic writes
    let symlink_subdir = dir.path().join("escaped_dir");
    if try_create_dir_symlink(outside_dir.path(), &symlink_subdir) {
        let escaped_target = Path::new("escaped_dir").join("evil.json");
        assert!(matches!(
            atomic_write_bytes(storage.base_dir(), &escaped_target, b"{}"),
            Err(JuError::ValidationError(_))
        ));
    }
}

#[test]
fn persistence_initializes_default_config_and_atomically_saves_history_ring_buffer() {
    let dir = TempDir::new().expect("temp dir");
    let storage = AppStorage::new(dir.path()).expect("storage init");

    // First load creates config.json with AppConfig::default()
    let config_path = storage.base_dir().join(CONFIG_FILE_NAME);
    assert!(!config_path.exists());

    let initialized = storage
        .load_or_init_config()
        .expect("should initialize default config");
    assert_eq!(initialized, AppConfig::default());
    assert!(config_path.exists());

    // Overwrite config cleanly
    let updated_config = AppConfig {
        hotkey: "Ctrl+Shift+J".to_string(),
        min_duration_ms: 400,
        ..AppConfig::default()
    };
    storage
        .save_config(&updated_config)
        .expect("save updated config");
    let reloaded_config = storage.load_or_init_config().expect("reload config");
    assert_eq!(reloaded_config, updated_config);

    // Initially empty history
    assert!(storage.load_history().expect("empty history").is_empty());

    // Append 22 records; newest-first ring buffer retains 20
    for idx in 1..=22 {
        let list = storage
            .append_history(sample_record(idx))
            .expect("append history");
        assert!(list.len() <= MAX_HISTORY_RECORDS);
    }

    let persisted_history = storage.load_history().expect("load history");
    assert_eq!(persisted_history.len(), MAX_HISTORY_RECORDS);
    assert_eq!(persisted_history[0].id, "id-22");
    assert_eq!(persisted_history[19].id, "id-3");
    assert!(storage.base_dir().join(HISTORY_FILE_NAME).exists());

    // Ensure no leftover .tmp.* files remain in base_dir
    for entry in fs::read_dir(storage.base_dir()).expect("read dir") {
        let name = entry.expect("dir entry").file_name();
        let name_str = name.to_string_lossy();
        assert!(
            !name_str.contains(".tmp."),
            "unexpected leftover temporary file: {name_str}"
        );
    }
}

#[test]
fn glossary_watcher_reloads_updates_and_preserves_valid_glossary_on_invalid_yaml() {
    let dir = TempDir::new().expect("temp dir");
    let glossary_path = dir.path().join("voice-glossary.yaml");
    let initial_yaml = r#"
app_modes:
  プログラミング:
    - Code.exe
terms:
  - term: "ju"
    aliases: ["じゅ"]
    alias_modes:
      じゅ: global
"#;
    fs::write(&glossary_path, initial_yaml).expect("write initial glossary");

    let (tx, rx) = mpsc::channel::<GlossaryReloadEvent>();
    let scheduler = Arc::new(ImmediateDebounceScheduler);
    let watcher = GlossaryWatcher::start(
        glossary_path.to_str().unwrap(),
        Duration::from_millis(0),
        scheduler,
        move |event| {
            let _ = tx.send(event);
        },
    )
    .expect("start glossary watcher");

    assert_eq!(watcher.current_glossary().terms.len(), 1);
    assert_eq!(watcher.current_glossary().terms[0].term, "ju");

    // Write updated valid YAML via atomic rename in the watched parent directory
    let updated_yaml = r#"
app_modes:
  プログラミング:
    - Code.exe
terms:
  - term: "ju"
    aliases: ["じゅ"]
  - term: "Rust"
    aliases: ["らすと"]
"#;
    atomic_write_bytes(
        dir.path(),
        Path::new("voice-glossary.yaml"),
        updated_yaml.as_bytes(),
    )
    .expect("atomically update glossary");

    let mut reloaded_ok = false;
    for _ in 0..8 {
        match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(GlossaryReloadEvent::Reloaded(glossary)) if glossary.terms.len() == 2 => {
                reloaded_ok = true;
                break;
            }
            Ok(_) => continue,
            Err(err) => panic!("timed out waiting for glossary reload event: {err}"),
        }
    }
    assert!(
        reloaded_ok,
        "expected updated glossary with 2 terms to reload"
    );
    assert_eq!(watcher.current_glossary().terms.len(), 2);

    // Drain any duplicate OS events before testing invalid YAML
    while rx.try_recv().is_ok() {}

    // Write broken YAML and ensure existing valid glossary stays intact
    let broken_yaml = "terms:\n  - term: [unclosed";
    atomic_write_bytes(
        dir.path(),
        Path::new("voice-glossary.yaml"),
        broken_yaml.as_bytes(),
    )
    .expect("atomically write broken glossary");

    let mut saw_error = false;
    for _ in 0..8 {
        match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(GlossaryReloadEvent::Error(JuError::GlossaryParseError(_))) => {
                saw_error = true;
                break;
            }
            Ok(_) => continue,
            Err(err) => panic!("timed out waiting for glossary parse error event: {err}"),
        }
    }
    assert!(saw_error, "expected GlossaryParseError event");
    assert_eq!(watcher.current_glossary().terms.len(), 2);
    assert_eq!(watcher.current_glossary().terms[1].term, "Rust");
}

#[test]
fn threaded_debounce_scheduler_coalesces_rapid_events() {
    let scheduler = ThreadedDebounceScheduler::new();
    let (tx, rx) = mpsc::channel::<u32>();

    let tx1 = tx.clone();
    scheduler.schedule(
        Duration::from_millis(5),
        Box::new(move || {
            let _ = tx1.send(1);
        }),
    );
    scheduler.schedule(
        Duration::from_millis(5),
        Box::new(move || {
            let _ = tx.send(2);
        }),
    );

    let winner = rx
        .recv_timeout(Duration::from_secs(2))
        .expect("coalesced task should run");
    assert_eq!(winner, 2);
    assert!(rx.try_recv().is_err());
}

#[test]
fn audio_downmix_and_resample_produce_valid_16khz_mono_pcm() {
    // Stereo interleaved: L = 0.4, R = 0.2 -> mono = 0.3
    let stereo = vec![0.4_f32, 0.2_f32, -0.4_f32, -0.2_f32];
    let mono = downmix_to_mono(&stereo, 2);
    assert_eq!(mono.len(), 2);
    assert!((mono[0] - 0.3).abs() < 1e-6);
    assert!((mono[1] + 0.3).abs() < 1e-6);

    // 16kHz passthrough
    let passthrough = vec![0.25_f32; 1600];
    assert_eq!(
        resample_to_16khz(&passthrough, 16_000).expect("16kHz passthrough"),
        passthrough
    );

    // 48kHz -> 16kHz (0.5s -> ~8000 samples)
    let wave_48k: Vec<f32> = (0..24_000)
        .map(|i| if (i / 12) % 2 == 0 { 0.2 } else { -0.2 })
        .collect();
    let resampled_48 = resample_to_16khz(&wave_48k, 48_000).expect("48kHz resample");
    assert!(
        (7_800..=8_200).contains(&resampled_48.len()),
        "unexpected resampled 48kHz->16kHz length: {}",
        resampled_48.len()
    );
    let analysis = analyze_pcm(&resampled_48, TARGET_SAMPLE_RATE_HZ, 250, 0.01);
    assert_eq!(analysis.skip_reason, None);

    // 44.1kHz short buffer (< chunk_size = 1024)
    let short_44k = vec![0.15_f32; 500];
    let resampled_short = resample_to_16khz(&short_44k, 44_100).expect("short 44.1kHz resample");
    assert!(!resampled_short.is_empty());
}

#[test]
fn mock_audio_whisper_pipeline_and_storage_work_end_to_end() {
    let dir = TempDir::new().expect("temp dir");
    let storage = AppStorage::new(dir.path()).expect("storage");
    let model_path = dir.path().join("custom.gguf");
    fs::write(&model_path, b"GGUF_PLACEHOLDER").expect("write dummy gguf");

    let glossary_path = dir.path().join("voice-glossary.yaml");
    fs::write(
        &glossary_path,
        r#"
app_modes:
  日英モード:
    - Code.exe
terms:
  - term: "ju"
    aliases: ["じゅ"]
    alias_modes:
      じゅ: global
"#,
    )
    .expect("write glossary");

    let config = AppConfig {
        model_path: model_path.to_str().unwrap().to_string(),
        glossary_path: glossary_path.to_str().unwrap().to_string(),
        mode_behaviors: vec![ModeBehavior {
            mode_name: "日英モード".to_string(),
            initial_prompt: Some("Rust ju Whisper".to_string()),
            language_output: LanguageOutputMode::BilingualJaEn,
            bilingual_template: "{ja} / {en}".to_string(),
            strip_trailing_period: true,
            ..ModeBehavior::default()
        }],
        ..AppConfig::default()
    };
    storage.save_config(&config).expect("save config");

    // 48kHz audio captured via MockAudioCapture -> normalized to 16kHz
    let wave_48k: Vec<f32> = (0..24_000)
        .map(|i| if (i / 10) % 2 == 0 { 0.25 } else { -0.25 })
        .collect();
    let mut audio = MockAudioCapture::new(
        vec![AudioDeviceInfo {
            name: "Studio Mic".to_string(),
            is_default: true,
        }],
        wave_48k,
        48_000,
    );
    assert_eq!(audio.list_input_devices().expect("devices").len(), 1);
    audio
        .start_recording(Some("Studio Mic"))
        .expect("start recording");
    assert!(audio.is_recording());
    assert_eq!(audio.last_selected_device(), Some("Studio Mic"));

    let recorded = audio.stop_recording().expect("stop recording");
    assert!(!audio.is_recording());
    assert_eq!(recorded.sample_rate_hz, TARGET_SAMPLE_RATE_HZ);

    let audio_analysis = analyze_pcm(
        &recorded.samples,
        recorded.sample_rate_hz,
        config.min_duration_ms,
        config.silence_rms_threshold,
    );
    assert_eq!(audio_analysis.skip_reason, None);

    // Whisper engine load, reload, transcribe (translate=false) and translate (translate=true)
    let mut whisper = MockWhisperEngine::new("えーと、じゅを起動します。", "Launch ju.");
    assert!(matches!(
        whisper.load_model("../bad.gguf"),
        Err(JuError::ValidationError(_))
    ));
    let backend = whisper
        .load_model(&config.model_path)
        .expect("load mock model");
    assert_eq!(backend, ComputeBackend::Mock);
    assert_eq!(whisper.active_backend(), Some(ComputeBackend::Mock));
    assert!(whisper.loaded_model_path().is_some());
    assert_eq!(
        whisper.reload_model().expect("reload"),
        ComputeBackend::Mock
    );
    assert_eq!(whisper.reload_count(), 1);

    let ja_out = whisper
        .transcribe(&recorded.samples, Some("Rust ju Whisper"))
        .expect("transcribe");
    let en_out = whisper
        .translate_to_english(&recorded.samples, Some("Rust ju Whisper"))
        .expect("translate");

    let requests = whisper.recorded_requests();
    assert_eq!(requests.len(), 2);
    assert!(!requests[0].translate);
    assert!(requests[1].translate);
    assert_eq!(
        requests[0].initial_prompt.as_deref(),
        Some("Rust ju Whisper")
    );

    // Load glossary and run Core post-processing pipeline
    let watcher = GlossaryWatcher::start(
        &config.glossary_path,
        Duration::from_millis(0),
        Arc::new(ImmediateDebounceScheduler),
        |_| {},
    )
    .expect("load glossary");

    let pipeline_out = run_pipeline(
        &PipelineInput {
            active_app: "Code.exe".to_string(),
            raw_text: ja_out.text.clone(),
            translated_text: Some(en_out.text.clone()),
        },
        &config,
        &watcher.current_glossary(),
    );
    assert_eq!(pipeline_out.skip_reason, None);
    assert_eq!(pipeline_out.final_text, "juを起動します / Launch ju.");

    let clock = FixedClock::new("2026-12-07T12:00:00Z", 1_796_644_800_000);
    let history = storage
        .append_history(TranscriptionRecord {
            id: "rec-e2e".to_string(),
            timestamp: clock.now_iso(),
            active_app: "Code.exe".to_string(),
            matched_mode: pipeline_out.matched_mode,
            raw_text: ja_out.text,
            translated_text: Some(en_out.text),
            final_text: pipeline_out.final_text,
            audio: audio_analysis.metadata,
        })
        .expect("persist history");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].final_text, "juを起動します / Launch ju.");

    // Real WhisperRsEngine validates path even when real-whisper feature is off
    let mut real_engine = WhisperRsEngine::new();
    assert!(matches!(
        real_engine.load_model("../bad.gguf"),
        Err(JuError::ValidationError(_))
    ));
    assert!(matches!(
        real_engine.load_model(&config.model_path),
        Err(JuError::InferenceError(_))
    ));
}

#[test]
#[ignore = "requires physical microphone and GGUF model"]
fn hardware_audio_and_whisper_smoke_test() {
    let capture = ju::infra::audio_capture::CpalAudioCapture::new();
    let _devices = capture
        .list_input_devices()
        .expect("enumerate live input devices");
}
