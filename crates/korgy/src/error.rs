//! The library's error type (DESIGN §11).
//!
//! Every fallible public function returns [`Result`]. Each error has a
//! [`ErrorKind`], which the command line turns into an exit code (SPEC §7).

use crate::id::IdError;
use crate::name::NameError;

/// Result type of the Korgy library.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// An error from the Korgy library.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// An invalid alias or tag name.
    #[error(transparent)]
    Name(#[from] NameError),

    /// An invalid folder identifier.
    #[error(transparent)]
    Id(#[from] IdError),
}

/// Category of an [`Error`], one per exit code of SPEC §7.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ErrorKind {
    /// Any other error (exit code 1).
    Failure,
    /// Invalid input from the user (exit code 2).
    Usage,
    /// A folder, alias or tag was not found (exit code 3).
    NotFound,
    /// A reference matches several folders (exit code 4).
    Ambiguous,
    /// The change conflicts with existing data (exit code 5).
    Conflict,
}

impl Error {
    /// The category of this error.
    pub fn kind(&self) -> ErrorKind {
        match self {
            // Names and identifiers reach the library as user input;
            // invalid ones found on disk are reported by `gy scan`, not
            // returned as errors.
            Self::Name(_) | Self::Id(_) => ErrorKind::Usage,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::id::Id;
    use crate::name::Name;

    #[test]
    fn wraps_name_error() {
        let err: Error = Name::new("a/b").unwrap_err().into();
        assert_eq!(err.kind(), ErrorKind::Usage);
        assert_eq!(err.to_string(), "name contains forbidden character '/'");
    }

    #[test]
    fn wraps_id_error() {
        let err: Error = Id::parse("abc").unwrap_err().into();
        assert_eq!(err.kind(), ErrorKind::Usage);
        assert_eq!(err.to_string(), "identifier has 3 characters, expected 12");
    }

    #[test]
    fn question_mark_converts() {
        fn parse(s: &str) -> Result<Id> {
            Ok(Id::parse(s)?)
        }
        assert!(matches!(parse("x"), Err(Error::Id(_))));
    }
}
