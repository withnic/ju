use serde::{Deserialize, Serialize};

/// Request to translate post-processed Japanese text into `target_lang`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TranslationRequest {
    pub source_text: String,
    pub target_lang: String,
}
