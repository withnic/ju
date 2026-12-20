//! Phase 14: quick glossary registration (selection capture + clipboard fallback),
//! per-alias scope display/editing, and quick-register hotkey validation.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ju::infra::audio_capture::MockAudioCapture;
use ju::infra::http_client::MockEndpointClient;
use ju::infra::orchestrator::{Orchestrator, MAX_RECENT_APPS};
use ju::infra::os_adapter::{ManualDelayScheduler, MockOsAdapter};
use ju::infra::storage::AppStorage;
use ju::infra::translation_engine::MockTranslationEngine;
use ju::infra::whisper_engine::MockWhisperEngine;
use ju::presentation::commands::{AppController, HotkeyReloader, TermAliasView};
use ju_core::features::audio::service::TARGET_SAMPLE_RATE_HZ;
use ju_core::features::glossary::model::AliasScope;
use ju_core::features::glossary::service::{apply_glossary, parse_glossary_yaml};
use ju_core::features::routing::model::{CopyShortcut, TargetOs};
use ju_core::shared::clock::FixedClock;
use ju_core::shared::error::JuResult;
use tempfile::TempDir;

const GLOSSARY: &str = r#"# 共通辞書
terms:
  - term: "Tiger"
    aliases: ["たいがー", "タイガー", "てぃが"]
    alias_modes:
      タイガー: ["プログラミング"]
      てぃが: []
    note: "テストメモ"
  - term: "HintOnly"
    aliases: ["ひんと"]
    context_only: true
hex_modes:
  プログラミング:
    - Code.exe
    - WindowsTerminal.exe
"#;

#[derive(Default)]
struct RecordingHotkeyReloader {
    recording_calls: Mutex<Vec<String>>,
    quick_calls: Mutex<Vec<String>>,
}

impl HotkeyReloader for RecordingHotkeyReloader {
    fn register_hotkey(&self, spec: &str) -> JuResult<()> {
        self.recording_calls
            .lock()
            .expect("lock")
            .push(spec.to_string());
        Ok(())
    }

    fn register_quick_register_hotkey(&self, spec: &str) -> JuResult<()> {
        self.quick_calls
            .lock()
            .expect("lock")
            .push(spec.to_string());
        Ok(())
    }
}

struct Harness {
    _temp: TempDir,
    os: Arc<MockOsAdapter>,
    orchestrator: Arc<Orchestrator>,
    controller: AppController,
    reloader: Arc<RecordingHotkeyReloader>,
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
            Arc::new(FixedClock::new("2026-12-20T01:02:03Z", 1_797_728_523_000)),
            None,
        )
        .expect("orchestrator"),
    );
    let reloader = Arc::new(RecordingHotkeyReloader::default());
    let controller = AppController::new(
        Arc::clone(&orchestrator),
        PathBuf::from(r"C:\Program Files\ju\ju.exe"),
        vec![temp.path().to_string_lossy().into_owned()],
    )
    .with_reloaders(Some(Arc::clone(&reloader) as Arc<dyn HotkeyReloader>), None);
    let _ = MAX_RECENT_APPS;
    Harness {
        _temp: temp,
        os,
        orchestrator,
        controller,
        reloader,
    }
}

#[test]
fn list_glossary_terms_includes_resolved_alias_scopes_and_note() {
    let h = build();
    let terms = h.controller.list_glossary_terms();
    assert_eq!(terms.len(), 2);

    let tiger = &terms[0];
    assert_eq!(tiger.note.as_deref(), Some("テストメモ"));
    assert_eq!(
        tiger.alias_entries,
        vec![
            TermAliasView {
                text: "たいがー".to_string(),
                scope: AliasScope::Global,
            },
            TermAliasView {
                text: "タイガー".to_string(),
                scope: AliasScope::Modes(vec!["プログラミング".to_string()]),
            },
            TermAliasView {
                text: "てぃが".to_string(),
                scope: AliasScope::ContextOnly,
            },
        ]
    );

    let hint = &terms[1];
    assert_eq!(
        hint.alias_entries,
        vec![TermAliasView {
            text: "ひんと".to_string(),
            scope: AliasScope::ContextOnly,
        }]
    );
}

#[test]
fn add_glossary_term_with_scope_persists_and_applies_only_in_matching_mode() {
    let h = build();
    h.controller
        .add_glossary_term_with_scope(
            "Tauri",
            &["たうり".to_string()],
            &AliasScope::Modes(vec!["プログラミング".to_string()]),
            "GUI framework",
        )
        .expect("add scoped term");

    let glossary = h.orchestrator.glossary();
    assert_eq!(
        apply_glossary("たうりを使う", &glossary, Some("プログラミング")),
        "Tauriを使う"
    );
    assert_eq!(
        apply_glossary("たうりを使う", &glossary, None),
        "たうりを使う"
    );
}

