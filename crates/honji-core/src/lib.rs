//! Pure Rust, OS-independent core engine for `honji`.

/// Package version string embedded at compile time.
pub const TOOL_VERSION: &str = env!("CARGO_PKG_VERSION");

pub mod control;
pub mod dictionary;
pub mod engine;
pub mod error;
pub mod fixer;
pub mod markdown;
pub mod model;
pub mod span;
pub mod validator;

#[cfg(feature = "runtime-toml")]
pub use dictionary::{parse_config_toml, parse_dictionary_toml};
pub use dictionary::{builtin_bundle, parse_config_json, parse_dictionary_json};
pub use engine::CompiledEngine;
pub use error::HonjiError;
pub use model::{
    BuiltinBundle, ByteSpan, CheckOptions, Config, DeprecatedRule, Diagnostic, DictionaryFile,
    DictionaryMeta, FixMode, FixResult, FixSafety, FormatMode, GlyphFallbackFile, GlyphProfile,
    LoadedRule, MarkdownFlavor, NoteStatus, Origin, PosTag, Profile, ProtectedCategory,
    ProtectedEntry, ProtectedFile, QuotePolicy, ResourceLimits, Rule, RuleInfo, RuleTests,
    Severity, SeverityConfig, Suggestion, TextEdit, Tier, VerbConj,
};
pub use span::{LineIndex, Utf16Range};
pub use validator::{ValidationIssue, ValidationSeverity, ValidatorReport, validate_bundle};
