use crate::features::audio::model::AudioMetadata;
use crate::features::config::model::{AppConfig, ModeBehavior, PasteShortcut};
use crate::features::routing::model::{CopyShortcut, EndpointPayload, OutputPlan, TargetOs};
use crate::shared::clock::Clock;

/// Resolves the keyboard shortcut used to paste into the active application.
///
/// Priority:
/// 1. Explicit `paste_shortcut_override`
/// 2. macOS -> `CmdV`
/// 3. `msrdc.exe` (WSLg GUI) -> `CtrlV`
/// 4. Match in `wsl_terminal_processes` (ASCII case-insensitive) -> `CtrlShiftV`
/// 5. Fallback -> `CtrlV`
pub fn resolve_paste_shortcut(
    active_app: &str,
    wsl_terminal_processes: &[String],
    target_os: TargetOs,
    override_shortcut: Option<&PasteShortcut>,
) -> PasteShortcut {
    if let Some(overridden) = override_shortcut {
        return overridden.clone();
    }

    if target_os == TargetOs::MacOs {
        return PasteShortcut::CmdV;
    }

    let app = active_app.trim();
    if app.eq_ignore_ascii_case("msrdc.exe") {
        return PasteShortcut::CtrlV;
    }

    if !app.is_empty()
        && wsl_terminal_processes
            .iter()
            .any(|process| process.trim().eq_ignore_ascii_case(app))
    {
        return PasteShortcut::CtrlShiftV;
    }

    PasteShortcut::CtrlV
}

/// Resolves the keyboard shortcut used to copy selected text from the active application.
///
/// Mirrors [`resolve_paste_shortcut`] so WSL terminals receive `Ctrl+Shift+C` instead of `Ctrl+C`.
pub fn resolve_copy_shortcut(
    active_app: &str,
    wsl_terminal_processes: &[String],
    target_os: TargetOs,
    override_shortcut: Option<&PasteShortcut>,
) -> CopyShortcut {
    match resolve_paste_shortcut(
        active_app,
        wsl_terminal_processes,
        target_os,
        override_shortcut,
    ) {
        PasteShortcut::CtrlV => CopyShortcut::CtrlC,
        PasteShortcut::CtrlShiftV => CopyShortcut::CtrlShiftC,
        PasteShortcut::CmdV => CopyShortcut::CmdC,
    }
}

/// Builds an [`EndpointPayload`] stamped with the injected [`Clock`].
///
/// `source_text` is the post-processed Japanese text, `text` the final formatted
/// output, and `target_lang` is `Some` only when translation was performed.
#[allow(clippy::too_many_arguments)]
pub fn build_endpoint_payload(
    clock: &dyn Clock,
    active_app: impl Into<String>,
    mode_name: Option<String>,
    source_text: impl Into<String>,
    text: impl Into<String>,
    translated_text: Option<String>,
    target_lang: Option<String>,
    audio: AudioMetadata,
) -> EndpointPayload {
    EndpointPayload {
        timestamp: clock.now_iso(),
        active_app: active_app.into(),
        mode_name,
        source_text: source_text.into(),
        text: text.into(),
        translated_text,
        target_lang,
        audio,
    }
}

