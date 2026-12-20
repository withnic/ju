use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyManager, HotKeyState};
use ju_core::features::config::model::{PasteShortcut, RecordingTriggerMode};
use ju_core::features::routing::model::{CopyShortcut, TargetOs};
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

    /// Lists executable names of apps with visible top-level windows (sorted, unique).
    fn list_window_apps(&self) -> JuResult<Vec<String>>;

    /// Verifies that the OS grants input/accessibility permissions required to paste.
    fn check_accessibility_permission(&self) -> JuResult<()>;

    /// Reads current plain-text contents of the system clipboard, if available.
    fn get_clipboard_text(&self) -> JuResult<Option<String>>;

    /// Writes plain-text contents to the system clipboard.
    fn set_clipboard_text(&self, text: &str) -> JuResult<()>;

    /// Sends the resolved paste keyboard shortcut to the foreground window.
    fn send_paste_shortcut(&self, shortcut: &PasteShortcut) -> JuResult<()>;

    /// Sends the resolved copy keyboard shortcut to the foreground window.
    fn send_copy_shortcut(&self, shortcut: &CopyShortcut) -> JuResult<()>;

    /// Returns the OS clipboard change counter when available.
    fn clipboard_sequence_number(&self) -> Option<u32> {
        None
    }

    /// Waits briefly until held modifier keys are released before simulating copy.
    fn wait_for_modifiers_released(&self, _timeout: Duration) {}

    /// Registers or unregisters application auto-start at user login.
    fn set_startup_enabled(&self, enabled: bool, exe_path: &Path) -> JuResult<()>;
}

/// Command-line flag marking a launch by OS login startup; such launches stay in the tray.
pub const AUTOSTART_ARG: &str = "--autostart";

/// Formats the `HKCU\...\Run` command: the double-quoted exe path followed by [`AUTOSTART_ARG`].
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
    Ok(format!("\"{trimmed}\" {AUTOSTART_ARG}"))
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

/// Copies the active selection, waits for a clipboard update, and optionally restores prior contents.
pub fn capture_selection_with_restore(
    os: &dyn OsAdapter,
    shortcut: &CopyShortcut,
    restore_clipboard: bool,
    poll_attempts: usize,
    poll_interval: Duration,
) -> JuResult<Option<String>> {
    os.check_accessibility_permission()?;

    let previous_clipboard = os.get_clipboard_text().ok().flatten();
    let seq_before = os.clipboard_sequence_number();

    os.send_copy_shortcut(shortcut)?;

    let changed = if let Some(before) = seq_before {
        let mut updated = false;
        let attempts = poll_attempts.max(1);
        for _ in 0..attempts {
            if os.clipboard_sequence_number() != Some(before) {
                updated = true;
                break;
            }
            if !poll_interval.is_zero() {
                std::thread::sleep(poll_interval);
            }
        }
        updated
    } else {
        if !poll_interval.is_zero() {
            std::thread::sleep(poll_interval);
        }
        os.get_clipboard_text().ok().flatten() != previous_clipboard
    };

    if !changed {
        return Ok(None);
    }

    let copied = os.get_clipboard_text().ok().flatten();
    if restore_clipboard {
        if let Some(previous) = previous_clipboard {
            let _ = os.set_clipboard_text(&previous);
        }
    }
    Ok(copied)
}

