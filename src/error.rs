use std::path::{Path, PathBuf};

use thiserror::Error;

/// Crate-wide result type.
pub type Result<T> = std::result::Result<T, StyloError>;

/// Errors produced by stylo.
///
/// The variants keep enough context (paths, URLs) to make the message useful
/// when it is printed by the CLI.
#[derive(Debug, Error)]
pub enum StyloError {
    #[error("could not determine the user's home or XDG directories")]
    NoHome,

    #[error("configuration file not found: {0}\nRun `stylo init` to create one.")]
    ConfigNotFound(PathBuf),

    #[error("failed to read {path}: {source}")]
    ReadFile {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("failed to write {path}: {source}")]
    WriteFile {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("failed to parse YAML in {path}: {source}")]
    Yaml {
        path: PathBuf,
        #[source]
        source: serde_yaml_ng::Error,
    },

    #[error("invalid configuration: {0}")]
    Config(String),

    #[error("invalid source `{value}`: {message}")]
    InvalidSource { value: String, message: String },

    #[error("download failed for {url}: {message}")]
    Download { url: String, message: String },

    #[error("server returned HTTP {status} for {url}")]
    HttpStatus { url: String, status: u16 },

    #[error("checksum mismatch for {url}: expected {expected}, got {actual}")]
    Checksum {
        url: String,
        expected: String,
        actual: String,
    },

    #[error("unsupported file type: {0}")]
    Unsupported(String),

    #[error("archive error: {0}")]
    Archive(String),

    #[error("no font files found for `{entry}` (filters: {filters})")]
    NoFonts { entry: String, filters: String },

    #[error("unknown font entry `{0}`")]
    UnknownEntry(String),

    #[error("refusing to remove fonts without confirmation; re-run with --yes")]
    ConfirmationRequired,

    #[error("{0}")]
    Other(String),
}

impl StyloError {
    pub fn read(path: impl AsRef<Path>, source: std::io::Error) -> Self {
        Self::ReadFile {
            path: path.as_ref().to_path_buf(),
            source,
        }
    }

    pub fn write(path: impl AsRef<Path>, source: std::io::Error) -> Self {
        Self::WriteFile {
            path: path.as_ref().to_path_buf(),
            source,
        }
    }

    pub fn yaml(path: impl AsRef<Path>, source: serde_yaml_ng::Error) -> Self {
        Self::Yaml {
            path: path.as_ref().to_path_buf(),
            source,
        }
    }
}

impl From<std::io::Error> for StyloError {
    fn from(source: std::io::Error) -> Self {
        Self::Other(source.to_string())
    }
}
