use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use ju_core::features::config::model::{AppConfig, BadgePosition, ScreenPoint};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, LogicalSize, Manager, PhysicalPosition, Position, Size};

use crate::infra::orchestrator::AppState;
use crate::presentation::mask_sensitive_text;

/// Tauri event emitted whenever the status badge state changes.
pub const BADGE_STATE_EVENT: &str = "ju:state-changed";

/// Tauri event emitted whenever full application status updates.
pub const STATUS_UPDATED_EVENT: &str = "ju:status-changed";

/// Tauri event emitted with the [`ScreenPoint`] saved after the user drags the badge.
pub const BADGE_MOVED_EVENT: &str = "ju:badge-moved";

/// Quiet time after the last move event before a dragged badge position is saved.
pub const BADGE_MOVE_SAVE_DELAY: Duration = Duration::from_millis(500);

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
        AppState::Preparing => BadgeViewModel {
            kind: "preparing".to_string(),
            label: "準備中".to_string(),
            elapsed_ms: None,
            elapsed_secs: None,
            detail: None,
        },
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

/// Screen rectangle in physical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl ScreenRect {
    fn contains(&self, point: ScreenPoint) -> bool {
        let right = self.x.saturating_add(to_i32_saturating(self.width));
        let bottom = self.y.saturating_add(to_i32_saturating(self.height));
        (self.x..right).contains(&point.x) && (self.y..bottom).contains(&point.y)
    }
}

/// Returns the dragged point when it still lies on a monitor, so an unplugged monitor
/// cannot leave the badge off screen.
pub fn visible_drag_position(
    drag: Option<ScreenPoint>,
    work_areas: &[ScreenRect],
) -> Option<ScreenPoint> {
    drag.filter(|point| work_areas.iter().any(|area| area.contains(*point)))
}

/// Tells badge moves made by ju apart from user drags and keeps only the newest drag.
#[derive(Debug, Default)]
pub struct BadgeMoveTracker {
    placed_by_app: Mutex<Option<ScreenPoint>>,
    pending: Mutex<Option<(u64, ScreenPoint)>>,
    generation: AtomicU64,
}

impl BadgeMoveTracker {
    /// Records a position ju is about to apply, so its move event is not taken as a drag.
    pub fn note_placed_by_app(&self, point: ScreenPoint) {
        *lock_or_recover(&self.placed_by_app) = Some(point);
    }

    /// Handles a move event; returns a ticket to commit later when the move was a user drag.
    pub fn on_moved(&self, point: ScreenPoint) -> Option<u64> {
        let mut placed = lock_or_recover(&self.placed_by_app);
        if *placed == Some(point) {
            *placed = None;
            return None;
        }
        drop(placed);
        let ticket = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        *lock_or_recover(&self.pending) = Some((ticket, point));
        Some(ticket)
    }

    /// Returns the dragged point if no newer move arrived after `ticket` was issued.
    pub fn take_if_latest(&self, ticket: u64) -> Option<ScreenPoint> {
        let mut pending = lock_or_recover(&self.pending);
        match *pending {
            Some((latest, point)) if latest == ticket => {
                *pending = None;
                Some(point)
            }
            _ => None,
        }
    }
}

fn lock_or_recover<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Badge size in logical pixels while it shows text (transcribing, outputting, errors).
pub const BADGE_FULL_SIZE: (f64, f64) = (210.0, 44.0);

/// Badge size in logical pixels while recording: the record mark and elapsed seconds.
pub const BADGE_RECORDING_SIZE: (f64, f64) = (105.0, 44.0);

/// Badge size in logical pixels while idle: the app icon only.
pub const BADGE_COMPACT_SIZE: (f64, f64) = (36.0, 36.0);

/// Badge layouts; must match the classes `badge.js` picks from the state kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadgeSize {
    /// Idle: app icon only.
    Compact,
    /// Recording: record mark and seconds.
    Recording,
    /// Everything else: label text.
    Full,
}

impl BadgeSize {
    /// Picks the layout for `state`.
    pub fn for_state(state: &AppState) -> Self {
        match state {
            AppState::Idle => Self::Compact,
            AppState::Recording { .. } => Self::Recording,
            _ => Self::Full,
        }
    }

