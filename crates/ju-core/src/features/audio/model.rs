use serde::{Deserialize, Serialize};

/// Acoustic metadata extracted from a 16kHz mono f32 PCM utterance.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AudioMetadata {
    pub duration_ms: u64,
    pub rms_db: f32,
    pub normalized_volume: f32,
    pub estimated_emotion: String,
}

/// Reason an audio buffer was skipped prior to inference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioSkipReason {
    TooShort,
    Silence,
    InvalidSamples,
}

/// Output of analyzing a PCM audio buffer.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioAnalysisResult {
    pub metadata: AudioMetadata,
    pub rms: f32,
    pub skip_reason: Option<AudioSkipReason>,
}
