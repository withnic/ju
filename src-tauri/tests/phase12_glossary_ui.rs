//! Phase 12: app candidates and the glossary commands through [`AppController`], with a
//! temporary glossary file, a temporary app-data folder, and a mock OS adapter.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use ju::infra::audio_capture::MockAudioCapture;
use ju::infra::http_client::MockEndpointClient;
use ju::infra::orchestrator::{Orchestrator, MAX_RECENT_APPS};
use ju::infra::os_adapter::{ManualDelayScheduler, MockOsAdapter};
use ju::infra::storage::AppStorage;
use ju::infra::translation_engine::MockTranslationEngine;
use ju::infra::whisper_engine::MockWhisperEngine;
use ju::presentation::commands::{AppController, ModeAppView};
use ju_core::features::audio::service::TARGET_SAMPLE_RATE_HZ;
use ju_core::features::glossary::service::parse_glossary_yaml;
use ju_core::features::routing::model::TargetOs;
use ju_core::shared::clock::FixedClock;
use tempfile::TempDir;

const GLOSSARY: &str = "# 共通辞書\nterms:\n  - term: bare\n    aliases: [\"Bear\"]\n  - term: bare\n    aliases: [\"ベア\"]\n    context_only: true\n  - term: Rust\n    aliases: [\"ラスト\"]\n    context_only: true\nhex_modes:\n  プログラミング:\n    - Code.exe\n    - Visual Studio Code\n";

struct Harness {
    _temp: TempDir,
    glossary_path: PathBuf,
    os: Arc<MockOsAdapter>,
    orchestrator: Arc<Orchestrator>,
    controller: AppController,
}

