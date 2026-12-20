use std::sync::{Arc, Mutex};

use ju_core::features::config::model::LanguageOutputMode;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{App, AppHandle, Emitter, Manager, Wry};

use crate::infra::orchestrator::QuickRegisterContext;
use crate::presentation::commands::{emit_status_events, AppController, QUICK_GLOSSARY_OPEN_EVENT};
use crate::presentation::mask_sensitive_text;

pub const MENU_OPEN_SETTINGS: &str = "open_settings";
pub const MENU_QUICK_REGISTER: &str = "quick_register";
pub const MENU_RELOAD_MODEL: &str = "reload_model";
pub const MENU_RELOAD_TRANSLATION_MODEL: &str = "reload_translation_model";
pub const MENU_OUTPUT_JAPANESE_ONLY: &str = "output_japanese_only";
pub const MENU_OUTPUT_ENGLISH_ONLY: &str = "output_english_only";
pub const MENU_OUTPUT_BILINGUAL: &str = "output_bilingual_ja_en";
pub const MENU_OPEN_HISTORY: &str = "open_history";
pub const MENU_QUIT: &str = "quit";
pub const OPEN_TAB_EVENT: &str = "ju:open-tab";
/// First (leftmost) settings tab opened from the tray "設定を開く" entry.
pub const SETTINGS_FIRST_TAB: &str = "input-audio";

/// Tray `CheckMenuItem` handles for the global default language output switch.
pub struct TrayLanguageMenu {
    japanese_only: CheckMenuItem<Wry>,
    english_only: CheckMenuItem<Wry>,
    bilingual: CheckMenuItem<Wry>,
    last_synced: Mutex<Option<LanguageOutputMode>>,
}

/// Maps a tray menu id to the [`LanguageOutputMode`] it selects.
pub fn language_output_for_menu_id(id: &str) -> Option<LanguageOutputMode> {
    match id {
        MENU_OUTPUT_JAPANESE_ONLY => Some(LanguageOutputMode::JapaneseOnly),
        MENU_OUTPUT_ENGLISH_ONLY => Some(LanguageOutputMode::EnglishTranslationOnly),
        MENU_OUTPUT_BILINGUAL => Some(LanguageOutputMode::BilingualJaEn),
        _ => None,
    }
}

/// Synchronizes the tray language output check marks with `mode`.
///
/// Skips the update when `mode` equals the last synced value unless `force` is set
/// (a clicked `CheckMenuItem` toggles itself natively, so menu handlers force a resync).
pub fn sync_language_output_checks(app: &AppHandle, mode: &LanguageOutputMode, force: bool) {
    let Some(menu) = app.try_state::<TrayLanguageMenu>() else {
        return;
    };
    // Hold the lock until all three `set_checked` calls finish so concurrent syncs are
    // serialized and `last_synced` always matches the visible check marks.
    // (`set_checked` does not re-enter `on_menu_event`, so this cannot deadlock.)
    let mut last = match menu.last_synced.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    if !force && last.as_ref() == Some(mode) {
        return;
    }
    *last = Some(mode.clone());
    let _ = menu
        .japanese_only
        .set_checked(*mode == LanguageOutputMode::JapaneseOnly);
    let _ = menu
        .english_only
        .set_checked(*mode == LanguageOutputMode::EnglishTranslationOnly);
    let _ = menu
        .bilingual
        .set_checked(*mode == LanguageOutputMode::BilingualJaEn);
}

pub(crate) fn reveal_main_window(app: &AppHandle, tab: Option<&str>) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
    if let Some(target_tab) = tab {
        let _ = app.emit(OPEN_TAB_EVENT, target_tab);
    }
}

pub(crate) fn open_quick_glossary_window(app: &AppHandle, context: &QuickRegisterContext) {
    if let Some(window) = app.get_webview_window("quick-glossary") {
        let _ = window.unminimize();
        let _ = window.center();
        let _ = window.show();
        let _ = window.set_focus();
    }
    let _ = app.emit(QUICK_GLOSSARY_OPEN_EVENT, context);
}

