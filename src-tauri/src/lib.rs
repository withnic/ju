//! ju application library boundary (Presentation and Infra layers).

pub mod infra;
pub mod presentation;

pub use ju_core;

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use global_hotkey::{GlobalHotKeyEvent, HotKeyState};
use ju_core::features::config::model::ScreenPoint;
use ju_core::features::glossary::model::VoiceGlossary;
use ju_core::shared::error::{JuError, JuResult};
use tauri::{AppHandle, Emitter, Manager, RunEvent, WindowEvent};

use crate::infra::audio_capture::CpalAudioCapture;
use crate::infra::glossary_watcher::{
    load_glossary_file, GlossaryReloadEvent, GlossaryWatcher, ThreadedDebounceScheduler,
};
use crate::infra::http_client::ReqwestEndpointClient;
use crate::infra::orchestrator::{AppState, Orchestrator};
use crate::infra::os_adapter::{
    from_global_hotkey_state, parse_hotkey_binding, validate_quick_register_hotkey,
    GlobalHotkeyRegistrar, HotkeyKeyEvent, NativeOsAdapter, TokioDelayScheduler, AUTOSTART_ARG,
};
use crate::infra::storage::{validate_existing_file_path, AppStorage};
use crate::infra::translation_engine::LlamaServerTranslationEngine;
use crate::infra::whisper_engine::{normalize_native_path, WhisperRsEngine};
use crate::infra::SystemClock;
use crate::presentation::badge::{
    sync_badge_size, BadgeMoveTracker, BadgeSizeState, BADGE_MOVED_EVENT, BADGE_MOVE_SAVE_DELAY,
};
use crate::presentation::commands::{
    add_app_to_mode, add_glossary_mode, add_glossary_term, check_glossary_aliases,
    get_app_candidates, get_quick_register_context, list_glossary_modes, list_glossary_terms,
    remove_app_from_mode, remove_glossary_alias, remove_glossary_mode, remove_glossary_term,
    GLOSSARY_UPDATED_EVENT,
};
use crate::presentation::commands::{
    clear_training_log, delete_training_stock, emit_status_events, export_training_data,
    get_available_model_presets, get_config, get_diagnostics, get_glossary_summary, get_history,
    get_installed_models, get_status, get_training_audio, get_training_log, get_training_summary,
    install_llama_server, install_model, list_input_devices, list_output_devices,
    list_training_stock, pick_export_dir, pick_glossary_file, pick_llama_server_file,
    pick_model_file, pick_translation_model_file, play_training_audio, reload_model,
    reload_translation_model, save_config, set_default_language_output, show_window_on_launch,
    stock_utterance, stop_training_audio, unload_translation_model, update_training_stock,
    AppController, GlossaryReloader, HotkeyReloader,
};
use crate::presentation::{collect_env_home_dirs, mask_sensitive_text};

thread_local! {
    static MAIN_HOTKEY_REGISTRAR: RefCell<Option<GlobalHotkeyRegistrar>> = const { RefCell::new(None) };
}

#[derive(Debug, Default, Clone, Copy)]
struct RegisteredHotkeyIds {
    recording: Option<u32>,
    quick_register: Option<u32>,
}

struct TauriHotkeyReloader {
    app: AppHandle,
    orchestrator: Arc<Orchestrator>,
    hotkey_events: mpsc::Sender<HotkeyKeyEvent>,
    hotkey_ids: Arc<Mutex<RegisteredHotkeyIds>>,
    home_dirs: Vec<String>,
}

fn ensure_main_hotkey_registrar(
    slot: &mut Option<GlobalHotkeyRegistrar>,
    hotkey_events: mpsc::Sender<HotkeyKeyEvent>,
) -> JuResult<&mut GlobalHotkeyRegistrar> {
    if slot.is_none() {
        *slot = Some(
            GlobalHotkeyRegistrar::new()?.with_modifier_callback(Arc::new(move |ev| {
                let _ = hotkey_events.send(ev);
            })),
        );
    }
    slot.as_mut()
        .ok_or_else(|| JuError::OutputError("hotkey registrar missing".to_string()))
}

