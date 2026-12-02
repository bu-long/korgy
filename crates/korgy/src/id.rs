//! Folder identifiers and identity markers (SPEC §3.1).
//!
//! An identifier is 12 characters from `0-9a-z`. A folder carries it as an
//! empty marker file named `.=<id>`, and its metadata lives under
//! `.korgy/byid/<id>/`.
//!
//! Generation is not here yet: it needs an OS random source (DESIGN §4).

use std::ffi::OsStr;
use std::fmt;
use std::str::FromStr;

/// Number of characters in an identifier.
pub const ID_LEN: usize = 12;

/// File name prefix of an identity marker.
pub const MARKER_PREFIX: &str = ".=";

/// A valid folder identifier.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Id(String);

impl Id {
    /// Parses an identifier: exactly [`ID_LEN`] characters from `0-9a-z`.
    /// Upper case is refused, not folded: identifiers are directory names
    /// under `.korgy/` and must not depend on filesystem case sensitivity.
    pub fn parse(s: &str) -> Result<Self, IdError> {
        if let Some(c) = s.chars().find(|c| !is_id_char(*c)) {
            return Err(IdError::InvalidChar(c));
        }
        // Only ASCII remains, so the byte length is the character count.
        if s.len() != ID_LEN {
            return Err(IdError::WrongLength(s.len()));
        }
        Ok(Self(s.to_owned()))
    }

    /// The identifier as a string.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// File name of this identifier's marker: `.=<id>`.
    pub fn marker_name(&self) -> String {
        format!("{MARKER_PREFIX}{}", self.0)
    }
}

fn is_id_char(c: char) -> bool {
    c.is_ascii_digit() || c.is_ascii_lowercase()
}

/// Reads a directory entry's file name as an identity marker.
///
/// Returns `None` if the name does not start with `.=` (not a marker),
/// `Some(Ok(id))` for a valid marker, and `Some(Err(_))` for a marker whose
/// identifier is invalid, which `gy scan` reports.
pub fn parse_marker(file_name: &OsStr) -> Option<Result<Id, IdError>> {
    let suffix = file_name
        .as_encoded_bytes()
        .strip_prefix(MARKER_PREFIX.as_bytes())?;
    Some(match std::str::from_utf8(suffix) {
        Ok(s) => Id::parse(s),
        Err(_) => Err(IdError::NotUtf8),
    })
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for Id {
    type Err = IdError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

/// Why a string is not a valid identifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdError {
    /// Not [`ID_LEN`] characters long (the actual length is given).
    WrongLength(usize),
    /// A character outside `0-9a-z`.
    InvalidChar(char),
    /// A marker file name that is not valid UTF-8 after `.=`.
    NotUtf8,
}

impl fmt::Display for IdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WrongLength(n) => write!(f, "identifier has {n} characters, expected {ID_LEN}"),
            Self::InvalidChar(c) if c.is_ascii_uppercase() => write!(
                f,
                "identifier contains upper-case '{c}'; identifiers are lower case"
            ),
            Self::InvalidChar(c) => write!(
                f,
                "identifier contains '{}', expected only 0-9 and a-z",
                c.escape_default()
            ),
            Self::NotUtf8 => f.write_str("identifier is not valid UTF-8"),
        }
    }
}

impl std::error::Error for IdError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_ids() {
        for s in [
            "k3f9x2m7q8ab",
            "000000000000",
            "zzzzzzzzzzzz",
            "0123456789az",
        ] {
            let id = Id::parse(s).unwrap();
            assert_eq!(id.as_str(), s);
            assert_eq!(id.to_string(), s);
            assert_eq!(s.parse::<Id>().unwrap(), id);
        }
    }

    #[test]
    fn wrong_length() {
        for (s, n) in [("", 0), ("k3f9x2m7q8a", 11), ("k3f9x2m7q8abc", 13)] {
            assert_eq!(Id::parse(s), Err(IdError::WrongLength(n)), "{s:?}");
        }
    }

    #[test]
    fn invalid_chars() {
        for (s, c) in [
            ("K3f9x2m7q8ab", 'K'),
            ("k3f9x2m7q8aB", 'B'),
            ("k3f9x2m7q8a-", '-'),
            ("k3f9x2m7q8a ", ' '),
            ("k3f9x2m7q8a/", '/'),
            ("k3f9x2m7q8aé", 'é'),
            ("k3f9x2m7q8a\0", '\0'),
            ("k3f9x2m7q8a_", '_'),
        ] {
            assert_eq!(Id::parse(s), Err(IdError::InvalidChar(c)), "{s:?}");
        }
    }

    #[test]
    fn invalid_char_wins_over_length() {
        // A full-width digit is not ASCII: report it rather than a length
        // computed in bytes.
        assert_eq!(Id::parse("k3f9x2m7q8a１"), Err(IdError::InvalidChar('１')));
    }

    #[test]
    fn marker_round_trip() {
        let id = Id::parse("k3f9x2m7q8ab").unwrap();
        assert_eq!(id.marker_name(), ".=k3f9x2m7q8ab");
        assert_eq!(parse_marker(OsStr::new(&id.marker_name())), Some(Ok(id)));
    }

    #[test]
    fn not_a_marker() {
        for name in [
            "k3f9x2m7q8ab",
            ".k3f9x2m7q8ab",
            "=k3f9x2m7q8ab",
            ".korgy",
            "",
            ".",
        ] {
            assert_eq!(parse_marker(OsStr::new(name)), None, "{name:?}");
        }
    }

    #[test]
    fn invalid_markers() {
        assert_eq!(
            parse_marker(OsStr::new(".=")),
            Some(Err(IdError::WrongLength(0)))
        );
        assert_eq!(
            parse_marker(OsStr::new(".=K3F9X2M7Q8AB")),
            Some(Err(IdError::InvalidChar('K')))
        );
        assert_eq!(
            parse_marker(OsStr::new(".=k3f9x2m7q8ab.txt")),
            Some(Err(IdError::InvalidChar('.')))
        );
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_marker() {
        use std::os::unix::ffi::OsStrExt;
        let name = OsStr::from_bytes(b".=k3f9x2m7q8a\xff");
        assert_eq!(parse_marker(name), Some(Err(IdError::NotUtf8)));
    }

    #[test]
    fn error_messages() {
        assert_eq!(
            IdError::WrongLength(3).to_string(),
            "identifier has 3 characters, expected 12"
        );
        assert_eq!(
            IdError::InvalidChar('K').to_string(),
            "identifier contains upper-case 'K'; identifiers are lower case"
        );
        assert_eq!(
            IdError::InvalidChar('\0').to_string(),
            "identifier contains '\\u{0}', expected only 0-9 and a-z"
        );
    }
}