/// Builds an [`OutputPlan`] combining paste shortcut resolution, endpoint URL,
/// and the timestamped [`EndpointPayload`].
#[allow(clippy::too_many_arguments)]
pub fn build_output_plan(
    clock: &dyn Clock,
    config: &AppConfig,
    behavior: &ModeBehavior,
    active_app: &str,
    matched_mode: Option<String>,
    source_text: String,
    final_text: String,
    translated_text: Option<String>,
    target_lang: Option<String>,
    audio: AudioMetadata,
    target_os: TargetOs,
) -> OutputPlan {
    let paste_shortcut = resolve_paste_shortcut(
        active_app,
        &config.wsl_terminal_processes,
        target_os,
        behavior.paste_shortcut_override.as_ref(),
    );

    let endpoint_url = behavior
        .endpoint_url
        .clone()
        .or_else(|| config.default_endpoint_url.clone());

    let payload = build_endpoint_payload(
        clock,
        active_app,
        matched_mode,
        source_text,
        final_text,
        translated_text,
        target_lang,
        audio,
    );

    OutputPlan {
        destination: behavior.output_destination.clone(),
        paste_shortcut,
        endpoint_url,
        payload,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::config::model::OutputDestination;
    use crate::shared::clock::FixedClock;

    #[test]
    fn resolves_paste_shortcut_for_wsl_msrdc_macos_and_override() {
        let wsl_list = AppConfig::default().wsl_terminal_processes;

        assert_eq!(
            resolve_paste_shortcut("WindowsTerminal.exe", &wsl_list, TargetOs::Windows, None),
            PasteShortcut::CtrlShiftV
        );
        assert_eq!(
            resolve_paste_shortcut("windowsterminal.exe", &wsl_list, TargetOs::Windows, None),
            PasteShortcut::CtrlShiftV
        );
        assert_eq!(
            resolve_paste_shortcut("msrdc.exe", &wsl_list, TargetOs::Windows, None),
            PasteShortcut::CtrlV
        );
        assert_eq!(
            resolve_paste_shortcut("Notepad.exe", &wsl_list, TargetOs::Windows, None),
            PasteShortcut::CtrlV
        );
        assert_eq!(
            resolve_paste_shortcut("Terminal", &wsl_list, TargetOs::MacOs, None),
            PasteShortcut::CmdV
        );

        // Explicit override wins over OS / WSL rules
        assert_eq!(
            resolve_paste_shortcut(
                "WindowsTerminal.exe",
                &wsl_list,
                TargetOs::Windows,
                Some(&PasteShortcut::CtrlV),
            ),
            PasteShortcut::CtrlV
        );
        assert_eq!(
            resolve_paste_shortcut(
                "Terminal",
                &wsl_list,
                TargetOs::MacOs,
                Some(&PasteShortcut::CtrlShiftV),
            ),
            PasteShortcut::CtrlShiftV
        );
    }

    #[test]
    fn builds_endpoint_payload_and_output_plan_with_injected_clock() {
        let clock = FixedClock::new("2026-12-07T00:00:00Z", 1_796_601_600_000);
        let config = AppConfig {
            default_endpoint_url: Some("http://127.0.0.1:8080/default".to_string()),
            ..AppConfig::default()
        };
        let behavior = ModeBehavior {
            mode_name: "プログラミング".to_string(),
            output_destination: OutputDestination::Both,
            endpoint_url: Some("http://localhost:9090/code".to_string()),
            ..ModeBehavior::default()
        };
        let audio = AudioMetadata {
            duration_ms: 1_200,
            rms_db: -18.5,
            normalized_volume: 0.69,
            estimated_emotion: "neutral".to_string(),
        };

        let plan = build_output_plan(
            &clock,
            &config,
            &behavior,
            "WindowsTerminal.exe",
            Some("プログラミング".to_string()),
            "ハローワールド".to_string(),
            "ハローワールド".to_string(),
            None,
            None,
            audio.clone(),
            TargetOs::Windows,
        );

        assert_eq!(plan.destination, OutputDestination::Both);
        assert_eq!(plan.paste_shortcut, PasteShortcut::CtrlShiftV);
        assert_eq!(
            plan.endpoint_url.as_deref(),
            Some("http://localhost:9090/code")
        );
        assert_eq!(plan.payload.timestamp, "2026-12-07T00:00:00Z");
        assert_eq!(plan.payload.active_app, "WindowsTerminal.exe");
        assert_eq!(plan.payload.mode_name.as_deref(), Some("プログラミング"));
        assert_eq!(plan.payload.source_text, "ハローワールド");
        assert_eq!(plan.payload.text, "ハローワールド");
        assert_eq!(plan.payload.translated_text, None);
        assert_eq!(plan.payload.target_lang, None);
        assert_eq!(plan.payload.audio, audio);
    }

    #[test]
    fn output_plan_carries_source_text_translation_and_target_lang() {
        let clock = FixedClock::new("2026-12-08T00:00:00Z", 1_796_688_000_000);
        let config = AppConfig::default();
        let behavior = ModeBehavior::default();
        let audio = AudioMetadata {
            duration_ms: 900,
            rms_db: -20.0,
            normalized_volume: 0.6,
            estimated_emotion: "joy".to_string(),
        };

        let plan = build_output_plan(
            &clock,
            &config,
            &behavior,
            "Code.exe",
            None,
            "こんにちは世界".to_string(),
            "Hello world".to_string(),
            Some("Hello world".to_string()),
            Some("en".to_string()),
            audio.clone(),
            TargetOs::Windows,
        );

        assert_eq!(plan.payload.source_text, "こんにちは世界");
        assert_eq!(plan.payload.text, "Hello world");
        assert_eq!(plan.payload.translated_text.as_deref(), Some("Hello world"));
        assert_eq!(plan.payload.target_lang.as_deref(), Some("en"));
        assert_eq!(plan.payload.audio, audio);

        let json = serde_json::to_value(&plan.payload).expect("payload should serialize");
        assert_eq!(json["source_text"], "こんにちは世界");
        assert_eq!(json["target_lang"], "en");
        assert_eq!(json["audio"]["estimated_emotion"], "joy");
    }

    #[test]
    fn endpoint_payload_deserializes_without_new_fields() {
        let legacy = r#"{
            "timestamp": "2026-12-07T00:00:00Z",
            "active_app": "Code.exe",
            "mode_name": null,
            "text": "テスト",
            "translated_text": null,
            "audio": {"duration_ms": 500, "rms_db": -20.0, "normalized_volume": 0.5, "estimated_emotion": "neutral"}
        }"#;
        let payload: EndpointPayload =
            serde_json::from_str(legacy).expect("legacy payload should deserialize");
        assert_eq!(payload.source_text, "");
        assert_eq!(payload.target_lang, None);

        let built = build_endpoint_payload(
            &FixedClock::new("2026-12-08T00:00:00Z", 0),
            "Code.exe",
            None,
            "日本語",
            "日本語\nJapanese",
            Some("Japanese".to_string()),
            Some("en".to_string()),
            payload.audio.clone(),
        );
        assert_eq!(built.source_text, "日本語");
        assert_eq!(built.text, "日本語\nJapanese");
        assert_eq!(built.target_lang.as_deref(), Some("en"));
    }

    #[test]
    fn resolves_copy_shortcut_for_wsl_windows_macos_and_override() {
        let wsl_list = AppConfig::default().wsl_terminal_processes;
        assert_eq!(
            resolve_copy_shortcut("WindowsTerminal.exe", &wsl_list, TargetOs::Windows, None),
            CopyShortcut::CtrlShiftC
        );
        assert_eq!(
            resolve_copy_shortcut("Code.exe", &wsl_list, TargetOs::Windows, None),
            CopyShortcut::CtrlC
        );
        assert_eq!(
            resolve_copy_shortcut("Terminal", &wsl_list, TargetOs::MacOs, None),
            CopyShortcut::CmdC
        );
        assert_eq!(
            resolve_copy_shortcut(
                "WindowsTerminal.exe",
                &wsl_list,
                TargetOs::Windows,
                Some(&PasteShortcut::CtrlV),
            ),
            CopyShortcut::CtrlC
        );
    }
}