impl HotkeyReloader for TauriHotkeyReloader {
    fn register_hotkey(&self, spec: &str) -> JuResult<()> {
        parse_hotkey_binding(spec)?;
        let spec_owned = spec.to_string();
        let hotkey_events = self.hotkey_events.clone();
        let hotkey_ids = Arc::clone(&self.hotkey_ids);
        let app = self.app.clone();
        let orchestrator = Arc::clone(&self.orchestrator);
        let home_dirs = self.home_dirs.clone();
        self.app
            .run_on_main_thread(move || {
                let res = MAIN_HOTKEY_REGISTRAR.with(|slot| -> JuResult<Option<u32>> {
                    let mut guard = slot.borrow_mut();
                    let registrar = ensure_main_hotkey_registrar(&mut guard, hotkey_events)?;
                    registrar.register(&spec_owned)
                });
                match res {
                    Ok(id) => {
                        let mut ids = hotkey_ids.lock().unwrap_or_else(|e| e.into_inner());
                        ids.recording = id;
                    }
                    Err(err) => {
                        orchestrator
                            .record_error(mask_sensitive_text(&err.to_string(), &home_dirs));
                        if let Some(controller) = app.try_state::<Arc<AppController>>() {
                            emit_status_events(&app, &controller);
                        }
                    }
                }
            })
            .map_err(|err| JuError::OutputError(format!("failed to schedule hotkey update: {err}")))
    }

    fn register_quick_register_hotkey(&self, spec: &str) -> JuResult<()> {
        validate_quick_register_hotkey(spec)?;
        let spec_owned = spec.to_string();
        let hotkey_events = self.hotkey_events.clone();
        let hotkey_ids = Arc::clone(&self.hotkey_ids);
        let app = self.app.clone();
        let orchestrator = Arc::clone(&self.orchestrator);
        let home_dirs = self.home_dirs.clone();
        self.app
            .run_on_main_thread(move || {
                let res = MAIN_HOTKEY_REGISTRAR.with(|slot| -> JuResult<Option<u32>> {
                    let mut guard = slot.borrow_mut();
                    let registrar = ensure_main_hotkey_registrar(&mut guard, hotkey_events)?;
                    registrar.register_quick_register(&spec_owned)
                });
                match res {
                    Ok(id) => {
                        let mut ids = hotkey_ids.lock().unwrap_or_else(|e| e.into_inner());
                        ids.quick_register = id;
                    }
                    Err(err) => {
                        orchestrator.record_non_fatal_error(mask_sensitive_text(
                            &err.to_string(),
                            &home_dirs,
                        ));
                    }
                }
                if let Some(controller) = app.try_state::<Arc<AppController>>() {
                    emit_status_events(&app, &controller);
                }
            })
            .map_err(|err| {
                JuError::OutputError(format!(
                    "failed to schedule quick-register hotkey update: {err}"
                ))
            })
    }
}

struct TauriGlossaryReloader {
    app: AppHandle,
    watcher: Mutex<Option<GlossaryWatcher>>,
    orchestrator: Arc<Orchestrator>,
    home_dirs: Vec<String>,
}

impl TauriGlossaryReloader {
    fn start_watching(&self, path: &str) -> JuResult<VoiceGlossary> {
        let app = self.app.clone();
        let orchestrator = Arc::clone(&self.orchestrator);
        let home_dirs = self.home_dirs.clone();
        let watcher = GlossaryWatcher::start(
            path,
            Duration::from_millis(200),
            Arc::new(ThreadedDebounceScheduler::new()),
            move |event| match event {
                GlossaryReloadEvent::Reloaded(glossary) => {
                    orchestrator.update_glossary(glossary);
                    let _ = app.emit(GLOSSARY_UPDATED_EVENT, ());
                }
                GlossaryReloadEvent::Error(err) => {
                    orchestrator.record_error(mask_sensitive_text(&err.to_string(), &home_dirs));
                }
            },
        )?;
        let initial = watcher.current_glossary();
        let mut guard = self
            .watcher
            .lock()
            .map_err(|_| JuError::OutputError("glossary watcher slot lock poisoned".to_string()))?;
        *guard = Some(watcher);
        Ok(initial)
    }
}

