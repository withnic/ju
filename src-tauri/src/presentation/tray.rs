use std::sync::Arc;

use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{App, AppHandle, Emitter, Manager};

use crate::presentation::commands::{emit_status_events, AppController};

pub const MENU_OPEN_SETTINGS: &str = "open_settings";
pub const MENU_RELOAD_MODEL: &str = "reload_model";
pub const MENU_OPEN_HISTORY: &str = "open_history";
pub const MENU_QUIT: &str = "quit";
pub const OPEN_TAB_EVENT: &str = "ju:open-tab";

fn reveal_main_window(app: &AppHandle, tab: Option<&str>) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
    if let Some(target_tab) = tab {
        let _ = app.emit(OPEN_TAB_EVENT, target_tab);
    }
}

/// Creates the system tray icon and resident menu (`設定を開く` / `モデル再読込` / `履歴` / `終了`).
pub fn setup_tray(app: &mut App) -> tauri::Result<()> {
    let open_settings =
        MenuItem::with_id(app, MENU_OPEN_SETTINGS, "設定を開く", true, None::<&str>)?;
    let reload_model =
        MenuItem::with_id(app, MENU_RELOAD_MODEL, "モデル再読込", true, None::<&str>)?;
    let open_history = MenuItem::with_id(app, MENU_OPEN_HISTORY, "履歴", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, MENU_QUIT, "終了", true, None::<&str>)?;

    let menu = Menu::with_items(app, &[&open_settings, &reload_model, &open_history, &quit])?;

    let mut builder = TrayIconBuilder::with_id("ju-tray")
        .menu(&menu)
        .tooltip("ju - ローカル音声入力")
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            MENU_OPEN_SETTINGS => {
                reveal_main_window(app, Some("general"));
            }
            MENU_RELOAD_MODEL => {
                let controller = app.state::<Arc<AppController>>();
                let _ = controller.reload_model();
                emit_status_events(app, &controller);
            }
            MENU_OPEN_HISTORY => {
                reveal_main_window(app, Some("history"));
            }
            MENU_QUIT => {
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                reveal_main_window(tray.app_handle(), None);
            }
        });

    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }

    builder.build(app)?;
    Ok(())
}
