use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// Scope target for a single alias in [`GlossaryTerm::alias_modes`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum AliasModeTarget {
    /// Global scope, typically `"global"`.
    Global(String),
    /// Explicit list of mode names (empty list `[]` disables automatic replacement).
    Modes(Vec<String>),
}

/// Effective replacement scope of a single glossary alias.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "modes", rename_all = "snake_case")]
pub enum AliasScope {
    Global,
    Modes(Vec<String>),
    ContextOnly,
}

/// Single glossary entry imported from `voice-glossary.yaml`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GlossaryTerm {
    pub term: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub context_only: bool,
    #[serde(default)]
    pub pin: bool,
    pub note: Option<String>,
    #[serde(default)]
    pub alias_modes: HashMap<String, AliasModeTarget>,
}

/// Toranomaki-compatible glossary model loaded from `voice-glossary.yaml`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct VoiceGlossary {
    #[serde(default)]
    pub terms: Vec<GlossaryTerm>,
    #[serde(default, alias = "hex_modes")]
    pub app_modes: HashMap<String, Vec<String>>,
}
