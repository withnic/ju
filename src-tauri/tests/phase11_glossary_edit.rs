//! Phase 11: editing the shared glossary through [`Orchestrator`] with a temporary
//! glossary file, a temporary app-data folder, and a fake clock.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use ju::infra::audio_capture::MockAudioCapture;
use ju::infra::glossary_editor::GLOSSARY_BACKUP_DIR_NAME;
use ju::infra::http_client::MockEndpointClient;
use ju::infra::orchestrator::Orchestrator;
use ju::infra::os_adapter::{ManualDelayScheduler, MockOsAdapter};
use ju::infra::storage::AppStorage;
use ju::infra::translation_engine::MockTranslationEngine;
use ju::infra::whisper_engine::MockWhisperEngine;
use ju_core::features::audio::service::TARGET_SAMPLE_RATE_HZ;
use ju_core::features::glossary::service::parse_glossary_yaml;
use ju_core::features::routing::model::TargetOs;
use ju_core::shared::clock::Clock;
use ju_core::shared::error::JuError;
use tempfile::TempDir;

// 2026-12-16T01:02:03Z
const START_MS: u64 = 1_797_382_923_000;
const ONE_SECOND_MS: u64 = 1_000;

const GLOSSARY: &str = "# 共通辞書\n\nterms:\n  - term: Rust\n    aliases: [\"ラスト\"]\n    context_only: true\n    pin: true\nhex_modes:\n  プログラミング:\n    - Code.exe\n";

struct FakeClock {
    ms: AtomicU64,
}

impl Clock for FakeClock {
    fn now_iso(&self) -> String {
        "2026-12-16T01:02:03Z".to_string()
    }

    fn now_ms(&self) -> u64 {
        self.ms.load(Ordering::SeqCst)
    }
}

struct Harness {
    _temp: TempDir,
    glossary_path: PathBuf,
    backup_dir: PathBuf,
    orchestrator: Orchestrator,
    clock: Arc<FakeClock>,
}

fn build_with(contents: Option<&str>, configured: impl FnOnce(&Path) -> String) -> Harness {
    let temp = TempDir::new().expect("tempdir");
    let base = temp.path().join("appdata");
    let storage = AppStorage::new(&base).expect("storage");
    let dict_dir = temp.path().join("dict");
    std::fs::create_dir_all(&dict_dir).expect("dict dir");
    let glossary_path = dict_dir.join("voice-glossary.yaml");
    if let Some(text) = contents {
        std::fs::write(&glossary_path, text).expect("glossary");
    }
    let mut config = storage.load_or_init_config().expect("config");
    config.glossary_path = configured(&glossary_path);
    let initial = contents
        .and_then(|text| parse_glossary_yaml(text).ok())
        .unwrap_or_default();
    let backup_dir = storage.base_dir().join(GLOSSARY_BACKUP_DIR_NAME);
    let clock = Arc::new(FakeClock {
        ms: AtomicU64::new(START_MS),
    });
    let orchestrator = Orchestrator::new(
        storage,
        config,
        initial,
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
        clock.clone(),
        None,
    )
    .expect("orchestrator");
    Harness {
        _temp: temp,
        glossary_path,
        backup_dir,
        orchestrator,
        clock,
    }
}

fn build(contents: &str) -> Harness {
    build_with(Some(contents), |path| path.to_string_lossy().into_owned())
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).expect("read")
}

fn backup_names(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    names.sort();
    names
}

fn assert_validation(err: JuError, needle: &str) {
    match err {
        JuError::ValidationError(msg) => assert!(msg.contains(needle), "{msg}"),
        other => panic!("expected ValidationError containing {needle}, got {other:?}"),
    }
}

#[test]
fn add_term_updates_file_and_glossary() {
    let h = build(GLOSSARY);
    let out = h
        .orchestrator
        .add_glossary_term("Zed", &strings(&["ゼッド"]), false, "エディタ: #1")
        .expect("add");
    assert!(!out.merged_into_existing);

    let text = read(&h.glossary_path);
    assert!(text.starts_with("# 共通辞書\n\nterms:\n"), "{text}");
    assert!(text.contains("pin: true"));
    assert!(!text.contains('\r'));
    let from_file = parse_glossary_yaml(&text).expect("parse");
    assert_eq!(h.orchestrator.glossary(), from_file);
    let zed = from_file
        .terms
        .iter()
        .find(|t| t.term == "Zed")
        .expect("zed");
    assert_eq!(zed.note.as_deref(), Some("エディタ: #1"));

    let merged = h
        .orchestrator
        .add_glossary_term("Rust", &strings(&["らすと"]), true, "")
        .expect("merge");
    assert!(merged.merged_into_existing);
    assert_eq!(
        h.orchestrator.glossary().terms[0].aliases,
        strings(&["ラスト", "らすと"])
    );

    let collisions = h
        .orchestrator
        .check_alias_collisions("Other", &strings(&["ゼッ"]))
        .expect("collisions");
    assert_eq!(collisions, vec![("Zed".to_string(), "ゼッド".to_string())]);

    let names = backup_names(&h.backup_dir);
    assert_eq!(
        names,
        strings(&[
            "voice-glossary-20261216-010203Z-1.yaml",
            "voice-glossary-20261216-010203Z.yaml",
        ])
    );
    assert_eq!(
        read(&h.backup_dir.join("voice-glossary-20261216-010203Z.yaml")),
        GLOSSARY
    );
    assert_eq!(h.orchestrator.last_glossary_error(), None);

    let rejected = h
        .orchestrator
        .add_glossary_term("Other", &strings(&["ゼッド"]), false, "")
        .expect_err("alias owned by another term");
    assert_validation(rejected, "『Zed』");
    let summary = h.orchestrator.last_glossary_error().expect("recorded");
    assert!(
        !summary.contains("Zed") && !summary.contains("ゼッド"),
        "{summary}"
    );
}

