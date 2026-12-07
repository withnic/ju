use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyManager, HotKeyState};
use ju_core::features::config::model::{PasteShortcut, RecordingTriggerMode};
use ju_core::features::routing::model::TargetOs;
use ju_core::shared::error::{JuError, JuResult};

/// Schedules a delayed task such as clipboard restoration after pasting.
pub trait DelayScheduler: Send + Sync + 'static {
    fn schedule(&self, delay: Duration, task: Box<dyn FnOnce() + Send + 'static>);
}

/// Spawns a background thread that sleeps for `delay` before running the task.
#[derive(Debug, Default, Clone, Copy)]
pub struct ThreadDelayScheduler;

impl DelayScheduler for ThreadDelayScheduler {
    fn schedule(&self, delay: Duration, task: Box<dyn FnOnce() + Send + 'static>) {
        if delay.is_zero() {
            task();
            return;
        }
        std::thread::spawn(move || {
            std::thread::sleep(delay);
            task();
        });
    }
}

/// Schedules delayed tasks on a Tokio runtime without blocking the caller thread.
#[derive(Debug, Clone)]
pub struct TokioDelayScheduler {
    handle: tokio::runtime::Handle,
}

impl TokioDelayScheduler {
    /// Creates a [`TokioDelayScheduler`] bound to the given runtime handle.
    pub fn new(handle: tokio::runtime::Handle) -> Self {
        Self { handle }
    }
}

impl DelayScheduler for TokioDelayScheduler {
    fn schedule(&self, delay: Duration, task: Box<dyn FnOnce() + Send + 'static>) {
        self.handle.spawn(async move {
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            task();
        });
    }
}

/// Executes delayed tasks immediately without sleeping (useful in synchronous unit tests).
#[derive(Debug, Default, Clone, Copy)]
pub struct ImmediateDelayScheduler;

impl DelayScheduler for ImmediateDelayScheduler {
    fn schedule(&self, _delay: Duration, task: Box<dyn FnOnce() + Send + 'static>) {
        task();
    }
}

type PendingDelayedTask = (Duration, Box<dyn FnOnce() + Send + 'static>);

/// Captures delayed tasks in memory so integration tests can inspect delays and flush manually
/// without waiting in real time.
#[derive(Default)]
pub struct ManualDelayScheduler {
    tasks: Mutex<Vec<PendingDelayedTask>>,
}

impl ManualDelayScheduler {
    /// Creates an empty [`ManualDelayScheduler`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the requested delay durations for all currently queued tasks.
    pub fn pending_delays(&self) -> Vec<Duration> {
        match self.tasks.lock() {
            Ok(guard) => guard.iter().map(|(delay, _)| *delay).collect(),
            Err(poisoned) => poisoned
                .into_inner()
                .iter()
                .map(|(delay, _)| *delay)
                .collect(),
        }
    }

    /// Returns the number of queued tasks waiting to be flushed.
    pub fn pending_count(&self) -> usize {
        match self.tasks.lock() {
            Ok(guard) => guard.len(),
            Err(poisoned) => poisoned.into_inner().len(),
        }
    }

    /// Executes all queued tasks in FIFO order.
    pub fn flush(&self) {
        let queued = match self.tasks.lock() {
            Ok(mut guard) => std::mem::take(&mut *guard),
            Err(poisoned) => std::mem::take(&mut *poisoned.into_inner()),
        };
        for (_delay, task) in queued {
            task();
        }
    }
}

impl DelayScheduler for ManualDelayScheduler {
    fn schedule(&self, delay: Duration, task: Box<dyn FnOnce() + Send + 'static>) {
        match self.tasks.lock() {
            Ok(mut guard) => guard.push((delay, task)),
            Err(poisoned) => poisoned.into_inner().push((delay, task)),
        }
    }
}

/// Abstraction over OS-native foreground app inspection, clipboard, paste shortcuts,
/// accessibility permissions, and startup registration.
pub trait OsAdapter: Send + Sync {
    /// Returns the host operating system family.
    fn target_os(&self) -> TargetOs;

    /// Returns the executable or localized name of the current foreground application.
    fn active_app_name(&self) -> JuResult<String>;

    /// Verifies that the OS grants input/accessibility permissions required to paste.
    fn check_accessibility_permission(&self) -> JuResult<()>;

    /// Reads current plain-text contents of the system clipboard, if available.
    fn get_clipboard_text(&self) -> JuResult<Option<String>>;

    /// Writes plain-text contents to the system clipboard.
    fn set_clipboard_text(&self, text: &str) -> JuResult<()>;

    /// Sends the resolved paste keyboard shortcut to the foreground window.
    fn send_paste_shortcut(&self, shortcut: &PasteShortcut) -> JuResult<()>;

    /// Registers or unregisters application auto-start at user login.
    fn set_startup_enabled(&self, enabled: bool, exe_path: &Path) -> JuResult<()>;
}

/// Formats an executable path for `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`
/// wrapped in double quotes to handle paths containing spaces safely.
pub fn format_windows_startup_command(exe_path: &Path) -> JuResult<String> {
    let raw = exe_path.to_str().ok_or_else(|| {
        JuError::ValidationError("startup executable path contains invalid UTF-8".to_string())
    })?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(JuError::ValidationError(
            "startup executable path must not be empty".to_string(),
        ));
    }
    if trimmed.contains('\0') {
        return Err(JuError::ValidationError(
            "startup executable path must not contain NUL bytes".to_string(),
        ));
    }
    if trimmed.contains('"') {
        return Err(JuError::ValidationError(
            "startup executable path must not contain double quotes".to_string(),
        ));
    }
    Ok(format!("\"{trimmed}\""))
}