    /// Window size in logical pixels.
    pub fn logical(self) -> (f64, f64) {
        match self {
            Self::Compact => BADGE_COMPACT_SIZE,
            Self::Recording => BADGE_RECORDING_SIZE,
            Self::Full => BADGE_FULL_SIZE,
        }
    }
}

/// Shifts a badge of `width` x `height` at `point` so it stays inside `area`.
pub fn clamp_into_area(
    point: ScreenPoint,
    width: u32,
    height: u32,
    area: ScreenRect,
) -> ScreenPoint {
    let max_x = area
        .x
        .saturating_add(to_i32_saturating(area.width))
        .saturating_sub(to_i32_saturating(width));
    let max_y = area
        .y
        .saturating_add(to_i32_saturating(area.height))
        .saturating_sub(to_i32_saturating(height));
    ScreenPoint {
        x: point.x.min(max_x).max(area.x),
        y: point.y.min(max_y).max(area.y),
    }
}

/// Remembers the badge size last applied, so state changes resize only when it changes.
#[derive(Debug, Default)]
pub struct BadgeSizeState {
    current: Mutex<Option<BadgeSize>>,
}

impl BadgeSizeState {
    /// Records `size` and returns whether it differs from the size last applied.
    pub fn set(&self, size: BadgeSize) -> bool {
        lock_or_recover(&self.current).replace(size) != Some(size)
    }

    fn logical_size(&self) -> (f64, f64) {
        lock_or_recover(&self.current)
            .unwrap_or(BadgeSize::Full)
            .logical()
    }
}

/// Resizes the badge for `state` and re-places it for that size.
pub fn sync_badge_size(app: &AppHandle, state: &AppState, config: &AppConfig) {
    let Some(sizes) = app.try_state::<BadgeSizeState>() else {
        return;
    };
    if !sizes.set(BadgeSize::for_state(state)) {
        return;
    }
    let Some(window) = app.get_webview_window("badge") else {
        return;
    };
    let (width, height) = sizes.logical_size();
    let _ = window.set_size(Size::Logical(LogicalSize::new(width, height)));
    position_badge_window(app, config);
}

