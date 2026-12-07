use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ju_core::features::glossary::model::VoiceGlossary;
use ju_core::features::glossary::service::parse_glossary_yaml;
use ju_core::shared::error::{JuError, JuResult};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use crate::infra::storage::validate_existing_file_path;

/// Event emitted when `voice-glossary.yaml` is reloaded or fails to reload.
#[derive(Debug, Clone, PartialEq)]
pub enum GlossaryReloadEvent {
    Reloaded(VoiceGlossary),
    Error(JuError),
}

/// Abstracts debounce scheduling so tests can avoid real-time sleeps.
pub trait DebounceScheduler: Send + Sync + 'static {
    fn schedule(&self, delay: Duration, task: Box<dyn FnOnce() + Send + 'static>);
}

/// Executes scheduled tasks immediately on the caller thread without sleeping.
#[derive(Debug, Default)]
pub struct ImmediateDebounceScheduler;

impl DebounceScheduler for ImmediateDebounceScheduler {
    fn schedule(&self, _delay: Duration, task: Box<dyn FnOnce() + Send + 'static>) {
        task();
    }
}

struct PendingTask {
    deadline: Instant,
    task: Box<dyn FnOnce() + Send + 'static>,
}

struct SchedulerState {
    pending: Option<PendingTask>,
    shutdown: bool,
}

/// Coalescing debounce scheduler backed by a single worker thread.
pub struct ThreadedDebounceScheduler {
    state: Arc<(Mutex<SchedulerState>, Condvar)>,
    worker: Option<JoinHandle<()>>,
}

impl ThreadedDebounceScheduler {
    /// Creates and starts a new background debounce scheduler.
    pub fn new() -> Self {
        let state = Arc::new((
            Mutex::new(SchedulerState {
                pending: None,
                shutdown: false,
            }),
            Condvar::new(),
        ));
        let worker_state = Arc::clone(&state);
        let worker = std::thread::spawn(move || {
            let (lock, cvar) = &*worker_state;
            loop {
                let mut guard = match lock.lock() {
                    Ok(g) => g,
                    Err(poisoned) => poisoned.into_inner(),
                };

                loop {
                    if guard.shutdown {
                        return;
                    }

                    match guard.pending.take() {
                        None => {
                            guard = match cvar.wait(guard) {
                                Ok(g) => g,
                                Err(poisoned) => poisoned.into_inner(),
                            };
                        }
                        Some(pending) => {
                            let now = Instant::now();
                            if now >= pending.deadline {
                                drop(guard);
                                (pending.task)();
                                break;
                            }
                            let wait_dur = pending.deadline.saturating_duration_since(now);
                            guard.pending = Some(pending);
                            let (next_guard, _) = match cvar.wait_timeout(guard, wait_dur) {
                                Ok(res) => res,
                                Err(poisoned) => poisoned.into_inner(),
                            };
                            guard = next_guard;
                        }
                    }
                }
            }
        });

        Self {
            state,
            worker: Some(worker),
        }
    }
}

impl Default for ThreadedDebounceScheduler {
    fn default() -> Self {
        Self::new()
    }
}

impl DebounceScheduler for ThreadedDebounceScheduler {
    fn schedule(&self, delay: Duration, task: Box<dyn FnOnce() + Send + 'static>) {
        let (lock, cvar) = &*self.state;
        let mut guard = match lock.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if !guard.shutdown {
            guard.pending = Some(PendingTask {
                deadline: Instant::now() + delay,
                task,
            });
            cvar.notify_all();
        }
    }
}

