use ju_core::features::config::model::BadgePosition;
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

/// Margin in physical pixels between the badge window and the work area edges.
pub const BADGE_MARGIN_PX: i32 = 16;

fn to_i32_saturating(value: u32) -> i32 {
    i32::try_from(value).unwrap_or(i32::MAX)
}

/// Computes the top-left physical coordinates of the badge window for `position`.
///
/// Uses saturating `i32` arithmetic. Offsets from the work area origin never go negative,
/// so a badge larger than the work area (or an oversized margin) is pinned to the work
/// area origin instead of wrapping or panicking.
#[allow(clippy::too_many_arguments)]
pub fn compute_badge_position(
    work_area_x: i32,
    work_area_y: i32,
    work_area_width: u32,
    work_area_height: u32,
    badge_width: u32,
    badge_height: u32,
    position: &BadgePosition,
    margin_px: i32,
) -> (i32, i32) {
    let area_w = to_i32_saturating(work_area_width);
    let area_h = to_i32_saturating(work_area_height);
    let badge_w = to_i32_saturating(badge_width);
    let badge_h = to_i32_saturating(badge_height);

    let start = |margin: i32| margin.max(0);
    let center = |area: i32, badge: i32| (area.saturating_sub(badge) / 2).max(0);
    let end = |area: i32, badge: i32, margin: i32| {
        area.saturating_sub(badge).saturating_sub(margin).max(0)
    };

    let (x_offset, y_offset) = match position {
        BadgePosition::BottomRight => (
            end(area_w, badge_w, margin_px),
            end(area_h, badge_h, margin_px),
        ),
        BadgePosition::BottomCenter => (center(area_w, badge_w), end(area_h, badge_h, margin_px)),
        BadgePosition::BottomLeft => (start(margin_px), end(area_h, badge_h, margin_px)),
        BadgePosition::TopRight => (end(area_w, badge_w, margin_px), start(margin_px)),
        BadgePosition::TopCenter => (center(area_w, badge_w), start(margin_px)),
        BadgePosition::TopLeft => (start(margin_px), start(margin_px)),
    };

    (
        work_area_x.saturating_add(x_offset),
        work_area_y.saturating_add(y_offset),
    )
}

/// Positions the non-focusable always-on-top `"badge"` window at `position`
/// within the primary monitor work area.
pub fn position_badge_window(app: &AppHandle, position: &BadgePosition) {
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

    let (x, y) = compute_badge_position(
        work_area.position.x,
        work_area.position.y,
        work_area.size.width,
        work_area.size.height,
        size.width,
        size.height,
        position,
        BADGE_MARGIN_PX,
    );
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

    #[test]
    fn computes_all_six_badge_positions() {
        // Work area 1920x1040 at (0, 0), badge 200x40, margin 16.
        let at = |pos: BadgePosition| compute_badge_position(0, 0, 1920, 1040, 200, 40, &pos, 16);
        assert_eq!(at(BadgePosition::BottomRight), (1704, 984));
        assert_eq!(at(BadgePosition::BottomCenter), (860, 984));
        assert_eq!(at(BadgePosition::BottomLeft), (16, 984));
        assert_eq!(at(BadgePosition::TopRight), (1704, 16));
        assert_eq!(at(BadgePosition::TopCenter), (860, 16));
        assert_eq!(at(BadgePosition::TopLeft), (16, 16));
    }

    #[test]
    fn badge_position_respects_work_area_offset() {
        // Secondary-origin work area (e.g. taskbar on the left/top or negative coordinates).
        assert_eq!(
            compute_badge_position(-1280, 40, 1280, 984, 100, 30, &BadgePosition::TopLeft, 16),
            (-1264, 56)
        );
        assert_eq!(
            compute_badge_position(
                -1280,
                40,
                1280,
                984,
                100,
                30,
                &BadgePosition::BottomRight,
                16
            ),
            (-116, 978)
        );
    }

    #[test]
    fn oversized_badge_and_extreme_values_do_not_wrap_or_panic() {
        // Badge wider/taller than the work area: pinned to the work area origin.
        for pos in [
            BadgePosition::BottomRight,
            BadgePosition::BottomCenter,
            BadgePosition::TopRight,
            BadgePosition::TopCenter,
        ] {
            let (x, y) = compute_badge_position(100, 50, 300, 200, 500, 400, &pos, 16);
            assert!(x >= 100, "{pos:?} x={x}");
            assert!(y >= 50, "{pos:?} y={y}");
        }
        assert_eq!(
            compute_badge_position(100, 50, 300, 200, 500, 400, &BadgePosition::BottomRight, 16),
            (100, 50)
        );

        // u32 values beyond i32::MAX and coordinates near i32::MAX saturate.
        let (x, y) = compute_badge_position(
            i32::MAX - 10,
            i32::MAX - 10,
            u32::MAX,
            u32::MAX,
            10,
            10,
            &BadgePosition::BottomRight,
            16,
        );
        assert_eq!((x, y), (i32::MAX, i32::MAX));

        let (x, y) = compute_badge_position(
            i32::MIN,
            i32::MIN,
            0,
            0,
            u32::MAX,
            u32::MAX,
            &BadgePosition::TopLeft,
            -50,
        );
        assert_eq!((x, y), (i32::MIN, i32::MIN));
    }
}
