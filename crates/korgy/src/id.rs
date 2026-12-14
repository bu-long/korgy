//! Folder identifiers and identity markers (SPEC §3.1).
//!
//! An identifier is 12 characters from `0-9a-z`. A folder carries it as an
//! empty marker file named `.=<id>`, and names its nearest managed ancestor
//! with `..=<id>`.

use std::ffi::OsStr;
use std::fmt;
use std::str::FromStr;

/// Number of characters in an identifier.
pub const ID_LEN: usize = 12;

/// File name prefix of an identity marker.
pub const MARKER_PREFIX: &str = ".=";

/// File name prefix of a parent marker: `..=<id>` names the identifier of
/// the folder's nearest managed ancestor (SPEC §3.1).
pub const PARENT_PREFIX: &str = "..=";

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

    /// Draws a new identifier from the operating system's random number
    /// generator (DESIGN §4), uniformly over all 36^12 identifiers.
    ///
    /// The caller checks that the identifier is not already in use and
    /// draws again if it is.
    pub fn generate() -> crate::Result<Self> {
        Self::generate_from(getrandom::fill).map_err(crate::Error::Random)
    }

    /// Builds an identifier from random bytes supplied by `fill`, by
    /// rejection sampling: a byte `b < 252` (7 × 36) gives the character
    /// `ALPHABET[b % 36]`; other bytes are discarded so every character is
    /// equally likely.
    fn generate_from<E>(mut fill: impl FnMut(&mut [u8]) -> Result<(), E>) -> Result<Self, E> {
        const ALPHABET: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
        const LIMIT: u8 = 252;
        let mut id = String::with_capacity(ID_LEN);
        // About 2% of bytes are rejected, so one 16-byte batch almost
        // always suffices.
        let mut buf = [0u8; 16];
        while id.len() < ID_LEN {
            fill(&mut buf)?;
            for b in buf.iter().filter(|b| **b < LIMIT) {
                if id.len() == ID_LEN {
                    break;
                }
                id.push(char::from(ALPHABET[usize::from(b % 36)]));
            }
        }
        Ok(Self(id))
    }

    /// The identifier as a string.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// File name of this identifier's marker: `.=<id>`.
    pub fn marker_name(&self) -> String {
        format!("{MARKER_PREFIX}{}", self.0)
    }

    /// File name of a parent marker naming this identifier: `..=<id>`.
    pub fn parent_marker_name(&self) -> String {
        format!("{PARENT_PREFIX}{}", self.0)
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
/// Reads a directory entry's file name as a parent marker (`..=<id>`), as
/// [`parse_marker`] does for identity markers.
pub fn parse_parent_marker(file_name: &OsStr) -> Option<Result<Id, IdError>> {
    let suffix = file_name
        .as_encoded_bytes()
        .strip_prefix(PARENT_PREFIX.as_bytes())?;
    Some(match std::str::from_utf8(suffix) {
        Ok(s) => Id::parse(s),
        Err(_) => Err(IdError::NotUtf8),
    })
}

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
    fn parent_markers() {
        let id = Id::parse("k3f9x2m7q8ab").unwrap();
        assert_eq!(id.parent_marker_name(), "..=k3f9x2m7q8ab");
        assert_eq!(
            parse_parent_marker(OsStr::new("..=k3f9x2m7q8ab")),
            Some(Ok(id.clone()))
        );
        // The two kinds never mistake one another.
        assert_eq!(parse_marker(OsStr::new("..=k3f9x2m7q8ab")), None);
        assert_eq!(parse_parent_marker(OsStr::new(".=k3f9x2m7q8ab")), None);
        assert!(matches!(
            parse_parent_marker(OsStr::new("..=BAD")),
            Some(Err(_))
        ));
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

    #[test]
    fn generated_ids_are_valid_and_distinct() {
        let mut seen = std::collections::HashSet::new();
        for _ in 0..1000 {
            let id = Id::generate().unwrap();
            assert_eq!(Id::parse(id.as_str()), Ok(id.clone()));
            assert!(seen.insert(id), "duplicate identifier");
        }
    }

    #[test]
    fn generate_maps_bytes_to_alphabet() {
        let id = Id::generate_from(|buf: &mut [u8]| {
            for (i, b) in buf.iter_mut().enumerate() {
                // 0..=9 → digits, 10.. → letters, 36 + 11 wraps to 'b'.
                *b = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 36 + 11, 0, 0, 0, 0][i];
            }
            Ok::<_, ()>(())
        })
        .unwrap();
        assert_eq!(id.as_str(), "0123456789ab");
    }

    #[test]
    fn generate_rejects_high_bytes() {
        let mut calls = 0;
        let id = Id::generate_from(|buf: &mut [u8]| {
            calls += 1;
            // First batch: 252..=255 only, all rejected, except one 35.
            // Second batch: 251 (= 6 × 36 + 35) accepted as 'z'.
            let fill = if calls == 1 { 252 } else { 251 };
            buf.fill(fill);
            if calls == 1 {
                buf[3] = 35;
            }
            Ok::<_, ()>(())
        })
        .unwrap();
        assert_eq!(calls, 2);
        assert_eq!(id.as_str(), "zzzzzzzzzzzz");
    }

    #[test]
    fn generate_propagates_rng_error() {
        assert_eq!(
            Id::generate_from(|_: &mut [u8]| Err("no rng")),
            Err("no rng")
        );
    }
}
