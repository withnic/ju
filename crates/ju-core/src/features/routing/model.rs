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

/// JSON payload posted to configured local/external HTTP endpoints.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EndpointPayload {
    pub timestamp: String,
    pub active_app: String,
    pub mode_name: Option<String>,
    pub text: String,
    pub translated_text: Option<String>,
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
