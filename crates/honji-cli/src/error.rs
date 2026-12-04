use std::path::PathBuf;

use honji_core::HonjiError;
use thiserror::Error;

/// CLI, configuration, filesystem, IME export, and LSP errors.
///
/// Any error surfaced at the CLI boundary maps to exit code `2`.
#[derive(Debug, Error)]
pub enum CliError {
    #[error("{0}")]
    Core(#[from] HonjiError),

    #[error("invalid arguments: {0}")]
    Args(String),

    #[error("configuration error in {path}: {message}")]
    Config { path: PathBuf, message: String },

    #[error("security / trust boundary violation: {0}")]
    TrustBoundary(String),

    #[error("I/O error on {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("concurrent modification detected on {path}; refusing to overwrite")]
    ConcurrentModification { path: PathBuf },

    #[error("refusing to modify symlink or hard-linked file: {path}")]
    UnsafeTarget { path: PathBuf },

    #[error("invalid UTF-8 in {path}: {message}")]
    InvalidUtf8 { path: PathBuf, message: String },

    #[error("IME export error: {0}")]
    ImeExport(String),

    #[error("LSP error: {0}")]
    Lsp(String),
}
