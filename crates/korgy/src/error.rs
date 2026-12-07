//! The library's error type (DESIGN §11).
//!
//! Every fallible public function returns [`Result`]. Each error has a
//! [`ErrorKind`], which the command line turns into an exit code (SPEC §7).

use std::path::PathBuf;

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

    /// A root without `.korgy/root` (its `.korgy/` was made by hand).
    #[error("{} has no root identifier in .korgy/root; run `gy init` in it to add one", path.display())]
    NoRootId {
        /// The root.
        path: PathBuf,
    },

    /// `.korgy/root` does not hold a valid identifier.
    #[error("invalid root identifier in {}", path.display())]
    InvalidRootId {
        /// The `.korgy/root` file.
        path: PathBuf,
        /// Why the identifier is invalid.
        #[source]
        source: IdError,
    },

    /// The cache database failed.
    #[error("cache database error (the cache can be rebuilt with `gy scan --full`)")]
    Cache(#[from] rusqlite::Error),

    /// `gy init` on a directory that is already a root.
    #[error("{} is already a Korgy root", path.display())]
    AlreadyRoot {
        /// The directory.
        path: PathBuf,
    },

    /// An alias to add is already used by another folder (SPEC §5.4).
    #[error(
        "alias '{name}' is already used by {}; use --force to add it anyway",
        if owners.len() == 1 { "another folder".to_owned() } else { format!("{} other folders", owners.len()) }
    )]
    AliasInUse {
        /// The alias.
        name: String,
        /// Identifiers of the folders already using it.
        owners: Vec<crate::id::Id>,
    },

    /// No root contains the starting directory.
    #[error(
        "no Korgy root found from {}: no .korgy/ directory there or in its parents (create one with `gy init`)",
        start.display()
    )]
    RootNotFound {
        /// Where the search started.
        start: PathBuf,
    },

    /// A directory given as a root has no `.korgy/` directory.
    #[error("{} is not a Korgy root: it has no .korgy/ directory", path.display())]
    NotARoot {
        /// The directory given.
        path: PathBuf,
    },

    /// A path given as a folder is outside the root.
    #[error("{} is outside the Korgy root", path.display())]
    NotInRoot {
        /// The folder given.
        path: PathBuf,
    },

    /// A path given as a folder is inside `.korgy/`.
    #[error("{} is inside .korgy/, which holds Korgy's own data", path.display())]
    InKorgyDir {
        /// The folder given.
        path: PathBuf,
    },

    /// A path given as a folder is not a directory.
    #[error("{} is not a folder", path.display())]
    NotADirectory {
        /// The path given.
        path: PathBuf,
    },

    /// A folder has several identity markers.
    #[error("{} has several .= identity markers; run `gy scan` to resolve them", folder.display())]
    MultipleMarkers {
        /// The folder.
        folder: PathBuf,
    },

    /// A folder's identity marker holds an invalid identifier.
    #[error("invalid identity marker {}; run `gy scan` to resolve it", path.display())]
    InvalidMarker {
        /// The marker file.
        path: PathBuf,
        /// Why the identifier is invalid.
        #[source]
        source: IdError,
    },

    /// The same name is both added and removed in one command.
    #[error("'{name}' is both added and removed")]
    AddAndRemove {
        /// The name, as given for adding.
        name: String,
    },

    /// A name to add has an empty slug, so it could never be found.
    #[error("'{name}' has no letters or digits, so it could never be searched")]
    EmptySlug {
        /// The name.
        name: String,
    },

    /// Invalid `cp`/`mv` arguments (missing destination, several sources
    /// to a non-directory, -T with a directory…).
    #[error("{message}")]
    BadTarget {
        /// What is wrong, GNU-style.
        message: String,
    },

    /// A `cp`/`mv` operation that cannot be done (copy a directory into
    /// itself, same file, directory without -r…).
    #[error("{message}")]
    Transfer {
        /// What is wrong, GNU-style.
        message: String,
    },

    /// An invalid `gy find` expression.
    #[error("find: {message}")]
    FindSyntax {
        /// What is wrong, e.g. "unknown predicate `-foo`".
        message: String,
    },

    /// A `gy find` test on Korgy metadata outside a root.
    #[error("find: {test} needs a Korgy root, and none contains the starting points")]
    FindNeedsRoot {
        /// The test, e.g. `-tag`.
        test: String,
    },

    /// An invalid `--regex` pattern.
    #[error("invalid regular expression '{pattern}'")]
    InvalidPattern {
        /// The pattern given.
        pattern: String,
        /// Why it is invalid.
        #[source]
        source: regex::Error,
    },

    /// No folder has the alias.
    #[error("no folder has alias '@{name}'")]
    AliasNotFound {
        /// The alias.
        name: String,
    },

    /// Several folders have the alias (or its identifier is duplicated).
    #[error("alias '@{name}' matches {} folders; run `gy scan` to see the conflict", ids.len())]
    AmbiguousAlias {
        /// The alias.
        name: String,
        /// The identifiers found.
        ids: Vec<crate::id::Id>,
    },

    /// The cache's answer no longer matches the filesystem.
    #[error(
        "the folder with alias '@{name}' has moved since the last scan; run `gy scan` and try again"
    )]
    StaleCache {
        /// The alias.
        name: String,
    },

    /// A new identifier's metadata directory appeared before it was used.
    #[error("identifier {id} is already in use; try again")]
    IdInUse {
        /// The identifier.
        id: crate::id::Id,
    },

    /// No unused identifier was found after several attempts.
    #[error("cannot find an unused identifier")]
    NoFreeId,

    /// The operating system's random number generator failed.
    #[error("cannot read the system random number generator")]
    Random(#[source] getrandom::Error),

    /// A filesystem operation failed.
    #[error("cannot access {}", path.display())]
    Io {
        /// The path being accessed.
        path: PathBuf,
        /// The underlying error.
        #[source]
        source: std::io::Error,
    },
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
            // The user named these paths or names.
            Self::NotARoot { .. }
            | Self::NotInRoot { .. }
            | Self::InKorgyDir { .. }
            | Self::NotADirectory { .. }
            | Self::AddAndRemove { .. }
            | Self::EmptySlug { .. }
            | Self::InvalidPattern { .. }
            | Self::FindSyntax { .. }
            | Self::FindNeedsRoot { .. }
            | Self::BadTarget { .. } => ErrorKind::Usage,
            Self::Transfer { .. } => ErrorKind::Failure,
            // The folder's state must be resolved before it can change.
            Self::MultipleMarkers { .. } | Self::InvalidMarker { .. } | Self::IdInUse { .. } => {
                ErrorKind::Conflict
            }
            Self::AlreadyRoot { .. } | Self::AliasInUse { .. } => ErrorKind::Conflict,
            Self::AliasNotFound { .. } => ErrorKind::NotFound,
            Self::AmbiguousAlias { .. } => ErrorKind::Ambiguous,
            Self::StaleCache { .. } => ErrorKind::Failure,
            Self::NoFreeId
            | Self::NoRootId { .. }
            | Self::InvalidRootId { .. }
            | Self::Cache(_) => ErrorKind::Failure,
            // Not NotFound: exit code 3 means a folder, alias or tag was not
            // found, and scripts must not mistake a missing root for that.
            Self::RootNotFound { .. } | Self::Random(_) | Self::Io { .. } => ErrorKind::Failure,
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