/// Creates the system tray icon and resident menu (settings / model reloads / output language
/// switch / history / quit).
pub fn setup_tray(app: &mut App) -> tauri::Result<()> {
    let current_mode = app
        .try_state::<Arc<AppController>>()
        .map(|controller| controller.get_config().default_language_output)
        .unwrap_or_default();

    let open_settings =
        MenuItem::with_id(app, MENU_OPEN_SETTINGS, "設定を開く", true, None::<&str>)?;
    let quick_register =
        MenuItem::with_id(app, MENU_QUICK_REGISTER, "単語を登録…", true, None::<&str>)?;
    let reload_model =
        MenuItem::with_id(app, MENU_RELOAD_MODEL, "モデル再読込", true, None::<&str>)?;
    let reload_translation_model = MenuItem::with_id(
        app,
        MENU_RELOAD_TRANSLATION_MODEL,
        "翻訳モデル再読込",
        true,
        None::<&str>,
    )?;
    let output_japanese = CheckMenuItem::with_id(
        app,
        MENU_OUTPUT_JAPANESE_ONLY,
        "出力: 日本語のみ",
        true,
        current_mode == LanguageOutputMode::JapaneseOnly,
        None::<&str>,
    )?;
    let output_english = CheckMenuItem::with_id(
        app,
        MENU_OUTPUT_ENGLISH_ONLY,
        "出力: 英語のみ",
        true,
        current_mode == LanguageOutputMode::EnglishTranslationOnly,
        None::<&str>,
    )?;
    let output_bilingual = CheckMenuItem::with_id(
        app,
        MENU_OUTPUT_BILINGUAL,
        "出力: 日英同時",
        true,
        current_mode == LanguageOutputMode::BilingualJaEn,
        None::<&str>,
    )?;
    let open_history = MenuItem::with_id(app, MENU_OPEN_HISTORY, "履歴", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, MENU_QUIT, "終了", true, None::<&str>)?;
    let separator_a = PredefinedMenuItem::separator(app)?;
    let separator_b = PredefinedMenuItem::separator(app)?;

    let menu = Menu::with_items(
        app,
        &[
            &open_settings,
            &quick_register,
            &reload_model,
            &reload_translation_model,
            &separator_a,
            &output_japanese,
            &output_english,
            &output_bilingual,
            &separator_b,
            &open_history,
            &quit,
        ],
    )?;

    app.manage(TrayLanguageMenu {
        japanese_only: output_japanese,
        english_only: output_english,
        bilingual: output_bilingual,
        last_synced: Mutex::new(Some(current_mode)),
    });

    let mut builder = TrayIconBuilder::with_id("ju-tray")
        .menu(&menu)
        .tooltip("ju - ローカル音声入力")
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| {
            let id = event.id.as_ref();
            if let Some(mode) = language_output_for_menu_id(id) {
                let controller = app.state::<Arc<AppController>>();
                let applied = match controller.set_default_language_output(mode) {
                    Ok(cfg) => cfg.default_language_output,
                    Err(err) => {
                        controller.orchestrator().record_error(mask_sensitive_text(
                            &err.to_string(),
                            controller.home_dirs(),
                        ));
                        controller.get_config().default_language_output
                    }
                };
                sync_language_output_checks(app, &applied, true);
                emit_status_events(app, &controller);
                return;
            }
            match id {
                MENU_OPEN_SETTINGS => {
                    reveal_main_window(app, Some(SETTINGS_FIRST_TAB));
                }
                MENU_QUICK_REGISTER => {
                    let controller = Arc::clone(&app.state::<Arc<AppController>>());
                    let app_handle = app.clone();
                    std::thread::spawn(move || {
                        let ctx = controller.prepare_quick_register(false);
                        open_quick_glossary_window(&app_handle, &ctx);
                    });
                }
                MENU_RELOAD_MODEL => {
                    let controller = app.state::<Arc<AppController>>();
                    let _ = controller.reload_model();
                    emit_status_events(app, &controller);
                }
                MENU_RELOAD_TRANSLATION_MODEL => {
                    let controller = Arc::clone(&app.state::<Arc<AppController>>());
                    let app_handle = app.clone();
                    // llama-server startup and health polling can take seconds; keep the
                    // main thread (tray/UI event loop) responsive.
                    std::thread::spawn(move || {
                        let _ = controller.reload_translation_model();
                        emit_status_events(&app_handle, &controller);
                    });
                }
                MENU_OPEN_HISTORY => {
                    reveal_main_window(app, Some("history"));
                }
                MENU_QUIT => {
                    if let Some(controller) = app.try_state::<Arc<AppController>>() {
                        controller.shutdown_translation_engine();
                    }
                    app.exit(0);
                }
                _ => {}
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_menu_ids_map_to_modes() {
        assert_eq!(
            language_output_for_menu_id(MENU_OUTPUT_JAPANESE_ONLY),
            Some(LanguageOutputMode::JapaneseOnly)
        );
        assert_eq!(
            language_output_for_menu_id(MENU_OUTPUT_ENGLISH_ONLY),
            Some(LanguageOutputMode::EnglishTranslationOnly)
        );
        assert_eq!(
            language_output_for_menu_id(MENU_OUTPUT_BILINGUAL),
            Some(LanguageOutputMode::BilingualJaEn)
        );
        assert_eq!(language_output_for_menu_id(MENU_QUIT), None);
    }
}
