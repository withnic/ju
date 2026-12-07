use thiserror::Error;

/// Domain error types shared across ju-core and adapter layers.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum JuError {
    #[error("validation error: {0}")]
    ValidationError(String),

    #[error("glossary parse error: {0}")]
    GlossaryParseError(String),

    #[error("audio error: {0}")]
    AudioError(String),

    #[error("inference error: {0}")]
    InferenceError(String),

    #[error("output error: {0}")]
    OutputError(String),
}

/// Convenience result alias using [`JuError`].
pub type JuResult<T> = Result<T, JuError>;