impl Drop for ThreadedDebounceScheduler {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.state;
        if let Ok(mut guard) = lock.lock() {
            guard.shutdown = true;
            guard.pending = None;
            cvar.notify_all();
        }
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

/// Validates, reads, and parses a `voice-glossary.yaml` file.
pub fn load_glossary_file(path: &str) -> JuResult<VoiceGlossary> {
    let canonical = validate_existing_file_path(path, "glossary_path")?;
    read_and_parse_canonical_glossary(&canonical)
}

fn read_and_parse_canonical_glossary(canonical_path: &Path) -> JuResult<VoiceGlossary> {
    let raw_yaml = std::fs::read_to_string(canonical_path).map_err(|err| {
        JuError::GlossaryParseError(format!("failed to read glossary file: {err}"))
    })?;
    parse_glossary_yaml(&raw_yaml)
}

type ReloadCallback = Arc<dyn Fn(GlossaryReloadEvent) + Send + Sync + 'static>;

fn reload_and_notify(
    raw_path: &str,
    glossary_state: &Arc<RwLock<VoiceGlossary>>,
    on_event: &ReloadCallback,
) {
    let result = load_glossary_file(raw_path);
    match result {
        Ok(updated) => {
            if let Ok(mut guard) = glossary_state.write() {
                *guard = updated.clone();
            }
            on_event(GlossaryReloadEvent::Reloaded(updated));
        }
        Err(err) => {
            // Preserve the last valid glossary on parse or validation errors.
            on_event(GlossaryReloadEvent::Error(err));
        }
    }
}

fn is_relevant_event(event: &Event, target_file_name: &OsString) -> bool {
    let kind_matches = matches!(
        event.kind,
        EventKind::Create(_) | EventKind::Modify(_) | EventKind::Any
    );
    if !kind_matches {
        return false;
    }
    event.paths.iter().any(|path| {
        path.file_name()
            .is_some_and(|name| name == target_file_name)
    })
}

/// Watches `voice-glossary.yaml` for updates and hot-reloads valid glossaries
/// while preserving the last valid glossary when invalid YAML is encountered.
pub struct GlossaryWatcher {
    raw_path: String,
    canonical_path: PathBuf,
    current: Arc<RwLock<VoiceGlossary>>,
    on_event: ReloadCallback,
    _watcher: RecommendedWatcher,
}

impl GlossaryWatcher {
    /// Validates and loads the initial glossary at `path`, then begins watching its
    /// parent directory for updates using `debounce_delay` and `scheduler`.
    pub fn start<F>(
        path: &str,
        debounce_delay: Duration,
        scheduler: Arc<dyn DebounceScheduler>,
        on_event: F,
    ) -> JuResult<Self>
    where
        F: Fn(GlossaryReloadEvent) + Send + Sync + 'static,
    {
        let canonical_path = validate_existing_file_path(path, "glossary_path")?;
        let initial_glossary = read_and_parse_canonical_glossary(&canonical_path)?;
        let current = Arc::new(RwLock::new(initial_glossary));
        let callback: ReloadCallback = Arc::new(on_event);

        let parent_dir = canonical_path.parent().ok_or_else(|| {
            JuError::ValidationError("glossary_path must have a parent directory".to_string())
        })?;
        let target_file_name = canonical_path
            .file_name()
            .ok_or_else(|| {
                JuError::ValidationError("glossary_path must include a file name".to_string())
            })?
            .to_os_string();

        let raw_path_owned = path.to_string();
        let watcher_raw_path = raw_path_owned.clone();
        let watcher_glossary = Arc::clone(&current);
        let watcher_callback = Arc::clone(&callback);
        let watcher_scheduler = Arc::clone(&scheduler);

        let mut watcher = notify::recommended_watcher(move |res: notify::Result<Event>| {
            let Ok(event) = res else {
                return;
            };
            if !is_relevant_event(&event, &target_file_name) {
                return;
            }
            let raw_path_for_task = watcher_raw_path.clone();
            let state_for_task = Arc::clone(&watcher_glossary);
            let cb_for_task = Arc::clone(&watcher_callback);
            watcher_scheduler.schedule(
                debounce_delay,
                Box::new(move || {
                    reload_and_notify(&raw_path_for_task, &state_for_task, &cb_for_task);
                }),
            );
        })
        .map_err(|err| JuError::OutputError(format!("failed to create glossary watcher: {err}")))?;

        watcher
            .watch(parent_dir, RecursiveMode::NonRecursive)
            .map_err(|err| {
                JuError::OutputError(format!("failed to watch glossary directory: {err}"))
            })?;

        Ok(Self {
            raw_path: raw_path_owned,
            canonical_path,
            current,
            on_event: callback,
            _watcher: watcher,
        })
    }

    /// Returns a snapshot of the most recently loaded valid [`VoiceGlossary`].
    pub fn current_glossary(&self) -> VoiceGlossary {
        match self.current.read() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// Returns the canonicalized path of the watched glossary file.
    pub fn watched_path(&self) -> &Path {
        &self.canonical_path
    }

    /// Triggers an immediate synchronous reload of the watched glossary file.
    pub fn trigger_reload(&self) {
        reload_and_notify(&self.raw_path, &self.current, &self.on_event);
    }
}