/// Pastes `text` into the active window and optionally restores the prior clipboard
/// contents after `restore_delay_ms` using `scheduler`.
pub fn paste_with_optional_restore(
    os: Arc<dyn OsAdapter>,
    scheduler: &dyn DelayScheduler,
    text: &str,
    shortcut: &PasteShortcut,
    restore_clipboard: bool,
    restore_delay_ms: u64,
) -> JuResult<()> {
    os.check_accessibility_permission()?;

    let previous_clipboard = if restore_clipboard {
        os.get_clipboard_text().ok().flatten()
    } else {
        None
    };

    os.set_clipboard_text(text)?;
    os.send_paste_shortcut(shortcut)?;

    if restore_clipboard {
        if let Some(previous) = previous_clipboard {
            let os_for_restore = Arc::clone(&os);
            scheduler.schedule(
                Duration::from_millis(restore_delay_ms),
                Box::new(move || {
                    let _ = os_for_restore.set_clipboard_text(&previous);
                }),
            );
        }
    }

    Ok(())
}

/// Production OS adapter implemented with Windows / macOS native APIs, `arboard`, and `enigo`.
#[derive(Debug, Default, Clone, Copy)]
pub struct NativeOsAdapter;

impl NativeOsAdapter {
    /// Creates a new [`NativeOsAdapter`].
    pub fn new() -> Self {
        Self
    }
}

#[cfg(target_os = "windows")]
fn windows_foreground_app_name() -> JuResult<String> {
    use std::path::PathBuf;
    use windows::core::PWSTR;
    use windows::Win32::Foundation::{CloseHandle, MAX_PATH};
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

    // SAFETY: Win32 handles and buffers are checked for null/error and closed before returning.
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return Ok(String::new());
        }

        let mut pid: u32 = 0;
        let _thread_id = GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return Ok(String::new());
        }

        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).map_err(|err| {
            JuError::OutputError(format!("failed to open foreground process {pid}: {err}"))
        })?;

        let mut buf = vec![0u16; MAX_PATH as usize * 4];
        let mut len = buf.len() as u32;
        let query_res = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(handle);

        query_res.map_err(|err| {
            JuError::OutputError(format!(
                "failed to query foreground process image name: {err}"
            ))
        })?;

        let full_path = String::from_utf16_lossy(&buf[..len as usize]);
        let exe_name = PathBuf::from(full_path)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("")
            .to_string();
        Ok(exe_name)
    }
}