/// Places the non-focusable always-on-top `"badge"` window at the dragged point when it is
/// still on screen, otherwise at `badge_position` in the primary monitor work area.
pub fn position_badge_window(app: &AppHandle, config: &AppConfig) {
    let Some(window) = app.get_webview_window("badge") else {
        return;
    };

    let _ = window.set_always_on_top(true);
    let _ = window.set_focusable(false);

    // Size from the requested logical size, since outer_size may lag behind a set_size.
    let (logical_w, logical_h) = app
        .try_state::<BadgeSizeState>()
        .map(|sizes| sizes.logical_size())
        .unwrap_or(BADGE_FULL_SIZE);
    let scale = window.scale_factor().unwrap_or(1.0);
    let width = (logical_w * scale).round() as u32;
    let height = (logical_h * scale).round() as u32;

    let work_areas: Vec<ScreenRect> = window
        .available_monitors()
        .unwrap_or_default()
        .iter()
        .map(|monitor| {
            let area = monitor.work_area();
            ScreenRect {
                x: area.position.x,
                y: area.position.y,
                width: area.size.width,
                height: area.size.height,
            }
        })
        .collect();

    let dragged =
        visible_drag_position(config.badge_drag_position, &work_areas).and_then(|point| {
            work_areas
                .iter()
                .find(|area| area.contains(point))
                .map(|area| clamp_into_area(point, width, height, *area))
        });
    let point = match dragged {
        Some(point) => point,
        None => {
            let Ok(Some(monitor)) = window.primary_monitor() else {
                return;
            };
            let work_area = monitor.work_area();
            let (x, y) = compute_badge_position(
                work_area.position.x,
                work_area.position.y,
                work_area.size.width,
                work_area.size.height,
                width,
                height,
                &config.badge_position,
                BADGE_MARGIN_PX,
            );
            ScreenPoint { x, y }
        }
    };

    if let Some(tracker) = app.try_state::<BadgeMoveTracker>() {
        tracker.note_placed_by_app(point);
    }
    let _ = window.set_position(Position::Physical(PhysicalPosition::new(point.x, point.y)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn badge_size_follows_state() {
        assert_eq!(BadgeSize::for_state(&AppState::Idle), BadgeSize::Compact);
        assert_eq!(
            BadgeSize::for_state(&AppState::Recording {
                active_app: "Code.exe".to_string(),
                started_at_ms: 0,
                elapsed_ms: 0,
            }),
            BadgeSize::Recording
        );
        assert_eq!(
            BadgeSize::for_state(&AppState::Transcribing {
                active_app: "Code.exe".to_string(),
            }),
            BadgeSize::Full
        );
        assert_eq!(
            BadgeSize::for_state(&AppState::Error {
                message: "x".to_string(),
            }),
            BadgeSize::Full
        );
        assert_eq!(BADGE_RECORDING_SIZE.0 * 2.0, BADGE_FULL_SIZE.0);
    }

    #[test]
    fn badge_size_state_reports_only_changes() {
        let sizes = BadgeSizeState::default();
        assert_eq!(sizes.logical_size(), BADGE_FULL_SIZE);
        assert!(sizes.set(BadgeSize::Compact));
        assert_eq!(sizes.logical_size(), BADGE_COMPACT_SIZE);
        assert!(!sizes.set(BadgeSize::Compact));
        assert!(sizes.set(BadgeSize::Recording));
        assert_eq!(sizes.logical_size(), BADGE_RECORDING_SIZE);
        assert!(!sizes.set(BadgeSize::Recording));
        assert!(sizes.set(BadgeSize::Full));
        assert_eq!(sizes.logical_size(), BADGE_FULL_SIZE);
    }

    #[test]
    fn clamp_keeps_a_grown_badge_inside_the_work_area() {
        let area = ScreenRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1040,
        };
        assert_eq!(
            clamp_into_area(ScreenPoint { x: 1870, y: 990 }, 210, 44, area),
            ScreenPoint { x: 1710, y: 990 }
        );
        assert_eq!(
            clamp_into_area(ScreenPoint { x: 100, y: 200 }, 36, 36, area),
            ScreenPoint { x: 100, y: 200 }
        );
        let left = ScreenRect {
            x: -1280,
            y: 0,
            width: 1280,
            height: 1024,
        };
        assert_eq!(
            clamp_into_area(ScreenPoint { x: -20, y: 1000 }, 210, 44, left),
            ScreenPoint { x: -210, y: 980 }
        );
    }

    #[test]
    fn drag_position_is_used_only_while_on_a_monitor() {
        let primary = ScreenRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1040,
        };
        let left = ScreenRect {
            x: -1280,
            y: 0,
            width: 1280,
            height: 1024,
        };
        let on_left = Some(ScreenPoint { x: -600, y: 500 });
        assert_eq!(visible_drag_position(on_left, &[primary, left]), on_left);
        assert_eq!(visible_drag_position(on_left, &[primary]), None);
        assert_eq!(
            visible_drag_position(Some(ScreenPoint { x: 1920, y: 10 }), &[primary]),
            None
        );
        assert_eq!(visible_drag_position(None, &[primary]), None);
    }

    #[test]
    fn move_tracker_ignores_app_placement_and_commits_only_latest_drag() {
        let tracker = BadgeMoveTracker::default();
        let placed = ScreenPoint { x: 100, y: 100 };
        tracker.note_placed_by_app(placed);
        assert_eq!(tracker.on_moved(placed), None);

        let first = tracker
            .on_moved(ScreenPoint { x: 110, y: 100 })
            .expect("drag move");
        let second = tracker
            .on_moved(ScreenPoint { x: 140, y: 120 })
            .expect("drag move");
        assert_eq!(tracker.take_if_latest(first), None);
        assert_eq!(
            tracker.take_if_latest(second),
            Some(ScreenPoint { x: 140, y: 120 })
        );
        assert_eq!(tracker.take_if_latest(second), None);
    }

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