#[test]
fn prepare_quick_register_captures_selection_restores_clipboard_and_uses_wsl_copy() {
    let h = build();
    h.os.set_initial_clipboard(Some("元のクリップボード".to_string()));
    h.os.set_mock_selection(Some("  たうり  ".to_string()));
    h.os.set_active_app("Code.exe");

    let ctx = h
        .controller
        .prepare_quick_register_with_polling(true, 3, Duration::ZERO);
    assert_eq!(ctx.source, "selection");
    assert_eq!(ctx.initial_alias, "たうり");
    assert_eq!(ctx.active_app, "Code.exe");
    assert_eq!(ctx.matched_mode.as_deref(), Some("プログラミング"));
    assert_eq!(h.os.sent_copy_shortcuts(), vec![CopyShortcut::CtrlC]);
    assert_eq!(h.os.clipboard_text().as_deref(), Some("元のクリップボード"));
    assert_eq!(h.controller.get_quick_register_context(), ctx);

    // WSL terminal receives Ctrl+Shift+C instead of Ctrl+C (SIGINT).
    h.os.set_active_app("WindowsTerminal.exe");
    h.os.set_mock_selection(Some("わいすら".to_string()));
    let wsl_ctx = h
        .controller
        .prepare_quick_register_with_polling(true, 3, Duration::ZERO);
    assert_eq!(wsl_ctx.initial_alias, "わいすら");
    assert_eq!(
        h.os.sent_copy_shortcuts(),
        vec![CopyShortcut::CtrlC, CopyShortcut::CtrlShiftC]
    );

    // Empty / no clipboard change yields source = "none".
    h.os.set_mock_selection(None);
    let empty_ctx = h
        .controller
        .prepare_quick_register_with_polling(true, 3, Duration::ZERO);
    assert_eq!(empty_ctx.source, "none");
    assert!(empty_ctx.initial_alias.is_empty());

    // Multiline or >100-char selection is rejected cleanly.
    h.os.set_mock_selection(Some("line1\nline2".to_string()));
    let multiline = h
        .controller
        .prepare_quick_register_with_polling(true, 3, Duration::ZERO);
    assert_eq!(multiline.source, "none");
    assert!(multiline.initial_alias.is_empty());

    h.os.set_mock_selection(Some("あ".repeat(101)));
    let too_long = h
        .controller
        .prepare_quick_register_with_polling(true, 3, Duration::ZERO);
    assert_eq!(too_long.source, "none");
    assert!(too_long.initial_alias.is_empty());
}

#[test]
fn prepare_quick_register_from_tray_reads_clipboard_without_copy_shortcut() {
    let h = build();
    h.os.set_initial_clipboard(Some("  くりっぷ  ".to_string()));
    let ctx = h
        .controller
        .prepare_quick_register_with_polling(false, 3, Duration::ZERO);
    assert_eq!(ctx.source, "clipboard");
    assert_eq!(ctx.initial_alias, "くりっぷ");
    assert!(ctx.active_app.is_empty());
    assert_eq!(ctx.matched_mode, None);
    assert!(h.os.sent_copy_shortcuts().is_empty());
}

#[test]
fn save_config_validates_and_reloads_quick_register_hotkey() {
    let h = build();
    let mut cfg = h.controller.get_config();
    assert_eq!(cfg.quick_register_hotkey, "");

    // Rejects modifier-only quick-register hotkey.
    cfg.quick_register_hotkey = "Ctrl".to_string();
    assert!(h.controller.save_config(cfg.clone()).is_err());

    // Rejects duplicate with recording hotkey.
    cfg.quick_register_hotkey = cfg.hotkey.clone();
    assert!(h.controller.save_config(cfg.clone()).is_err());

    // Allows valid chord and notifies reloader.
    cfg.quick_register_hotkey = "Ctrl+Shift+J".to_string();
    h.controller.save_config(cfg.clone()).expect("set chord ok");
    assert_eq!(
        *h.reloader.quick_calls.lock().expect("lock"),
        vec!["Ctrl+Shift+J".to_string()]
    );

    // Allows empty string to disable and notifies reloader.
    cfg.quick_register_hotkey = String::new();
    h.controller.save_config(cfg).expect("disable ok");
    assert_eq!(
        *h.reloader.quick_calls.lock().expect("lock"),
        vec!["Ctrl+Shift+J".to_string(), String::new()]
    );
}

#[test]
fn non_fatal_error_records_message_without_leaving_idle() {
    let h = build();
    assert_eq!(
        h.orchestrator.state(),
        ju::infra::orchestrator::AppState::Idle
    );
    h.orchestrator
        .record_non_fatal_error("単語クイック登録ホットキー競合");
    assert_eq!(
        h.orchestrator.state(),
        ju::infra::orchestrator::AppState::Idle
    );
    assert_eq!(
        h.orchestrator.last_error().as_deref(),
        Some("単語クイック登録ホットキー競合")
    );
}