#[cfg(target_os = "windows")]
fn windows_set_startup_enabled(enabled: bool, exe_path: &Path) -> JuResult<()> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
        KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
    };

    const RUN_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
    const VALUE_NAME: &str = "ju";

    fn to_wide_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    let command_if_enabled = if enabled {
        Some(format_windows_startup_command(exe_path)?)
    } else {
        None
    };

    let subkey_w = to_wide_null(RUN_SUBKEY);
    let value_name_w = to_wide_null(VALUE_NAME);
    let mut key = HKEY::default();

    // SAFETY: All strings are NUL-terminated UTF-16 buffers and the opened registry key is closed.
    unsafe {
        let open_status = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey_w.as_ptr()),
            0,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut key,
            None,
        );
        if open_status.is_err() {
            return Err(JuError::OutputError(format!(
                "failed to open HKCU Run registry key: {:?}",
                open_status
            )));
        }

        let op_result = if let Some(command) = command_if_enabled {
            let cmd_w = to_wide_null(&command);
            let bytes: Vec<u8> = cmd_w.iter().flat_map(|unit| unit.to_le_bytes()).collect();
            let status =
                RegSetValueExW(key, PCWSTR(value_name_w.as_ptr()), 0, REG_SZ, Some(&bytes));
            if status.is_err() {
                Err(JuError::OutputError(format!(
                    "failed to write startup registry value: {:?}",
                    status
                )))
            } else {
                Ok(())
            }
        } else {
            let status = RegDeleteValueW(key, PCWSTR(value_name_w.as_ptr()));
            if status.is_err() && status != ERROR_FILE_NOT_FOUND {
                Err(JuError::OutputError(format!(
                    "failed to remove startup registry value: {:?}",
                    status
                )))
            } else {
                Ok(())
            }
        };

        let _ = RegCloseKey(key);
        op_result
    }
}

#[cfg(target_os = "macos")]
fn macos_foreground_app_name() -> JuResult<String> {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    use std::ffi::CStr;
    use std::os::raw::c_char;

    // SAFETY: Invokes standard AppKit NSWorkspace / NSRunningApplication / NSString selectors on macOS.
    unsafe {
        let Some(ws_cls) = objc2::runtime::AnyClass::get("NSWorkspace") else {
            return Ok(String::new());
        };
        let ws: *mut AnyObject = msg_send![ws_cls, sharedWorkspace];
        if ws.is_null() {
            return Ok(String::new());
        }
        let app: *mut AnyObject = msg_send![ws, frontmostApplication];
        if app.is_null() {
            return Ok(String::new());
        }
        let name: *mut AnyObject = msg_send![app, localizedName];
        if name.is_null() {
            return Ok(String::new());
        }
        let utf8: *const c_char = msg_send![name, UTF8String];
        if utf8.is_null() {
            return Ok(String::new());
        }
        Ok(CStr::from_ptr(utf8).to_string_lossy().into_owned())
    }
}

#[cfg(target_os = "macos")]
fn macos_check_accessibility_permission() -> JuResult<()> {
    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        fn AXIsProcessTrusted() -> bool;
    }

    // SAFETY: AXIsProcessTrusted takes no arguments and returns a boolean trust flag.
    let trusted = unsafe { AXIsProcessTrusted() };
    if trusted {
        Ok(())
    } else {
        Err(JuError::OutputError(
            "macOS accessibility permission is required to send paste shortcuts".to_string(),
        ))
    }
}

impl OsAdapter for NativeOsAdapter {
    fn target_os(&self) -> TargetOs {
        #[cfg(target_os = "windows")]
        {
            TargetOs::Windows
        }
        #[cfg(target_os = "macos")]
        {
            TargetOs::MacOs
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            TargetOs::Other
        }
    }

    fn active_app_name(&self) -> JuResult<String> {
        #[cfg(target_os = "windows")]
        {
            windows_foreground_app_name()
        }
        #[cfg(target_os = "macos")]
        {
            macos_foreground_app_name()
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            Ok(String::new())
        }
    }

    fn check_accessibility_permission(&self) -> JuResult<()> {
        #[cfg(target_os = "macos")]
        {
            macos_check_accessibility_permission()
        }
        #[cfg(not(target_os = "macos"))]
        {
            Ok(())
        }
    }

