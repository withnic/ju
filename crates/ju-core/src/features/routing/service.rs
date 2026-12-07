use crate::features::audio::model::AudioMetadata;
use crate::features::config::model::{AppConfig, ModeBehavior, PasteShortcut};
use crate::features::routing::model::{EndpointPayload, OutputPlan, TargetOs};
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

/// Builds an [`EndpointPayload`] stamped with the injected [`Clock`].
pub fn build_endpoint_payload(
    clock: &dyn Clock,
    active_app: impl Into<String>,
    mode_name: Option<String>,
    text: impl Into<String>,
    translated_text: Option<String>,
    audio: AudioMetadata,
) -> EndpointPayload {
    EndpointPayload {
        timestamp: clock.now_iso(),
        active_app: active_app.into(),
        mode_name,
        text: text.into(),
        translated_text,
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
    final_text: String,
    translated_text: Option<String>,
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
        final_text,
        translated_text,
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
            Some("Hello world".to_string()),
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
        assert_eq!(plan.payload.text, "ハローワールド");
        assert_eq!(plan.payload.translated_text.as_deref(), Some("Hello world"));
        assert_eq!(plan.payload.audio, audio);
    }
}
