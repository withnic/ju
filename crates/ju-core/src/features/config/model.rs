use serde::{Deserialize, Serialize};

use crate::features::audio::model::AudioMetadata;

/// How a global hotkey triggers audio recording.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum RecordingTriggerMode {
    #[default]
    Hold,
    Toggle,
}

/// Keyboard shortcut emitted when pasting text into the active window.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PasteShortcut {
    CtrlV,
    CtrlShiftV,
    CmdV,
}

/// Language formatting mode for post-processed transcription output.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum LanguageOutputMode {
    #[default]
    JapaneseOnly,
    EnglishTranslationOnly,
    BilingualJaEn,
}

/// Destination(s) for post-processed transcription output.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum OutputDestination {
    #[default]
    ActiveWindowPaste,
    HttpEndpoint,
    Both,
}

/// Screen anchor of the always-on-top status badge within the primary monitor work area.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum BadgePosition {
    #[default]
    BottomRight,
    BottomCenter,
    BottomLeft,
    TopRight,
    TopCenter,
    TopLeft,
}

/// Top-left corner of the status badge in physical screen pixels.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct ScreenPoint {
    pub x: i32,
    pub y: i32,
}

/// Default translation target language.
pub const DEFAULT_TRANSLATION_TARGET_LANG: &str = "en";

/// Per-mode behavior overrides associated with an app mode in `voice-glossary.yaml`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ModeBehavior {
    pub mode_name: String,
    pub initial_prompt: Option<String>,
    pub language_output: LanguageOutputMode,
    /// Per-mode translation target language override (`None` inherits
    /// [`AppConfig::translation_target_lang`]).
    pub translation_target_lang: Option<String>,
    pub bilingual_template: String,
    pub remove_fillers: bool,
    pub strip_trailing_period: bool,
    pub paste_shortcut_override: Option<PasteShortcut>,
    pub output_destination: OutputDestination,
    pub endpoint_url: Option<String>,
    pub disabled: bool,
}

impl Default for ModeBehavior {
    fn default() -> Self {
        Self {
            mode_name: String::new(),
            initial_prompt: None,
            language_output: LanguageOutputMode::JapaneseOnly,
            translation_target_lang: None,
            bilingual_template: "{ja}\n{en}".to_string(),
            remove_fillers: true,
            strip_trailing_period: false,
            paste_shortcut_override: None,
            output_destination: OutputDestination::ActiveWindowPaste,
            endpoint_url: None,
            disabled: false,
        }
    }
}

/// Device preference for Whisper speech recognition.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum WhisperDevice {
    #[default]
    Auto,
    Cpu,
}

/// Persistent application configuration stored in `config.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AppConfig {
    pub model_path: String,
    pub whisper_device: WhisperDevice,
    /// Path to the PLaMo 3 Translate GGUF model (empty = not configured).
    pub translation_model_path: String,
    /// Optional explicit `llama-server` executable path (`None` = auto-detect).
    pub llama_server_path: Option<String>,
    pub glossary_path: String,
    pub input_device_name: Option<String>,
    pub pre_recording_enabled: bool,
    pub pre_recording_seconds: u32,
    pub output_device_name: Option<String>,
    pub hotkey: String,
    pub trigger_mode: RecordingTriggerMode,
    pub startup_enabled: bool,
    pub min_duration_ms: u64,
    pub silence_rms_threshold: f32,
    pub filler_words: Vec<String>,
    /// Global default language output used when no app mode matches.
    pub default_language_output: LanguageOutputMode,
    /// Global hotkey that captures selection and opens quick glossary registration (`""` = disabled).
    pub quick_register_hotkey: String,
    /// Global translation target language (e.g. `"en"`).
    pub translation_target_lang: String,
    pub default_output_destination: OutputDestination,
    pub default_endpoint_url: Option<String>,
    pub allow_external_endpoints: bool,
    pub restore_clipboard: bool,
    pub clipboard_restore_delay_ms: u64,
    pub wsl_terminal_processes: Vec<String>,
    pub mode_behaviors: Vec<ModeBehavior>,
    /// Where the status badge window is anchored on screen.
    #[serde(default)]
    pub badge_position: BadgePosition,
    /// Where the user dropped the badge by dragging; overrides `badge_position` while set.
    pub badge_drag_position: Option<ScreenPoint>,
    /// Opt-in utterance log for picking training data (spec 004).
    #[serde(default)]
    pub training: TrainingConfig,
}

/// Training-data settings; the utterance log is off unless the user enables it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct TrainingConfig {
    pub keep_log: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            model_path: String::new(),
            whisper_device: WhisperDevice::default(),
            translation_model_path: String::new(),
            llama_server_path: None,
            glossary_path: String::new(),
            input_device_name: None,
            pre_recording_enabled: false,
            pre_recording_seconds: 3,
            output_device_name: None,
            hotkey: "Alt+Space".to_string(),
            trigger_mode: RecordingTriggerMode::Hold,
            startup_enabled: false,
            min_duration_ms: 250,
            silence_rms_threshold: 0.01,
            filler_words: vec![
                "あ".to_string(),
                "あー".to_string(),
                "え".to_string(),
                "えー".to_string(),
                "う".to_string(),
                "うーん".to_string(),
                "えーと".to_string(),
                "あのー".to_string(),
            ],
            default_language_output: LanguageOutputMode::JapaneseOnly,
            quick_register_hotkey: String::new(),
            translation_target_lang: DEFAULT_TRANSLATION_TARGET_LANG.to_string(),
            default_output_destination: OutputDestination::ActiveWindowPaste,
            default_endpoint_url: None,
            allow_external_endpoints: false,
            restore_clipboard: true,
            clipboard_restore_delay_ms: 150,
            wsl_terminal_processes: vec![
                "WindowsTerminal.exe".to_string(),
                "mintty.exe".to_string(),
                "wezterm-gui.exe".to_string(),
                "Alacritty.exe".to_string(),
                "conhost.exe".to_string(),
            ],
            mode_behaviors: Vec::new(),
            badge_position: BadgePosition::BottomRight,
            badge_drag_position: None,
            training: TrainingConfig::default(),
        }
    }
}

/// Single historical transcription entry persisted in `history.json` (up to 20 items).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TranscriptionRecord {
    pub id: String,
    pub timestamp: String,
    pub active_app: String,
    pub matched_mode: Option<String>,
    pub raw_text: String,
    pub translated_text: Option<String>,
    pub final_text: String,
    pub audio: AudioMetadata,
}