    fn get_clipboard_text(&self) -> JuResult<Option<String>> {
        let mut clipboard = arboard::Clipboard::new().map_err(|err| {
            JuError::OutputError(format!("failed to initialize clipboard: {err}"))
        })?;
        match clipboard.get_text() {
            Ok(text) => Ok(Some(text)),
            Err(arboard::Error::ContentNotAvailable) => Ok(None),
            Err(err) => Err(JuError::OutputError(format!(
                "failed to read clipboard text: {err}"
            ))),
        }
    }

    fn set_clipboard_text(&self, text: &str) -> JuResult<()> {
        let mut clipboard = arboard::Clipboard::new().map_err(|err| {
            JuError::OutputError(format!("failed to initialize clipboard: {err}"))
        })?;
        clipboard
            .set_text(text.to_string())
            .map_err(|err| JuError::OutputError(format!("failed to write clipboard text: {err}")))
    }

    fn send_paste_shortcut(&self, shortcut: &PasteShortcut) -> JuResult<()> {
        use enigo::{Direction, Enigo, Key, Keyboard, Settings};

        let mut enigo = Enigo::new(&Settings::default()).map_err(|err| {
            JuError::OutputError(format!("failed to initialize keyboard simulator: {err}"))
        })?;

        let map_err = |err: enigo::InputError| {
            JuError::OutputError(format!("failed to send paste shortcut: {err}"))
        };

        match shortcut {
            PasteShortcut::CtrlV => {
                enigo.key(Key::Control, Direction::Press).map_err(map_err)?;
                let res = enigo.key(Key::Unicode('v'), Direction::Click);
                let rel = enigo.key(Key::Control, Direction::Release);
                res.map_err(map_err)?;
                rel.map_err(map_err)?;
            }
            PasteShortcut::CtrlShiftV => {
                enigo.key(Key::Control, Direction::Press).map_err(map_err)?;
                if let Err(err) = enigo.key(Key::Shift, Direction::Press) {
                    let _ = enigo.key(Key::Control, Direction::Release);
                    return Err(map_err(err));
                }
                let res = enigo.key(Key::Unicode('v'), Direction::Click);
                let rel_shift = enigo.key(Key::Shift, Direction::Release);
                let rel_ctrl = enigo.key(Key::Control, Direction::Release);
                res.map_err(map_err)?;
                rel_shift.map_err(map_err)?;
                rel_ctrl.map_err(map_err)?;
            }
            PasteShortcut::CmdV => {
                enigo.key(Key::Meta, Direction::Press).map_err(map_err)?;
                let res = enigo.key(Key::Unicode('v'), Direction::Click);
                let rel = enigo.key(Key::Meta, Direction::Release);
                res.map_err(map_err)?;
                rel.map_err(map_err)?;
            }
        }

        Ok(())
    }

    fn set_startup_enabled(&self, enabled: bool, exe_path: &Path) -> JuResult<()> {
        #[cfg(target_os = "windows")]
        {
            windows_set_startup_enabled(enabled, exe_path)
        }
        #[cfg(not(target_os = "windows"))]
        {
            if enabled {
                let _ = format_windows_startup_command(exe_path)?;
            }
            Ok(())
        }
    }
}

/// Key transition produced by a global hotkey listener.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyKeyEvent {
    Pressed,
    Released,
}

/// High-level recording action translated from a [`HotkeyKeyEvent`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyAction {
    StartRecording,
    StopRecording,
}

/// Translates raw hotkey press/release events into recording start/stop actions
/// according to [`RecordingTriggerMode`] (`Hold` vs `Toggle`).
#[derive(Debug, Clone)]
pub struct HotkeyTriggerAdapter {
    mode: RecordingTriggerMode,
    active: bool,
}

impl HotkeyTriggerAdapter {
    /// Creates a new [`HotkeyTriggerAdapter`] in the idle state.
    pub fn new(mode: RecordingTriggerMode) -> Self {
        Self {
            mode,
            active: false,
        }
    }

    /// Updates the trigger mode and resets active tracking if needed.
    pub fn set_mode(&mut self, mode: RecordingTriggerMode) {
        self.mode = mode;
    }

    /// Returns the configured [`RecordingTriggerMode`].
    pub fn mode(&self) -> RecordingTriggerMode {
        self.mode.clone()
    }