fn build() -> Harness {
    let temp = TempDir::new().expect("tempdir");
    let storage = AppStorage::new(temp.path().join("appdata")).expect("storage");
    let dict_dir = temp.path().join("dict");
    std::fs::create_dir_all(&dict_dir).expect("dict dir");
    let glossary_path = dict_dir.join("voice-glossary.yaml");
    std::fs::write(&glossary_path, GLOSSARY).expect("glossary");
    let mut config = storage.load_or_init_config().expect("config");
    config.glossary_path = glossary_path.to_string_lossy().into_owned();
    let os = Arc::new(MockOsAdapter::new(TargetOs::Windows, "Code.exe"));
    let orchestrator = Arc::new(
        Orchestrator::new(
            storage,
            config,
            parse_glossary_yaml(GLOSSARY).expect("parse"),
            Arc::new(Mutex::new(MockAudioCapture::new(
                Vec::new(),
                Vec::new(),
                TARGET_SAMPLE_RATE_HZ,
            ))),
            Arc::new(Mutex::new(MockWhisperEngine::new("", "test"))),
            Arc::new(Mutex::new(MockTranslationEngine::new("test"))),
            os.clone(),
            Arc::new(MockEndpointClient::new()),
            Arc::new(ManualDelayScheduler::new()),
            Arc::new(FixedClock::new("2026-12-16T01:02:03Z", 1_797_382_923_000)),
            None,
        )
        .expect("orchestrator"),
    );
    let controller = AppController::new(
        Arc::clone(&orchestrator),
        PathBuf::from(r"C:\Program Files\ju\ju.exe"),
        vec![temp.path().to_string_lossy().into_owned()],
    );
    Harness {
        _temp: temp,
        glossary_path,
        os,
        orchestrator,
        controller,
    }
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

impl Harness {
    fn record_with(&self, app: &str) {
        self.os.set_active_app(app);
        self.orchestrator.start_recording().expect("start");
        let _ = self.orchestrator.stop_recording_and_process();
        self.orchestrator.clear_error();
    }

    fn file(&self) -> String {
        std::fs::read_to_string(&self.glossary_path).expect("read")
    }
}

#[test]
fn app_candidates_recent_and_windows() {
    let h = build();
    for i in 0..=MAX_RECENT_APPS {
        h.record_with(&format!("app{i}.exe"));
    }
    h.record_with("app5.exe");
    h.record_with("APP7.EXE");
    h.record_with("");

    h.os.set_window_apps(strings(&["Code.exe", "WindowsTerminal.exe"]));
    let candidates = h.controller.get_app_candidates();
    assert_eq!(candidates.recent.len(), MAX_RECENT_APPS);
    assert_eq!(candidates.recent[0], "APP7.EXE");
    assert_eq!(candidates.recent[1], "app5.exe");
    assert_eq!(candidates.recent[2], "app20.exe");
    assert!(!candidates.recent.iter().any(|a| a == "app0.exe"));
    assert!(!candidates.recent.iter().any(|a| a == "app7.exe"));
    assert_eq!(
        candidates
            .recent
            .iter()
            .filter(|a| *a == "app5.exe")
            .count(),
        1
    );
    assert!(!candidates.recent.iter().any(|a| a.is_empty()));
    assert_eq!(
        candidates.windows,
        strings(&["Code.exe", "WindowsTerminal.exe"])
    );
    assert_eq!(h.orchestrator.recent_apps(), candidates.recent);
}

#[test]
fn glossary_commands_roundtrip() {
    let h = build();
    let c = &h.controller;

    let terms = c.list_glossary_terms();
    assert_eq!(terms.len(), 3);
    assert_eq!(terms[0].term, "bare");
    assert_eq!(terms[1].term, "bare");
    assert!(terms[1].context_only && !terms[0].context_only);

    // Notices: new alias "ラス" overlaps Rust's alias "ラスト".
    let notices = c
        .check_glossary_aliases("SecretWord", &strings(&["ラス"]))
        .expect("check");
    assert_eq!(notices.len(), 1);
    assert!(notices[0].contains("ラスト") && notices[0].contains("Rust"));
    assert!(c
        .check_glossary_aliases("SecretWord", &strings(&[" "]))
        .expect("blank")
        .is_empty());

    let added = c
        .add_glossary_term(
            "SecretWord",
            &strings(&["シークレットワード"]),
            false,
            "メモ",
        )
        .expect("add");
    assert!(!added.merged_into_existing);
    let merged = c
        .add_glossary_term("Rust", &strings(&["ラストレ"]), true, "")
        .expect("merge");
    assert!(merged.merged_into_existing);
    let terms = c.list_glossary_terms();
    assert!(terms
        .iter()
        .any(|t| t.term == "SecretWord" && t.aliases == strings(&["シークレットワード"])));
    assert!(terms
        .iter()
        .any(|t| t.term == "Rust" && t.aliases == strings(&["ラスト", "ラストレ"])));
    assert!(h.file().contains("シークレットワード"));

    // Empty input is rejected before touching the file.
    let before = h.file();
    assert!(c
        .add_glossary_term(" ", &strings(&["x"]), false, "")
        .is_err());
    assert!(c.add_glossary_term("X", &[], false, "").is_err());
    assert!(c
        .add_glossary_term("X", &strings(&[""]), false, "")
        .is_err());
    assert!(c.remove_glossary_term("").is_err());
    assert!(c.remove_glossary_alias("Rust", " ").is_err());
    assert!(c.add_glossary_mode("").is_err());
    assert!(c.remove_glossary_mode(" ").is_err());
    assert!(c.add_app_to_mode("プログラミング", "").is_err());
    assert!(c.remove_app_from_mode("", "Code.exe").is_err());
    assert_eq!(h.file(), before);

    c.remove_glossary_alias("Rust", "ラストレ")
        .expect("remove alias");
    assert!(c
        .list_glossary_terms()
        .iter()
        .any(|t| t.term == "Rust" && t.aliases == strings(&["ラスト"])));

    // Removing a term shared by several entries removes all of them.
    c.remove_glossary_term("bare").expect("remove term");
    let terms = c.list_glossary_terms();
    assert!(!terms.iter().any(|t| t.term == "bare"));
    assert_eq!(terms.len(), 2);

    // Modes and apps, with `maybe_unmatched` for display names on Windows.
    let modes = c.list_glossary_modes();
    assert_eq!(modes.len(), 1);
    assert_eq!(
        modes[0].apps,
        vec![
            ModeAppView {
                name: "Code.exe".to_string(),
                maybe_unmatched: false
            },
            ModeAppView {
                name: "Visual Studio Code".to_string(),
                maybe_unmatched: true
            },
        ]
    );
    c.add_glossary_mode("ターミナル").expect("add mode");
    let overlap = c
        .add_app_to_mode("ターミナル", "code.EXE")
        .expect("add app");
    assert_eq!(overlap.warnings.len(), 1);
    c.add_app_to_mode("ターミナル", "WindowsTerminal.exe")
        .expect("add app");
    c.remove_app_from_mode("ターミナル", "code.exe")
        .expect("remove app");
    let modes = c.list_glossary_modes();
    assert_eq!(
        modes.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(),
        vec!["ターミナル", "プログラミング"]
    );
    assert_eq!(modes[0].apps.len(), 1);
    assert_eq!(modes[0].apps[0].name, "WindowsTerminal.exe");
    assert_eq!(c.get_glossary_summary().modes.len(), 2);
    c.remove_glossary_mode("ターミナル").expect("remove mode");
    assert_eq!(c.list_glossary_modes().len(), 1);

    // Candidates come through the controller too.
    h.os.set_window_apps(strings(&["Code.exe"]));
    assert_eq!(c.get_app_candidates().windows, strings(&["Code.exe"]));

    // A rejected edit is summarized in diagnostics without the glossary contents.
    assert!(c
        .add_glossary_term("Other", &strings(&["シークレットワード"]), false, "")
        .is_err());
    let diagnostics = c.get_diagnostics();
    assert!(diagnostics.contains("glossary_last_error: validation error"));
    for secret in [
        "SecretWord",
        "シークレットワード",
        "ラスト",
        "メモ",
        "ターミナル",
    ] {
        assert!(!diagnostics.contains(secret), "{secret}");
    }
}
