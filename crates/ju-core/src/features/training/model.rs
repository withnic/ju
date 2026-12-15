use serde::{Deserialize, Serialize};

/// One entry of the 24-hour utterance log (`utterance_log/log.json`, newest first).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UtteranceLogEntry {
    pub id: String,
    pub recorded_at: String,
    pub recorded_at_ms: u64,
    pub duration_ms: u64,
    pub raw_text: String,
    pub source_text: String,
    pub has_audio: bool,
}

/// An utterance kept as training data (`training_stock/stock.json`, newest first).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StockedUtterance {
    pub id: String,
    pub recorded_at: String,
    pub stocked_at: String,
    pub transcription: String,
    pub raw_text: String,
    pub duration_ms: u64,
    pub exported_at: Option<String>,
}

/// Dataset split written to `metadata.csv` and the manifest.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DatasetSplit {
    Train,
    Validation,
}

impl DatasetSplit {
    pub fn as_str(self) -> &'static str {
        match self {
            DatasetSplit::Train => "train",
            DatasetSplit::Validation => "validation",
        }
    }
}

/// Why an utterance cannot be used for training.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrainabilityIssue {
    TooShort,
    TooLong,
}

/// One utterance selected for export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportRow {
    pub id: String,
    pub transcription: String,
    pub split: DatasetSplit,
    pub recorded_at: String,
    pub duration_ms: u64,
    pub raw_text: String,
}

/// Counts shown in the training tab and diagnostics.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct StockSummary {
    pub count: usize,
    pub total_duration_ms: u64,
    pub unexported_count: usize,
}