    /// Returns `true` when the trigger state considers recording active.
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Resets active state to idle (used after errors or external stop).
    pub fn reset(&mut self) {
        self.active = false;
    }

    /// Processes a press or release event and returns a recording transition when triggered.
    pub fn on_event(&mut self, event: HotkeyKeyEvent) -> Option<HotkeyAction> {
        match (&self.mode, event, self.active) {
            (RecordingTriggerMode::Hold, HotkeyKeyEvent::Pressed, false) => {
                self.active = true;
                Some(HotkeyAction::StartRecording)
            }
            (RecordingTriggerMode::Hold, HotkeyKeyEvent::Released, true) => {
                self.active = false;
                Some(HotkeyAction::StopRecording)
            }
            (RecordingTriggerMode::Toggle, HotkeyKeyEvent::Pressed, false) => {
                self.active = true;
                Some(HotkeyAction::StartRecording)
            }
            (RecordingTriggerMode::Toggle, HotkeyKeyEvent::Pressed, true) => {
                self.active = false;
                Some(HotkeyAction::StopRecording)
            }
            _ => None,
        }
    }
}

/// Parses a human-readable hotkey specification (e.g. `"Alt+Space"`, `"Ctrl+Alt+J"`).
pub fn parse_hotkey_spec(spec: &str) -> JuResult<HotKey> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err(JuError::ValidationError(
            "hotkey specification must not be empty".to_string(),
        ));
    }
    trimmed.parse::<HotKey>().map_err(|err| {
        JuError::ValidationError(format!("invalid hotkey specification '{trimmed}': {err}"))
    })
}

/// Converts a `global_hotkey::HotKeyState` into [`HotkeyKeyEvent`].
pub fn from_global_hotkey_state(state: HotKeyState) -> HotkeyKeyEvent {
    match state {
        HotKeyState::Pressed => HotkeyKeyEvent::Pressed,
        HotKeyState::Released => HotkeyKeyEvent::Released,
    }
}

/// Manages registration of a single active global hotkey via `global-hotkey`.
pub struct GlobalHotkeyRegistrar {
    manager: GlobalHotKeyManager,
    registered: Option<HotKey>,
}

impl GlobalHotkeyRegistrar {
    /// Initializes the underlying `GlobalHotKeyManager`.
    pub fn new() -> JuResult<Self> {
        let manager = GlobalHotKeyManager::new().map_err(|err| {
            JuError::OutputError(format!("failed to initialize global hotkey manager: {err}"))
        })?;
        Ok(Self {
            manager,
            registered: None,
        })
    }

    /// Registers `spec` as the active global hotkey, unregistering any previous binding.
    pub fn register(&mut self, spec: &str) -> JuResult<u32> {
        let hotkey = parse_hotkey_spec(spec)?;
        self.unregister()?;
        self.manager.register(hotkey).map_err(|err| {
            JuError::OutputError(format!("failed to register hotkey '{spec}': {err}"))
        })?;
        self.registered = Some(hotkey);
        Ok(hotkey.id())
    }

    /// Unregisters the currently bound global hotkey, if any.
    pub fn unregister(&mut self) -> JuResult<()> {
        if let Some(prev) = self.registered.take() {
            self.manager.unregister(prev).map_err(|err| {
                JuError::OutputError(format!("failed to unregister previous hotkey: {err}"))
            })?;
        }
        Ok(())
    }
}

impl Drop for GlobalHotkeyRegistrar {
    fn drop(&mut self) {
        let _ = self.unregister();
    }
}

/// Thread-safe mock [`OsAdapter`] for deterministic integration tests.
pub struct MockOsAdapter {
    target_os: TargetOs,
    active_app: Mutex<String>,
    accessibility_granted: Mutex<bool>,
    clipboard: Mutex<Option<String>>,
    sent_shortcuts: Mutex<Vec<PasteShortcut>>,
    startup_calls: Mutex<Vec<(bool, String)>>,
    fail_on_active_app: Mutex<Option<String>>,
}

