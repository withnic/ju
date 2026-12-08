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

/// Manages registration of a single active global hotkey via `global-hotkey`
/// or a Windows low-level modifier hook when a single modifier key is configured.
pub struct GlobalHotkeyRegistrar {
    manager: GlobalHotKeyManager,
    registered: Option<HotKey>,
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
    pub fn register(&mut self, spec: &str) -> JuResult<u32> {
        let parsed = parse_hotkey_binding(spec)?;
        self.unregister()?;
        match parsed {
            ParsedHotkey::Standard(hotkey) => {
                self.manager.register(hotkey).map_err(|err| {
                    JuError::OutputError(format!("failed to register hotkey '{spec}': {err}"))
                })?;
                self.registered = Some(hotkey);
                Ok(hotkey.id())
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
                    Ok(0)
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
}

/// Named OS mutex preventing duplicate `ju` instances on the same desktop session.
pub const SINGLE_INSTANCE_MUTEX_NAME: &str = "Local\\dev.ju.app.single_instance";

/// RAII guard holding the OS single-instance lock until process exit.
#[derive(Debug)]
pub struct SingleInstanceGuard {
    #[cfg(target_os = "windows")]
    handle: windows::Win32::Foundation::HANDLE,
}

/// Outcome of attempting to acquire the single-instance guard.
#[derive(Debug)]
pub enum SingleInstanceOutcome {
    Acquired(SingleInstanceGuard),
    AlreadyRunning,
}

impl SingleInstanceGuard {
    /// Acquires a named single-instance lock (`Local\...` on Windows).
    pub fn acquire(name: &str) -> JuResult<SingleInstanceOutcome> {
        #[cfg(target_os = "windows")]
        {
            use windows::core::PCWSTR;
            use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
            use windows::Win32::System::Threading::CreateMutexW;

            let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
            // SAFETY: `wide` is a NUL-terminated UTF-16 string and `CreateMutexW` returns an owned handle.
            let handle =
                unsafe { CreateMutexW(None, false, PCWSTR(wide.as_ptr())) }.map_err(|err| {
                    JuError::OutputError(format!("failed to create single-instance mutex: {err}"))
                })?;

            // SAFETY: Reads thread-local Win32 last-error code set by `CreateMutexW`.
            let last_err = unsafe { GetLastError() };
            if last_err == ERROR_ALREADY_EXISTS {
                // SAFETY: `handle` is a valid handle returned by `CreateMutexW`.
                unsafe {
                    let _ = CloseHandle(handle);
                }
                return Ok(SingleInstanceOutcome::AlreadyRunning);
            }

            Ok(SingleInstanceOutcome::Acquired(Self { handle }))
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = name;
            Ok(SingleInstanceOutcome::Acquired(Self {}))
        }
    }
}

#[cfg(target_os = "windows")]
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        // SAFETY: Releases the mutex handle acquired in `SingleInstanceGuard::acquire`.
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.handle);
        }
    }
}

/// Brings an existing window matching `title` to the foreground when a second instance launches.
pub fn focus_existing_window(title: &str) {
    #[cfg(target_os = "windows")]
    {
        use windows::core::PCWSTR;
        use windows::Win32::UI::WindowsAndMessaging::{
            FindWindowW, IsIconic, SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOW,
        };

        let wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: `wide` is NUL-terminated UTF-16; returned HWND is checked before use.
        unsafe {
            if let Ok(hwnd) = FindWindowW(PCWSTR::null(), PCWSTR(wide.as_ptr())) {
                if !hwnd.is_invalid() {
                    let cmd = if IsIconic(hwnd).as_bool() {
                        SW_RESTORE
                    } else {
                        SW_SHOW
                    };
                    let _ = ShowWindow(hwnd, cmd);
                    let _ = SetForegroundWindow(hwnd);
                }
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = title;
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

    #[cfg(target_os = "windows")]
    #[test]
    fn single_instance_guard_blocks_duplicate_until_dropped() {
        use super::{SingleInstanceGuard, SingleInstanceOutcome};

        let unique = format!(
            "Local\\dev.ju.app.test.single_instance.{}",
            std::process::id()
        );
        let first = match SingleInstanceGuard::acquire(&unique).expect("first acquire") {
            SingleInstanceOutcome::Acquired(guard) => guard,
            SingleInstanceOutcome::AlreadyRunning => {
                panic!("first acquire should not report AlreadyRunning")
            }
        };

        assert!(matches!(
            SingleInstanceGuard::acquire(&unique).expect("second acquire"),
            SingleInstanceOutcome::AlreadyRunning
        ));

        drop(first);

        assert!(matches!(
            SingleInstanceGuard::acquire(&unique).expect("third acquire after drop"),
            SingleInstanceOutcome::Acquired(_)
        ));
    }
}
