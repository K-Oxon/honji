use thiserror::Error;

/// Errors produced by `honji-core` during configuration, validation, linting, or fixing.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum HonjiError {
    #[error("invalid configuration: {0}")]
    InvalidConfig(String),

    #[error("invalid dictionary: {0}")]
    InvalidDictionary(String),

    #[error("duplicate rule identifier `{id}`")]
    DuplicateRuleId { id: String },

    #[error("conflicting rule pattern `{pattern}` between `{first_id}` and `{second_id}`")]
    ConflictingPattern {
        pattern: String,
        first_id: String,
        second_id: String,
    },

    #[error("resource limit exceeded ({kind}): {limit}")]
    LimitExceeded { kind: &'static str, limit: usize },

    #[error("non-idempotent fix detected (remaining editable spans after single pass): {details}")]
    NonIdempotentFix { details: String },

    #[error("invalid edit range [{start}, {end})")]
    InvalidEditRange { start: usize, end: usize },

    #[error("invalid UTF-16 input (unpaired surrogate at code unit index {index})")]
    InvalidUtf16 { index: usize },

    #[error("unsupported feature: {0}")]
    UnsupportedFeature(String),
}