fn send_chord_shortcut(ch: char, ctrl: bool, shift: bool, meta: bool, label: &str) -> JuResult<()> {
    use enigo::{Direction, Enigo, Key, Keyboard, Settings};

    let mut enigo = Enigo::new(&Settings::default()).map_err(|err| {
        JuError::OutputError(format!("failed to initialize keyboard simulator: {err}"))
    })?;
    let map_err = |err: enigo::InputError| {
        JuError::OutputError(format!("failed to send {label} shortcut: {err}"))
    };

    if ctrl {
        enigo.key(Key::Control, Direction::Press).map_err(map_err)?;
    }
    if meta {
        if let Err(err) = enigo.key(Key::Meta, Direction::Press) {
            if ctrl {
                let _ = enigo.key(Key::Control, Direction::Release);
            }
            return Err(map_err(err));
        }
    }
    if shift {
        if let Err(err) = enigo.key(Key::Shift, Direction::Press) {
            if meta {
                let _ = enigo.key(Key::Meta, Direction::Release);
            }
            if ctrl {
                let _ = enigo.key(Key::Control, Direction::Release);
            }
            return Err(map_err(err));
        }
    }
    let res = enigo.key(Key::Unicode(ch), Direction::Click);
    let rel_shift = if shift {
        enigo.key(Key::Shift, Direction::Release)
    } else {
        Ok(())
    };
    let rel_meta = if meta {
        enigo.key(Key::Meta, Direction::Release)
    } else {
        Ok(())
    };
    let rel_ctrl = if ctrl {
        enigo.key(Key::Control, Direction::Release)
    } else {
        Ok(())
    };
    res.map_err(map_err)?;
    rel_shift.map_err(map_err)?;
    rel_meta.map_err(map_err)?;
    rel_ctrl.map_err(map_err)?;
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
fn windows_process_exe_name(pid: u32) -> JuResult<String> {
    use std::path::PathBuf;
    use windows::core::PWSTR;
    use windows::Win32::Foundation::{CloseHandle, MAX_PATH};
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };

    // SAFETY: the process handle is checked for errors and closed before returning.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)
            .map_err(|err| JuError::OutputError(format!("failed to open process {pid}: {err}")))?;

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
            JuError::OutputError(format!("failed to query process image name: {err}"))
        })?;

        let full_path = String::from_utf16_lossy(&buf[..len as usize]);
        Ok(PathBuf::from(full_path)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("")
            .to_string())
    }
}

#[cfg(target_os = "windows")]
fn windows_foreground_app_name() -> JuResult<String> {
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

    // SAFETY: the window handle is checked for null before use.
    let pid = unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return Ok(String::new());
        }
        let mut pid: u32 = 0;
        let _thread_id = GetWindowThreadProcessId(hwnd, Some(&mut pid));
        pid
    };
    if pid == 0 {
        return Ok(String::new());
    }
    windows_process_exe_name(pid)
}

