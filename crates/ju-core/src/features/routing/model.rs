use serde::{Deserialize, Serialize};

use crate::features::audio::model::AudioMetadata;
use crate::features::config::model::{OutputDestination, PasteShortcut};

/// Target operating system family used to determine default paste shortcuts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetOs {
    Windows,
    MacOs,
    Other,
}

/// Keyboard shortcut emitted when copying selected text from the active window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopyShortcut {
    CtrlC,
    CtrlShiftC,
    CmdC,
}

/// JSON payload posted to configured local/external HTTP endpoints.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EndpointPayload {
    pub timestamp: String,
    pub active_app: String,
    pub mode_name: Option<String>,
    /// Post-processed Japanese text (fillers removed, glossary applied, period stripped).
    #[serde(default)]
    pub source_text: String,
    /// Final formatted output text (as pasted).
    pub text: String,
    pub translated_text: Option<String>,
    /// Translation target language when translation ran, otherwise `None`.
    #[serde(default)]
    pub target_lang: Option<String>,
    pub audio: AudioMetadata,
}

/// Resolved output instructions produced by Core for Infra execution.
#[derive(Debug, Clone, PartialEq)]
pub struct OutputPlan {
    pub destination: OutputDestination,
    pub paste_shortcut: PasteShortcut,
    pub endpoint_url: Option<String>,
    pub payload: EndpointPayload,
}
