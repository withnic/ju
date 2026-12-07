use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, PhysicalPosition, Position};

use crate::infra::orchestrator::AppState;
use crate::presentation::mask_sensitive_text;

/// Tauri event emitted whenever the status badge state changes.
pub const BADGE_STATE_EVENT: &str = "ju:state-changed";

/// Tauri event emitted whenever full application status updates.
pub const STATUS_UPDATED_EVENT: &str = "ju:status-changed";

/// View model rendered by `ui/badge.html` without exposing sensitive paths or transcription text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BadgeViewModel {
    pub kind: String,
    pub label: String,
    pub elapsed_ms: Option<u64>,
    pub elapsed_secs: Option<u64>,
    pub detail: Option<String>,
}

/// Maps an [`AppState`] into a sanitized [`BadgeViewModel`].
pub fn badge_view_model_from_state(state: &AppState, home_dirs: &[String]) -> BadgeViewModel {
    match state {
        AppState::Idle => BadgeViewModel {
            kind: "idle".to_string(),
            label: "待機".to_string(),
            elapsed_ms: None,
            elapsed_secs: None,
            detail: None,
        },
        AppState::Recording { elapsed_ms, .. } => BadgeViewModel {
            kind: "recording".to_string(),
            label: "録音中".to_string(),
            elapsed_ms: Some(*elapsed_ms),
            elapsed_secs: Some(*elapsed_ms / 1000),
            detail: None,
        },
        AppState::Transcribing { .. } => BadgeViewModel {
            kind: "transcribing".to_string(),
            label: "認識中".to_string(),
            elapsed_ms: None,
            elapsed_secs: None,
            detail: None,
        },
        AppState::Outputting { .. } => BadgeViewModel {
            kind: "outputting".to_string(),
            label: "出力中".to_string(),
            elapsed_ms: None,
            elapsed_secs: None,
            detail: None,
        },
        AppState::Error { message } => {
            let masked = mask_sensitive_text(message, home_dirs);
            let detail = truncate_chars(&masked, 120);
            BadgeViewModel {
                kind: "error".to_string(),
                label: "エラー".to_string(),
                elapsed_ms: None,
                elapsed_secs: None,
                detail: Some(detail),
            }
        }
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(3)).collect();
    out.push_str("...");
    out
}

/// Positions the non-focusable always-on-top `"badge"` window at the bottom-right corner
/// of the primary monitor work area.
pub fn position_badge_window(app: &AppHandle) {
    const MARGIN_PX: i32 = 16;

    let Some(window) = app.get_webview_window("badge") else {
        return;
    };

    let _ = window.set_always_on_top(true);
    let _ = window.set_focusable(false);

    let Ok(Some(monitor)) = window.primary_monitor() else {
        return;
    };
    let work_area = monitor.work_area();
    let Ok(size) = window.outer_size() else {
        return;
    };

    let x = work_area.position.x + work_area.size.width as i32 - size.width as i32 - MARGIN_PX;
    let y = work_area.position.y + work_area.size.height as i32 - size.height as i32 - MARGIN_PX;
    let _ = window.set_position(Position::Physical(PhysicalPosition::new(x, y)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_all_states_to_badge_view_model() {
        assert_eq!(
            badge_view_model_from_state(&AppState::Idle, &[]),
            BadgeViewModel {
                kind: "idle".to_string(),
                label: "待機".to_string(),
                elapsed_ms: None,
                elapsed_secs: None,
                detail: None,
            }
        );

        let rec = badge_view_model_from_state(
            &AppState::Recording {
                active_app: "Code.exe".to_string(),
                started_at_ms: 1000,
                elapsed_ms: 3400,
            },
            &[],
        );
        assert_eq!(rec.kind, "recording");
        assert_eq!(rec.label, "録音中");
        assert_eq!(rec.elapsed_secs, Some(3));

        let transcribing = badge_view_model_from_state(
            &AppState::Transcribing {
                active_app: "Code.exe".to_string(),
            },
            &[],
        );
        assert_eq!(transcribing.kind, "transcribing");
        assert_eq!(transcribing.label, "認識中");

        let homes = vec![r"C:\Users\me".to_string()];
        let err = badge_view_model_from_state(
            &AppState::Error {
                message: r"missing C:\Users\me\model.gguf".to_string(),
            },
            &homes,
        );
        assert_eq!(err.kind, "error");
        assert_eq!(err.label, "エラー");
        assert_eq!(err.detail.as_deref(), Some(r"missing ~\model.gguf"));
    }
}