impl MockOsAdapter {
    /// Creates a new [`MockOsAdapter`] with accessibility granted by default.
    pub fn new(target_os: TargetOs, active_app: impl Into<String>) -> Self {
        Self {
            target_os,
            active_app: Mutex::new(active_app.into()),
            accessibility_granted: Mutex::new(true),
            clipboard: Mutex::new(None),
            sent_shortcuts: Mutex::new(Vec::new()),
            startup_calls: Mutex::new(Vec::new()),
            fail_on_active_app: Mutex::new(None),
        }
    }

    /// Updates the reported foreground application name.
    pub fn set_active_app(&self, app: impl Into<String>) {
        match self.active_app.lock() {
            Ok(mut guard) => *guard = app.into(),
            Err(poisoned) => *poisoned.into_inner() = app.into(),
        }
    }

    /// Controls whether `check_accessibility_permission` succeeds or fails.
    pub fn set_accessibility_granted(&self, granted: bool) {
        match self.accessibility_granted.lock() {
            Ok(mut guard) => *guard = granted,
            Err(poisoned) => *poisoned.into_inner() = granted,
        }
    }

    /// Sets the initial clipboard contents.
    pub fn set_initial_clipboard(&self, text: Option<String>) {
        match self.clipboard.lock() {
            Ok(mut guard) => *guard = text,
            Err(poisoned) => *poisoned.into_inner() = text,
        }
    }

    /// Configures `active_app_name` to return an error.
    pub fn set_fail_on_active_app(&self, message: Option<String>) {
        match self.fail_on_active_app.lock() {
            Ok(mut guard) => *guard = message,
            Err(poisoned) => *poisoned.into_inner() = message,
        }
    }

    /// Returns the current mock clipboard contents.
    pub fn clipboard_text(&self) -> Option<String> {
        match self.clipboard.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// Returns all paste shortcuts recorded so far.
    pub fn sent_shortcuts(&self) -> Vec<PasteShortcut> {
        match self.sent_shortcuts.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// Clears recorded paste shortcuts.
    pub fn clear_sent_shortcuts(&self) {
        match self.sent_shortcuts.lock() {
            Ok(mut guard) => guard.clear(),
            Err(poisoned) => poisoned.into_inner().clear(),
        }
    }

    /// Returns recorded `(enabled, exe_path)` startup registration calls.
    pub fn startup_calls(&self) -> Vec<(bool, String)> {
        match self.startup_calls.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }
}

impl OsAdapter for MockOsAdapter {
    fn target_os(&self) -> TargetOs {
        self.target_os
    }

    fn active_app_name(&self) -> JuResult<String> {
        let fail_msg = match self.fail_on_active_app.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        };
        if let Some(msg) = fail_msg {
            return Err(JuError::OutputError(msg));
        }

        Ok(match self.active_app.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        })
    }

    fn check_accessibility_permission(&self) -> JuResult<()> {
        let granted = match self.accessibility_granted.lock() {
            Ok(guard) => *guard,
            Err(poisoned) => *poisoned.into_inner(),
        };
        if granted {
            Ok(())
        } else {
            Err(JuError::OutputError(
                "mock accessibility permission denied".to_string(),
            ))
        }
    }

    fn get_clipboard_text(&self) -> JuResult<Option<String>> {
        Ok(self.clipboard_text())
    }

    fn set_clipboard_text(&self, text: &str) -> JuResult<()> {
        match self.clipboard.lock() {
            Ok(mut guard) => *guard = Some(text.to_string()),
            Err(poisoned) => *poisoned.into_inner() = Some(text.to_string()),
        }
        Ok(())
    }

    fn send_paste_shortcut(&self, shortcut: &PasteShortcut) -> JuResult<()> {
        match self.sent_shortcuts.lock() {
            Ok(mut guard) => guard.push(shortcut.clone()),
            Err(poisoned) => poisoned.into_inner().push(shortcut.clone()),
        }
        Ok(())
    }

    fn set_startup_enabled(&self, enabled: bool, exe_path: &Path) -> JuResult<()> {
        let formatted = if enabled {
            format_windows_startup_command(exe_path)?
        } else {
            exe_path.to_string_lossy().into_owned()
        };
        match self.startup_calls.lock() {
            Ok(mut guard) => guard.push((enabled, formatted)),
            Err(poisoned) => poisoned.into_inner().push((enabled, formatted)),
        }
        Ok(())
    }
}