impl GlossaryReloader for TauriGlossaryReloader {
    fn reload_glossary_path(&self, path: &str) -> JuResult<VoiceGlossary> {
        self.start_watching(path)
    }

    fn stop_watching(&self) -> JuResult<()> {
        let mut guard = self
            .watcher
            .lock()
            .map_err(|_| JuError::OutputError("glossary watcher slot lock poisoned".to_string()))?;
        *guard = None;
        Ok(())
    }
}

fn spawn_hotkey_event_listener(
    app: AppHandle,
    orchestrator: Arc<Orchestrator>,
    hotkey_ids: Arc<Mutex<RegisteredHotkeyIds>>,
) -> mpsc::Sender<HotkeyKeyEvent> {
    let (events, receiver) = mpsc::channel();
    let rec_orchestrator = Arc::clone(&orchestrator);
    std::thread::spawn(move || {
        while let Ok(event) = receiver.recv() {
            if rec_orchestrator.loaded_model_path().is_none() {
                continue;
            }
            let _ = rec_orchestrator.handle_hotkey_event(event);
        }
    });
    let global_events = events.clone();
    std::thread::spawn(move || {
        for event in GlobalHotKeyEvent::receiver() {
            let ids = *hotkey_ids.lock().unwrap_or_else(|e| e.into_inner());
            if Some(event.id) == ids.quick_register {
                if event.state == HotKeyState::Pressed
                    && matches!(orchestrator.state(), AppState::Idle)
                {
                    if let Some(controller) = app.try_state::<Arc<AppController>>() {
                        let controller = Arc::clone(&controller);
                        let app_handle = app.clone();
                        std::thread::spawn(move || {
                            let ctx = controller.prepare_quick_register(true);
                            presentation::tray::open_quick_glossary_window(&app_handle, &ctx);
                        });
                    }
                }
                continue;
            }
            if Some(event.id) == ids.recording
                && global_events
                    .send(from_global_hotkey_state(event.state))
                    .is_err()
            {
                break;
            }
        }
    });
    events
}

fn spawn_recording_elapsed_ticker(
    runtime: &tokio::runtime::Handle,
    orchestrator: Arc<Orchestrator>,
    notify: Arc<tokio::sync::Notify>,
) {
    runtime.spawn(async move {
        loop {
            while matches!(orchestrator.state(), AppState::Recording { .. }) {
                tokio::time::sleep(Duration::from_millis(250)).await;
                let _ = orchestrator.poll_recording_elapsed();
            }
            notify.notified().await;
        }
    });
}

/// Loads the configured Whisper model on a background thread so model I/O and CUDA/Metal
/// initialization never block Tauri setup or WebView initialization, then notifies the UI.
/// Saves a dragged badge position once moves have been quiet for [`BADGE_MOVE_SAVE_DELAY`].
fn schedule_badge_drag_save(app: AppHandle, point: ScreenPoint) {
    let Some(ticket) = app
        .try_state::<BadgeMoveTracker>()
        .and_then(|tracker| tracker.on_moved(point))
    else {
        return;
    };
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(BADGE_MOVE_SAVE_DELAY).await;
        let Some(point) = app.state::<BadgeMoveTracker>().take_if_latest(ticket) else {
            return;
        };
        let Some(controller) = app.try_state::<Arc<AppController>>() else {
            return;
        };
        match controller.save_badge_drag_position(point) {
            Ok(()) => {
                let _ = app.emit(BADGE_MOVED_EVENT, point);
            }
            Err(err) => controller.orchestrator().record_error(mask_sensitive_text(
                &err.to_string(),
                controller.home_dirs(),
            )),
        }
    });
}

