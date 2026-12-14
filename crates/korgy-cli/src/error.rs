//! Errors of the command line, on top of the library's.

use std::io;

use korgy::ErrorKind;
use korgy::name::NameError;

#[derive(Debug, thiserror::Error)]
pub enum CliError {
    #[error(transparent)]
    Korgy(#[from] korgy::Error),

    #[error("invalid {what} '{arg}': {reason}")]
    InvalidName {
        what: &'static str,
        arg: String,
        reason: NameError,
    },

    #[error("cannot determine the current directory")]
    CurrentDir(#[source] io::Error),

    #[error("cannot find a cache directory: HOME is not set")]
    NoCacheDir,

    #[error("-i needs a terminal to ask; use -n or -f instead")]
    CannotAsk,

    #[error("invalid configuration {}: {message}", path.display())]
    Config {
        path: std::path::PathBuf,
        message: String,
    },

    #[error("invalid {name}: {message}")]
    Env { name: &'static str, message: String },

    #[error("{0}")]
    ConfigUsage(String),
}

impl CliError {
    pub fn kind(&self) -> ErrorKind {
        match self {
            Self::Korgy(e) => e.kind(),
            Self::InvalidName { .. } | Self::CannotAsk => ErrorKind::Usage,
            Self::ConfigUsage(_) => ErrorKind::Usage,
            Self::CurrentDir(_) | Self::NoCacheDir | Self::Config { .. } | Self::Env { .. } => {
                ErrorKind::Failure
            }
        }
    }
}

/// Exit code of an error kind (SPEC §7).
pub fn exit_code(kind: ErrorKind) -> u8 {
    match kind {
        ErrorKind::Usage => 2,
        ErrorKind::NotFound => 3,
        ErrorKind::Ambiguous => 4,
        ErrorKind::Conflict => 5,
        _ => 1,
    }
}