#[test]
fn mode_edit_updates_file() {
    let h = build(GLOSSARY);
    h.orchestrator.add_glossary_mode("チャット").expect("mode");
    let out = h
        .orchestrator
        .add_app_to_mode("チャット", "code.exe")
        .expect("app");
    assert_eq!(out.warnings.len(), 1);
    h.orchestrator
        .add_app_to_mode("チャット", "Slack.exe")
        .expect("app");
    let glossary = parse_glossary_yaml(&read(&h.glossary_path)).expect("parse");
    assert_eq!(
        glossary.app_modes["チャット"],
        strings(&["code.exe", "Slack.exe"])
    );
    assert_eq!(h.orchestrator.glossary(), glossary);
    assert!(read(&h.glossary_path).contains("hex_modes:"));

    h.orchestrator
        .remove_app_from_mode("チャット", "CODE.EXE")
        .expect("remove app");
    assert_eq!(
        h.orchestrator.glossary().app_modes["チャット"],
        strings(&["Slack.exe"])
    );
    h.orchestrator
        .remove_glossary_mode("チャット")
        .expect("remove mode");
    assert!(!h.orchestrator.glossary().app_modes.contains_key("チャット"));

    h.orchestrator
        .remove_glossary_alias("Rust", "ラスト")
        .expect("remove alias");
    assert!(h.orchestrator.glossary().terms[0].aliases.is_empty());
    h.orchestrator
        .remove_glossary_term("Rust")
        .expect("remove term");
    assert!(h.orchestrator.glossary().terms.is_empty());
    assert_eq!(
        parse_glossary_yaml(&read(&h.glossary_path)).expect("parse"),
        h.orchestrator.glossary()
    );
}

#[test]
fn backups_keep_latest_three() {
    let h = build(GLOSSARY);
    std::fs::create_dir_all(&h.backup_dir).expect("backup dir");
    std::fs::write(h.backup_dir.join("notes.txt"), "keep").expect("notes");
    std::fs::write(h.backup_dir.join("voice-glossary-old.yaml"), "keep").expect("odd");

    let mut before_last = String::new();
    for i in 0..5 {
        if i == 4 {
            h.clock.ms.fetch_add(ONE_SECOND_MS, Ordering::SeqCst);
            before_last = read(&h.glossary_path);
        }
        h.orchestrator
            .add_glossary_term("Rust", &[format!("らすと{i}")], true, "")
            .expect("add");
    }

    assert_eq!(
        backup_names(&h.backup_dir),
        strings(&[
            "notes.txt",
            "voice-glossary-20261216-010203Z-2.yaml",
            "voice-glossary-20261216-010203Z-3.yaml",
            "voice-glossary-20261216-010204Z.yaml",
            "voice-glossary-old.yaml",
        ])
    );
    assert_eq!(
        read(&h.backup_dir.join("voice-glossary-20261216-010204Z.yaml")),
        before_last
    );
}

#[test]
fn concurrent_change_aborts_save() {
    let h = build(GLOSSARY);
    let changed = "terms:\n  - term: 他のツール\n    aliases: [たのつーる]\n";
    h.orchestrator
        .glossary_editor()
        .set_before_recheck_hook(Some(Box::new(move |path: &Path| {
            std::fs::write(path, changed).expect("concurrent write");
        })));
    let before = h.orchestrator.glossary();

    let err = h
        .orchestrator
        .add_glossary_term("Zed", &strings(&["ゼッド"]), false, "")
        .expect_err("must abort");
    assert_validation(err, "ほかで更新されました");
    assert_eq!(read(&h.glossary_path), changed);
    assert!(backup_names(&h.backup_dir).is_empty());
    assert_eq!(h.orchestrator.glossary(), before);
    assert!(h.orchestrator.last_glossary_error().is_some());
}

#[test]
fn rejects_unset_missing_symlink_and_broken_yaml() {
    let unset = build_with(Some(GLOSSARY), |_| String::new());
    let err = unset
        .orchestrator
        .add_glossary_mode("X")
        .expect_err("unset");
    assert_validation(err, "辞書ファイルを設定してください");
    assert_eq!(read(&unset.glossary_path), GLOSSARY);

    let missing = build_with(None, |path| path.to_string_lossy().into_owned());
    assert!(matches!(
        missing.orchestrator.add_glossary_mode("X"),
        Err(JuError::ValidationError(_))
    ));
    assert!(!missing.glossary_path.exists());

    let broken_text = "terms:\n  - term: [unclosed\n";
    let broken = build(broken_text);
    assert!(matches!(
        broken.orchestrator.add_glossary_mode("X"),
        Err(JuError::GlossaryParseError(_))
    ));
    assert_eq!(read(&broken.glossary_path), broken_text);
    assert!(backup_names(&broken.backup_dir).is_empty());

    let link_holder = build(GLOSSARY);
    let link = link_holder.glossary_path.with_file_name("link.yaml");
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_file(&link_holder.glossary_path, &link).is_ok();
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(&link_holder.glossary_path, &link).is_ok();
    if made {
        let linked = build_with(Some(GLOSSARY), |_| link.to_string_lossy().into_owned());
        let err = linked
            .orchestrator
            .add_glossary_mode("X")
            .expect_err("symlink");
        assert_validation(err, "symbolic link");
        assert_eq!(read(&link_holder.glossary_path), GLOSSARY);
        assert!(backup_names(&linked.backup_dir).is_empty());
    }
}