fn spawn_input_preparation(app: AppHandle, controller: Arc<AppController>) {
    std::thread::spawn(move || {
        let orchestrator = controller.orchestrator();
        let audio = orchestrator.prepare_startup_audio();
        if controller.get_config().model_path.trim().is_empty() {
            orchestrator.record_error_if_inactive("設定画面で Whisper モデルを指定してください");
        } else {
            let _ = controller.load_model_on_startup();
        }
        if let Err(err) = audio {
            orchestrator.record_error_if_inactive(mask_sensitive_text(
                &err.to_string(),
                controller.home_dirs(),
            ));
        }
        orchestrator.finish_startup();
        emit_status_events(&app, &controller);
    });
}

/// Loads the configured translation model on a background thread so `llama-server` startup and
/// health polling never block application startup, then notifies the UI of the result.
fn spawn_initial_translation_model_load(app: AppHandle, controller: Arc<AppController>) {
    if controller
        .get_config()
        .translation_model_path
        .trim()
        .is_empty()
    {
        return;
    }
    std::thread::spawn(move || {
        // Startup-safe path: never clears/restores unrelated errors and never interrupts a
        // recording session that started while llama-server was booting.
        let _ = controller.load_translation_model_on_startup();
        emit_status_events(&app, &controller);
    });
}

/// Resolves `~/.toranomaki/voice-glossary.yaml` when present as a regular non-symlink file.
pub fn detect_default_toranomaki_glossary_path(home_dirs: &[String]) -> Option<String> {
    for home in home_dirs {
        let trimmed = home.trim();
        if trimmed.is_empty() {
            continue;
        }
        let candidate = PathBuf::from(trimmed)
            .join(".toranomaki")
            .join("voice-glossary.yaml");
        let Some(candidate_str) = candidate.to_str() else {
            continue;
        };
        if let Ok(canonical) = validate_existing_file_path(candidate_str, "glossary_path") {
            return Some(normalize_native_path(&canonical));
        }
    }
    None
}

