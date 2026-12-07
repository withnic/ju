use crate::features::config::model::ModeBehavior;

/// Reason the post-processing pipeline skipped emitting output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    ModeDisabled,
    EmptyAfterProcessing,
}

/// Input to the post-processing pipeline after speech inference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipelineInput {
    pub active_app: String,
    pub raw_text: String,
    pub translated_text: Option<String>,
}

/// Result produced by the post-processing pipeline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipelineOutput {
    pub matched_mode: Option<String>,
    pub behavior: ModeBehavior,
    pub final_text: String,
    pub skip_reason: Option<SkipReason>,
}