#[cfg(target_os = "windows")]
fn windows_list_window_apps() -> JuResult<Vec<String>> {
    use windows::Win32::Foundation::{BOOL, HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowLongW, GetWindowTextLengthW, GetWindowThreadProcessId,
        IsWindowVisible, GWL_EXSTYLE, WS_EX_TOOLWINDOW,
    };

    unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` is the `&mut Vec<u32>` passed to `EnumWindows` below, alive for the call.
        let pids = unsafe { &mut *(lparam.0 as *mut Vec<u32>) };
        // SAFETY: `hwnd` comes from `EnumWindows` and is only queried, never stored.
        unsafe {
            let tool_window = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0;
            if IsWindowVisible(hwnd).as_bool() && GetWindowTextLengthW(hwnd) > 0 && !tool_window {
                let mut pid: u32 = 0;
                let _thread_id = GetWindowThreadProcessId(hwnd, Some(&mut pid));
                if pid != 0 && !pids.contains(&pid) {
                    pids.push(pid);
                }
            }
        }
        BOOL(1)
    }

    let mut pids: Vec<u32> = Vec::new();
    // SAFETY: the callback only touches `pids` through `lparam` while `EnumWindows` runs.
    unsafe {
        EnumWindows(Some(collect), LPARAM(&mut pids as *mut Vec<u32> as isize))
            .map_err(|err| JuError::OutputError(format!("failed to enumerate windows: {err}")))?;
    }
    let names = pids
        .into_iter()
        .filter_map(|pid| windows_process_exe_name(pid).ok())
        .collect();
    Ok(ju_core::features::glossary::edit::sort_unique_app_names(
        names,
    ))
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

    fn list_window_apps(&self) -> JuResult<Vec<String>> {
        #[cfg(target_os = "windows")]
        {
            windows_list_window_apps()
        }
        #[cfg(not(target_os = "windows"))]
        {
            Ok(Vec::new())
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
        let ch = 'v';
        let (ctrl, shift, meta) = match shortcut {
            PasteShortcut::CtrlV => (true, false, false),
            PasteShortcut::CtrlShiftV => (true, true, false),
            PasteShortcut::CmdV => (false, false, true),
        };
        send_chord_shortcut(ch, ctrl, shift, meta, "paste")
    }

    fn send_copy_shortcut(&self, shortcut: &CopyShortcut) -> JuResult<()> {
        let ch = 'c';
        let (ctrl, shift, meta) = match shortcut {
            CopyShortcut::CtrlC => (true, false, false),
            CopyShortcut::CtrlShiftC => (true, true, false),
            CopyShortcut::CmdC => (false, false, true),
        };
        send_chord_shortcut(ch, ctrl, shift, meta, "copy")
    }

    fn clipboard_sequence_number(&self) -> Option<u32> {
        #[cfg(target_os = "windows")]
        {
            // SAFETY: GetClipboardSequenceNumber takes no pointers and is thread-safe.
            Some(unsafe { windows::Win32::System::DataExchange::GetClipboardSequenceNumber() })
        }
        #[cfg(not(target_os = "windows"))]
        {
            None
        }
    }

    fn wait_for_modifiers_released(&self, timeout: Duration) {
        #[cfg(target_os = "windows")]
        {
            use std::time::Instant;
            use windows::Win32::UI::Input::KeyboardAndMouse::{
                GetAsyncKeyState, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
            };

            const MOD_VKS: [u16; 5] = [VK_CONTROL.0, VK_MENU.0, VK_SHIFT.0, VK_LWIN.0, VK_RWIN.0];
            let deadline = Instant::now() + timeout;
            while Instant::now() < deadline {
                // SAFETY: GetAsyncKeyState queries virtual key state without pointers.
                let any_down = MOD_VKS.iter().any(|&vk| {
                    let state = unsafe { GetAsyncKeyState(i32::from(vk)) };
                    (state as u16) & 0x8000 != 0
                });
                if !any_down {
                    break;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = timeout;
        }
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

/// Single modifier key usable as a standalone global hotkey on Windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModifierOnlyHotkey {
    Ctrl,
    LeftCtrl,
    RightCtrl,
    Alt,
    LeftAlt,
    RightAlt,
    Shift,
    LeftShift,
    RightShift,
}

impl ModifierOnlyHotkey {
    #[cfg(target_os = "windows")]
    fn from_u8(val: u8) -> Option<Self> {
        match val {
            1 => Some(Self::Ctrl),
            2 => Some(Self::LeftCtrl),
            3 => Some(Self::RightCtrl),
            4 => Some(Self::Alt),
            5 => Some(Self::LeftAlt),
            6 => Some(Self::RightAlt),
            7 => Some(Self::Shift),
            8 => Some(Self::LeftShift),
            9 => Some(Self::RightShift),
            _ => None,
        }
    }

    #[cfg(target_os = "windows")]
    fn to_u8(self) -> u8 {
        match self {
            Self::Ctrl => 1,
            Self::LeftCtrl => 2,
            Self::RightCtrl => 3,
            Self::Alt => 4,
            Self::LeftAlt => 5,
            Self::RightAlt => 6,
            Self::Shift => 7,
            Self::LeftShift => 8,
            Self::RightShift => 9,
        }
    }

    #[cfg(target_os = "windows")]
    fn match_vk_slot(self, vk_code: u32) -> Option<u8> {
        // Bit 0b01 for left key, 0b10 for right key.
        match (self, vk_code) {
            (Self::Ctrl, 0xA2) | (Self::LeftCtrl, 0xA2) => Some(0b01),
            (Self::Ctrl, 0xA3) | (Self::RightCtrl, 0xA3) => Some(0b10),
            (Self::Alt, 0xA4) | (Self::LeftAlt, 0xA4) => Some(0b01),
            (Self::Alt, 0xA5) | (Self::RightAlt, 0xA5) => Some(0b10),
            (Self::Shift, 0xA0) | (Self::LeftShift, 0xA0) => Some(0b01),
            (Self::Shift, 0xA1) | (Self::RightShift, 0xA1) => Some(0b10),
            _ => None,
        }
    }
}

/// Parsed global hotkey specification: either a standard `global-hotkey` chord
/// or a standalone modifier key (Windows).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedHotkey {
    Standard(HotKey),
    ModifierOnly(ModifierOnlyHotkey),
}

/// Parses a standalone modifier hotkey name (e.g. `"Ctrl"`, `"RightCtrl"`, `"Alt"`, `"Shift"`).
pub fn parse_modifier_only_hotkey(spec: &str) -> Option<ModifierOnlyHotkey> {
    match spec.trim().to_ascii_lowercase().as_str() {
        "ctrl" | "control" => Some(ModifierOnlyHotkey::Ctrl),
        "leftctrl" | "lctrl" | "controlleft" => Some(ModifierOnlyHotkey::LeftCtrl),
        "rightctrl" | "rctrl" | "controlright" => Some(ModifierOnlyHotkey::RightCtrl),
        "alt" => Some(ModifierOnlyHotkey::Alt),
        "leftalt" | "lalt" | "altleft" => Some(ModifierOnlyHotkey::LeftAlt),
        "rightalt" | "ralt" | "altright" => Some(ModifierOnlyHotkey::RightAlt),
        "shift" => Some(ModifierOnlyHotkey::Shift),
        "leftshift" | "lshift" | "shiftleft" => Some(ModifierOnlyHotkey::LeftShift),
        "rightshift" | "rshift" | "shiftright" => Some(ModifierOnlyHotkey::RightShift),
        _ => None,
    }
}

/// Parses either a standard hotkey chord (`"Alt+Space"`) or a modifier-only hotkey (`"Ctrl"`).
pub fn parse_hotkey_binding(spec: &str) -> JuResult<ParsedHotkey> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err(JuError::ValidationError(
            "hotkey specification must not be empty".to_string(),
        ));
    }

    if let Some(modifier) = parse_modifier_only_hotkey(trimmed) {
        #[cfg(target_os = "windows")]
        {
            return Ok(ParsedHotkey::ModifierOnly(modifier));
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = modifier;
            return Err(JuError::ValidationError(
                "modifier-only hotkeys (e.g. Ctrl) are currently supported on Windows; please use a key combination".to_string(),
            ));
        }
    }

    parse_hotkey_spec(trimmed).map(ParsedHotkey::Standard)
}

/// Validates an optional quick-register hotkey (`""` disables it; modifier-only keys are rejected).
pub fn validate_quick_register_hotkey(spec: &str) -> JuResult<Option<HotKey>> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if parse_modifier_only_hotkey(trimmed).is_some() {
        return Err(JuError::ValidationError(
            "単語登録ホットキーには修飾キーとの組み合わせ（例: Ctrl+Alt+G）を指定してください"
                .to_string(),
        ));
    }
    parse_hotkey_spec(trimmed).map(Some)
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

#[cfg(target_os = "windows")]
mod win_modifier_hook {
    use std::sync::atomic::{AtomicU8, Ordering};
    use std::sync::{mpsc, Arc, Mutex, OnceLock};

    use ju_core::shared::error::{JuError, JuResult};
    use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, DispatchMessageW, GetMessageW, PostThreadMessageW, SetWindowsHookExW,
        TranslateMessage, UnhookWindowsHookEx, KBDLLHOOKSTRUCT, MSG, WH_KEYBOARD_LL, WM_KEYDOWN,
        WM_KEYUP, WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP,
    };

    use super::{HotkeyKeyEvent, ModifierOnlyHotkey};

    type ModifierCallback = Arc<dyn Fn(HotkeyKeyEvent) + Send + Sync>;

    static ACTIVE_MODIFIER: AtomicU8 = AtomicU8::new(0);
    static PRESSED_MASK: AtomicU8 = AtomicU8::new(0);
    static ACTIVE_CALLBACK: OnceLock<Mutex<Option<ModifierCallback>>> = OnceLock::new();

    fn callback_slot() -> &'static Mutex<Option<ModifierCallback>> {
        ACTIVE_CALLBACK.get_or_init(|| Mutex::new(None))
    }

    unsafe extern "system" fn low_level_keyboard_proc(
        code: i32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if code >= 0 {
            if let Some(target) =
                ModifierOnlyHotkey::from_u8(ACTIVE_MODIFIER.load(Ordering::Relaxed))
            {
                let msg = wparam.0 as u32;
                let is_down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
                let is_up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
                if is_down || is_up {
                    // SAFETY: When code >= 0 in WH_KEYBOARD_LL, Windows passes a valid KBDLLHOOKSTRUCT pointer in lparam.
                    let info = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
                    if let Some(slot_bit) = target.match_vk_slot(info.vkCode) {
                        let prev_mask = if is_down {
                            PRESSED_MASK.fetch_or(slot_bit, Ordering::SeqCst)
                        } else {
                            PRESSED_MASK.fetch_and(!slot_bit, Ordering::SeqCst)
                        };
                        let next_mask = if is_down {
                            prev_mask | slot_bit
                        } else {
                            prev_mask & !slot_bit
                        };

                        let event = if prev_mask == 0 && next_mask != 0 {
                            Some(HotkeyKeyEvent::Pressed)
                        } else if prev_mask != 0 && next_mask == 0 {
                            Some(HotkeyKeyEvent::Released)
                        } else {
                            None
                        };

                        if let Some(ev) = event {
                            let cb = match callback_slot().lock() {
                                Ok(guard) => guard.clone(),
                                Err(poisoned) => poisoned.into_inner().clone(),
                            };
                            if let Some(callback) = cb {
                                callback(ev);
                            }
                        }
                    }
                }
            }
        }
        // SAFETY: Always pass events along the hook chain without blocking normal OS/app shortcuts.
        unsafe { CallNextHookEx(None, code, wparam, lparam) }
    }

    pub struct ModifierHookHandle {
        thread_id: u32,
        join: Option<std::thread::JoinHandle<()>>,
    }

    impl ModifierHookHandle {
        pub fn start(target: ModifierOnlyHotkey, callback: ModifierCallback) -> JuResult<Self> {
            ACTIVE_MODIFIER.store(target.to_u8(), Ordering::SeqCst);
            PRESSED_MASK.store(0, Ordering::SeqCst);
            match callback_slot().lock() {
                Ok(mut guard) => *guard = Some(callback),
                Err(poisoned) => *poisoned.into_inner() = Some(callback),
            }

            let (tx, rx) = mpsc::sync_channel::<JuResult<u32>>(1);
            let join = std::thread::Builder::new()
                .name("ju-modifier-hotkey".to_string())
                .spawn(move || {
                    // SAFETY: Installs a WH_KEYBOARD_LL hook on this dedicated message-pump thread and unhooks on exit.
                    unsafe {
                        let thread_id = GetCurrentThreadId();
                        let hook = match SetWindowsHookExW(
                            WH_KEYBOARD_LL,
                            Some(low_level_keyboard_proc),
                            None,
                            0,
                        ) {
                            Ok(h) => h,
                            Err(err) => {
                                let _ = tx.send(Err(JuError::OutputError(format!(
                                    "failed to install Windows modifier hotkey hook: {err}"
                                ))));
                                return;
                            }
                        };

                        let _ = tx.send(Ok(thread_id));

                        let mut msg = MSG::default();
                        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                            let _ = TranslateMessage(&msg);
                            DispatchMessageW(&msg);
                        }

                        let _ = UnhookWindowsHookEx(hook);
                    }
                })
                .map_err(|err| {
                    JuError::OutputError(format!("failed to spawn modifier hotkey thread: {err}"))
                })?;

            match rx.recv() {
                Ok(Ok(thread_id)) => Ok(Self {
                    thread_id,
                    join: Some(join),
                }),
                Ok(Err(err)) => {
                    ACTIVE_MODIFIER.store(0, Ordering::SeqCst);
                    let _ = join.join();
                    Err(err)
                }
                Err(_) => {
                    ACTIVE_MODIFIER.store(0, Ordering::SeqCst);
                    let _ = join.join();
                    Err(JuError::OutputError(
                        "modifier hotkey hook thread exited unexpectedly".to_string(),
                    ))
                }
            }
        }

        pub fn stop(mut self) {
            ACTIVE_MODIFIER.store(0, Ordering::SeqCst);
            PRESSED_MASK.store(0, Ordering::SeqCst);
            match callback_slot().lock() {
                Ok(mut guard) => *guard = None,
                Err(poisoned) => *poisoned.into_inner() = None,
            }
            // SAFETY: Sends WM_QUIT to our dedicated hook message loop thread so GetMessageW exits cleanly.
            unsafe {
                let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
            }
            if let Some(join) = self.join.take() {
                let _ = join.join();
            }
        }
    }

    impl Drop for ModifierHookHandle {
        fn drop(&mut self) {
            ACTIVE_MODIFIER.store(0, Ordering::SeqCst);
            PRESSED_MASK.store(0, Ordering::SeqCst);
            match callback_slot().lock() {
                Ok(mut guard) => *guard = None,
                Err(poisoned) => *poisoned.into_inner() = None,
            }
            // SAFETY: Sends WM_QUIT if stop() wasn't already called.
            unsafe {
                let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
            }
            if let Some(join) = self.join.take() {
                let _ = join.join();
            }
        }
    }
}

/// Callback invoked when a modifier-only hotkey is pressed or released.
pub type ModifierHotkeyCallback = Arc<dyn Fn(HotkeyKeyEvent) + Send + Sync>;

/// Manages registration of the recording hotkey and optional quick-register hotkey.
pub struct GlobalHotkeyRegistrar {
    manager: GlobalHotKeyManager,
    registered: Option<HotKey>,
    quick_register: Option<HotKey>,
    modifier_callback: Option<ModifierHotkeyCallback>,
    #[cfg(target_os = "windows")]
    modifier_hook: Option<win_modifier_hook::ModifierHookHandle>,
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
            quick_register: None,
            modifier_callback: None,
            #[cfg(target_os = "windows")]
            modifier_hook: None,
        })
    }

    /// Attaches a callback invoked for modifier-only hotkeys (e.g. `Ctrl`).
    pub fn with_modifier_callback(mut self, callback: ModifierHotkeyCallback) -> Self {
        self.modifier_callback = Some(callback);
        self
    }

    /// Registers `spec` as the active global hotkey, unregistering any previous binding.
    /// Returns `Some(id)` for standard hotkeys and `None` for modifier-only hooks.
    pub fn register(&mut self, spec: &str) -> JuResult<Option<u32>> {
        let parsed = parse_hotkey_binding(spec)?;
        self.unregister()?;
        match parsed {
            ParsedHotkey::Standard(hotkey) => {
                self.manager.register(hotkey).map_err(|err| {
                    JuError::OutputError(format!("failed to register hotkey '{spec}': {err}"))
                })?;
                self.registered = Some(hotkey);
                Ok(Some(hotkey.id()))
            }
            ParsedHotkey::ModifierOnly(modifier) => {
                #[cfg(target_os = "windows")]
                {
                    let callback = self.modifier_callback.clone().ok_or_else(|| {
                        JuError::OutputError(
                            "modifier-only hotkey requires a runtime event callback".to_string(),
                        )
                    })?;
                    let handle = win_modifier_hook::ModifierHookHandle::start(modifier, callback)?;
                    self.modifier_hook = Some(handle);
                    Ok(None)
                }
                #[cfg(not(target_os = "windows"))]
                {
                    let _ = modifier;
                    Err(JuError::ValidationError(
                        "modifier-only hotkeys are only supported on Windows".to_string(),
                    ))
                }
            }
        }
    }

    /// Unregisters the currently bound global hotkey, if any.
    pub fn unregister(&mut self) -> JuResult<()> {
        if let Some(prev) = self.registered.take() {
            self.manager.unregister(prev).map_err(|err| {
                JuError::OutputError(format!("failed to unregister previous hotkey: {err}"))
            })?;
        }
        #[cfg(target_os = "windows")]
        if let Some(hook) = self.modifier_hook.take() {
            hook.stop();
        }
        Ok(())
    }

    /// Registers `spec` as the quick-register hotkey (empty string disables it).
    pub fn register_quick_register(&mut self, spec: &str) -> JuResult<Option<u32>> {
        let parsed = validate_quick_register_hotkey(spec)?;
        self.unregister_quick_register()?;
        let Some(hotkey) = parsed else {
            return Ok(None);
        };
        self.manager.register(hotkey).map_err(|err| {
            JuError::OutputError(format!(
                "単語クイック登録ホットキー '{spec}' を登録できませんでした（他のアプリと競合している可能性があります）: {err}"
            ))
        })?;
        self.quick_register = Some(hotkey);
        Ok(Some(hotkey.id()))
    }

    /// Unregisters the quick-register hotkey, if any.
    pub fn unregister_quick_register(&mut self) -> JuResult<()> {
        if let Some(prev) = self.quick_register.take() {
            self.manager.unregister(prev).map_err(|err| {
                JuError::OutputError(format!(
                    "failed to unregister previous quick-register hotkey: {err}"
                ))
            })?;
        }
        Ok(())
    }
}

impl Drop for GlobalHotkeyRegistrar {
    fn drop(&mut self) {
        let _ = self.unregister();
        let _ = self.unregister_quick_register();
    }
}

/// Thread-safe mock [`OsAdapter`] for deterministic integration tests.
pub struct MockOsAdapter {
    target_os: TargetOs,
    active_app: Mutex<String>,
    accessibility_granted: Mutex<bool>,
    clipboard: Mutex<Option<String>>,
    clipboard_seq: Mutex<u32>,
    mock_selection: Mutex<Option<String>>,
    sent_shortcuts: Mutex<Vec<PasteShortcut>>,
    sent_copy_shortcuts: Mutex<Vec<CopyShortcut>>,
    startup_calls: Mutex<Vec<(bool, String)>>,
    fail_on_active_app: Mutex<Option<String>>,
    window_apps: Mutex<Vec<String>>,
}

impl MockOsAdapter {
    /// Creates a new [`MockOsAdapter`] with accessibility granted by default.
    pub fn new(target_os: TargetOs, active_app: impl Into<String>) -> Self {
        Self {
            target_os,
            active_app: Mutex::new(active_app.into()),
            accessibility_granted: Mutex::new(true),
            clipboard: Mutex::new(None),
            clipboard_seq: Mutex::new(0),
            mock_selection: Mutex::new(None),
            sent_shortcuts: Mutex::new(Vec::new()),
            sent_copy_shortcuts: Mutex::new(Vec::new()),
            startup_calls: Mutex::new(Vec::new()),
            fail_on_active_app: Mutex::new(None),
            window_apps: Mutex::new(Vec::new()),
        }
    }

    /// Sets the simulated active selection copied when `send_copy_shortcut` is invoked.
    pub fn set_mock_selection(&self, text: Option<String>) {
        match self.mock_selection.lock() {
            Ok(mut guard) => *guard = text,
            Err(poisoned) => *poisoned.into_inner() = text,
        }
    }

    /// Returns all copy shortcuts recorded so far.
    pub fn sent_copy_shortcuts(&self) -> Vec<CopyShortcut> {
        match self.sent_copy_shortcuts.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// Sets the apps returned by `list_window_apps`.
    pub fn set_window_apps(&self, apps: Vec<String>) {
        match self.window_apps.lock() {
            Ok(mut guard) => *guard = apps,
            Err(poisoned) => *poisoned.into_inner() = apps,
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

    fn list_window_apps(&self) -> JuResult<Vec<String>> {
        Ok(match self.window_apps.lock() {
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
        match self.clipboard_seq.lock() {
            Ok(mut seq) => *seq = seq.wrapping_add(1),
            Err(poisoned) => {
                let mut seq = poisoned.into_inner();
                *seq = seq.wrapping_add(1);
            }
        }
        Ok(())
    }

    fn clipboard_sequence_number(&self) -> Option<u32> {
        Some(match self.clipboard_seq.lock() {
            Ok(seq) => *seq,
            Err(poisoned) => *poisoned.into_inner(),
        })
    }

    fn send_paste_shortcut(&self, shortcut: &PasteShortcut) -> JuResult<()> {
        match self.sent_shortcuts.lock() {
            Ok(mut guard) => guard.push(shortcut.clone()),
            Err(poisoned) => poisoned.into_inner().push(shortcut.clone()),
        }
        Ok(())
    }

    fn send_copy_shortcut(&self, shortcut: &CopyShortcut) -> JuResult<()> {
        match self.sent_copy_shortcuts.lock() {
            Ok(mut guard) => guard.push(shortcut.clone()),
            Err(poisoned) => poisoned.into_inner().push(shortcut.clone()),
        }
        let selected = match self.mock_selection.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        };
        if let Some(sel) = selected {
            self.set_clipboard_text(&sel)?;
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

#[cfg(test)]
mod tests {
    use super::{
        parse_hotkey_binding, parse_modifier_only_hotkey, ModifierOnlyHotkey, ParsedHotkey,
    };

    #[test]
    fn parses_modifier_only_and_standard_hotkey_bindings() {
        assert_eq!(
            parse_modifier_only_hotkey("Ctrl"),
            Some(ModifierOnlyHotkey::Ctrl)
        );
        assert_eq!(
            parse_modifier_only_hotkey("rctrl"),
            Some(ModifierOnlyHotkey::RightCtrl)
        );
        assert_eq!(
            parse_modifier_only_hotkey("Alt"),
            Some(ModifierOnlyHotkey::Alt)
        );
        assert_eq!(
            parse_modifier_only_hotkey("Shift"),
            Some(ModifierOnlyHotkey::Shift)
        );
        assert_eq!(parse_modifier_only_hotkey("Alt+Space"), None);

        #[cfg(target_os = "windows")]
        assert_eq!(
            parse_hotkey_binding("Ctrl").expect("Ctrl binding"),
            ParsedHotkey::ModifierOnly(ModifierOnlyHotkey::Ctrl)
        );
        assert!(matches!(
            parse_hotkey_binding("Alt+Space").expect("Alt+Space binding"),
            ParsedHotkey::Standard(_)
        ));
        assert!(parse_hotkey_binding("").is_err());
        assert!(parse_hotkey_binding("NotARealKey").is_err());
    }
}