/// Starts the Tauri v2 desktop application with system tray, status badge, and settings UI.
pub fn run() -> JuResult<()> {
    // Show through Tauri, not raw Win32, so the close-to-hide state stays in sync. ADR-001
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            if !args.iter().any(|arg| arg == AUTOSTART_ARG) {
                presentation::tray::reveal_main_window(app, None);
            }
        }))
        .setup(|app| {
            let data_dir = app.path().app_data_dir()?;
            let storage = AppStorage::new(data_dir).map_err(|e| e.to_string())?;
            let mut config = storage.load_or_init_config().map_err(|e| e.to_string())?;
            let home_dirs = collect_env_home_dirs();
            if config.glossary_path.trim().is_empty() {
                if let Some(detected_glossary) = detect_default_toranomaki_glossary_path(&home_dirs)
                {
                    config.glossary_path = detected_glossary;
                }
            }

            let mut startup_errors: Vec<String> = Vec::new();
            let initial_glossary = if config.glossary_path.trim().is_empty() {
                VoiceGlossary::default()
            } else {
                match load_glossary_file(&config.glossary_path) {
                    Ok(g) => g,
                    Err(err) => {
                        startup_errors.push(err.to_string());
                        VoiceGlossary::default()
                    }
                }
            };

            let runtime_handle =
                tauri::async_runtime::block_on(async { tokio::runtime::Handle::current() });
            let delay_scheduler = Arc::new(TokioDelayScheduler::new(runtime_handle.clone()));
            let endpoint_client =
                Arc::new(ReqwestEndpointClient::new().map_err(|e| e.to_string())?);
            let audio_capture = Arc::new(Mutex::new(CpalAudioCapture::new()));
            let whisper_engine = Arc::new(Mutex::new(WhisperRsEngine::new()));
            let translation_engine = Arc::new(Mutex::new(LlamaServerTranslationEngine::new()));
            let os_adapter = Arc::new(NativeOsAdapter::new());
            let clock = Arc::new(SystemClock::new());

            let orchestrator = Arc::new(
                Orchestrator::new(
                    storage,
                    config.clone(),
                    initial_glossary,
                    audio_capture,
                    whisper_engine,
                    translation_engine,
                    os_adapter,
                    endpoint_client,
                    delay_scheduler,
                    clock,
                    Some(runtime_handle.clone()),
                )
                .map_err(|e| e.to_string())?,
            );
            orchestrator.begin_startup();
            orchestrator.run_training_startup_maintenance();

            let exe_path = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("ju"));

            let hotkey_ids = Arc::new(Mutex::new(RegisteredHotkeyIds::default()));
            let hotkey_events = spawn_hotkey_event_listener(
                app.handle().clone(),
                Arc::clone(&orchestrator),
                Arc::clone(&hotkey_ids),
            );
            let hotkey_reloader: Arc<dyn HotkeyReloader> = Arc::new(TauriHotkeyReloader {
                app: app.handle().clone(),
                orchestrator: Arc::clone(&orchestrator),
                hotkey_events: hotkey_events.clone(),
                hotkey_ids: Arc::clone(&hotkey_ids),
                home_dirs: home_dirs.clone(),
            });
            let glossary_reloader = Arc::new(TauriGlossaryReloader {
                app: app.handle().clone(),
                watcher: Mutex::new(None),
                orchestrator: Arc::clone(&orchestrator),
                home_dirs: home_dirs.clone(),
            });

            let controller = Arc::new(
                AppController::new(Arc::clone(&orchestrator), exe_path, home_dirs.clone())
                    .with_launched_at_login(std::env::args().any(|arg| arg == AUTOSTART_ARG))
                    .with_reloaders(
                        Some(hotkey_reloader),
                        Some(Arc::clone(&glossary_reloader) as Arc<dyn GlossaryReloader>),
                    ),
            );
            // Manage controller as early as possible so WebView invoke calls never race `setup()`.
            app.manage(Arc::clone(&controller));

            if let Err(err) = controller.reconcile_startup_registration() {
                startup_errors.push(err.to_string());
            }

            if !config.glossary_path.trim().is_empty() {
                if let Err(err) = glossary_reloader.start_watching(&config.glossary_path) {
                    startup_errors.push(err.to_string());
                }
            }

            let mut quick_hotkey_err: Option<String> = None;
            let initial_hotkey_res = MAIN_HOTKEY_REGISTRAR.with(|slot| -> JuResult<()> {
                let mut guard = slot.borrow_mut();
                let mut registrar =
                    GlobalHotkeyRegistrar::new()?.with_modifier_callback(Arc::new(move |ev| {
                        let _ = hotkey_events.send(ev);
                    }));
                let rec_id = registrar.register(&config.hotkey)?;
                let mut ids = hotkey_ids.lock().unwrap_or_else(|e| e.into_inner());
                ids.recording = rec_id;
                match registrar.register_quick_register(&config.quick_register_hotkey) {
                    Ok(quick_id) => ids.quick_register = quick_id,
                    Err(err) => {
                        ids.quick_register = None;
                        quick_hotkey_err = Some(err.to_string());
                    }
                }
                *guard = Some(registrar);
                Ok(())
            });
            if let Err(err) = initial_hotkey_res {
                startup_errors.push(err.to_string());
            }

            if let Some(first_err) = startup_errors.into_iter().next() {
                orchestrator.record_error_if_inactive(mask_sensitive_text(&first_err, &home_dirs));
            } else if let Some(err_msg) = quick_hotkey_err {
                orchestrator.record_non_fatal_error(mask_sensitive_text(&err_msg, &home_dirs));
            }

            let recording_notify = Arc::new(tokio::sync::Notify::new());
            let listener_app = app.handle().clone();
            let listener_controller = Arc::downgrade(&controller);
            let listener_notify = Arc::clone(&recording_notify);
            orchestrator.on_state_change(Arc::new(move |state| {
                if matches!(state, AppState::Recording { .. }) {
                    listener_notify.notify_one();
                }
                if let Some(ctrl) = listener_controller.upgrade() {
                    sync_badge_size(&listener_app, &state, &ctrl.get_config());
                    emit_status_events(&listener_app, &ctrl);
                }
            }));

            spawn_recording_elapsed_ticker(
                &runtime_handle,
                Arc::clone(&orchestrator),
                recording_notify,
            );

            presentation::tray::setup_tray(app)?;
            app.manage(BadgeMoveTracker::default());
            app.manage(BadgeSizeState::default());
            sync_badge_size(app.handle(), &orchestrator.state(), &config);
            emit_status_events(app.handle(), &controller);
            spawn_input_preparation(app.handle().clone(), Arc::clone(&controller));
            spawn_initial_translation_model_load(app.handle().clone(), Arc::clone(&controller));

            Ok(())
        })
        .on_window_event(|window, event| match event {
            WindowEvent::CloseRequested { api, .. } => {
                if window.label() == "main" || window.label() == "quick-glossary" {
                    api.prevent_close();
                    let _ = window.hide();
                } else if window.label() == "badge" {
                    api.prevent_close();
                }
            }
            WindowEvent::Moved(pos) if window.label() == "badge" => {
                schedule_badge_drag_save(
                    window.app_handle().clone(),
                    ScreenPoint { x: pos.x, y: pos.y },
                );
            }
            _ => {}
        })
        .invoke_handler(tauri::generate_handler![
            get_config,
            save_config,
            reload_model,
            get_installed_models,
            get_available_model_presets,
            install_model,
            install_llama_server,
            pick_model_file,
            pick_glossary_file,
            list_input_devices,
            list_output_devices,
            get_glossary_summary,
            get_history,
            get_diagnostics,
            get_status,
            show_window_on_launch,
            reload_translation_model,
            unload_translation_model,
            set_default_language_output,
            pick_translation_model_file,
            pick_llama_server_file,
            get_training_log,
            clear_training_log,
            stock_utterance,
            list_training_stock,
            update_training_stock,
            delete_training_stock,
            get_training_audio,
            play_training_audio,
            stop_training_audio,
            get_training_summary,
            pick_export_dir,
            export_training_data,
            list_glossary_terms,
            list_glossary_modes,
            check_glossary_aliases,
            add_glossary_term,
            remove_glossary_term,
            remove_glossary_alias,
            add_glossary_mode,
            remove_glossary_mode,
            add_app_to_mode,
            remove_app_from_mode,
            get_app_candidates,
            get_quick_register_context
        ]);

    let app = builder
        .build(tauri::generate_context!())
        .map_err(|err| JuError::OutputError(format!("Tauri runtime error: {err}")))?;
    app.run(|app_handle, event| {
        if let RunEvent::Exit = event {
            // Resident threads keep `Arc<Orchestrator>` alive, so `Drop` never runs on exit;
            // stop the `llama-server` child process explicitly.
            if let Some(controller) = app_handle.try_state::<Arc<AppController>>() {
                controller.stop_training_audio();
                controller.shutdown_translation_engine();
            }
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::detect_default_toranomaki_glossary_path;

    #[test]
    fn detect_default_toranomaki_glossary_path_finds_regular_file_and_skips_missing() {
        let missing_dir = tempfile::tempdir().expect("missing tempdir");
        assert_eq!(
            detect_default_toranomaki_glossary_path(&[missing_dir
                .path()
                .to_string_lossy()
                .into_owned()]),
            None
        );

        let home_dir = tempfile::tempdir().expect("home tempdir");
        let toranomaki_dir = home_dir.path().join(".toranomaki");
        std::fs::create_dir_all(&toranomaki_dir).expect("create .toranomaki");
        let glossary_file = toranomaki_dir.join("voice-glossary.yaml");
        std::fs::write(&glossary_file, "terms: []\n").expect("write glossary");

        let detected = detect_default_toranomaki_glossary_path(&[
            missing_dir.path().to_string_lossy().into_owned(),
            home_dir.path().to_string_lossy().into_owned(),
        ])
        .expect("should detect .toranomaki/voice-glossary.yaml");

        let expected = crate::infra::whisper_engine::normalize_native_path(
            &std::fs::canonicalize(&glossary_file).expect("canonicalize"),
        );
        assert_eq!(detected, expected);
    }
}
