//! Alias and tag names (SPEC §3.2).
//!
//! A [`Name`] is the value of an alias or tag as the user typed it. It is
//! stored as the attribute file name after its prefix (`@` or `#`), so it
//! must be a valid, portable file name component.
//!
//! Identity between names is their slug (SPEC §3.3); that comparison is not
//! done here.

use std::fmt;

/// Characters refused in names besides control characters: `/` and `:`,
/// and those forbidden in file names on Windows (SPEC §3.2).
const FORBIDDEN: &[char] = &['/', ':', '\\', '*', '?', '"', '<', '>', '|'];

/// A validated alias or tag name.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Name(String);

impl Name {
    /// Validates `name` against SPEC §3.2:
    /// - non-empty;
    /// - no leading or trailing whitespace;
    /// - no control character (NUL included);
    /// - none of `/ : \ * ? " < > |`.
    pub fn new(name: &str) -> Result<Self, NameError> {
        if name.is_empty() {
            return Err(NameError::Empty);
        }
        if name.starts_with(char::is_whitespace) || name.ends_with(char::is_whitespace) {
            return Err(NameError::SurroundingWhitespace);
        }
        if let Some(c) = name
            .chars()
            .find(|c| c.is_control() || FORBIDDEN.contains(c))
        {
            return Err(NameError::ForbiddenChar(c));
        }
        Ok(Self(name.to_owned()))
    }

    /// The name as the user typed it.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<&str> for Name {
    type Error = NameError;

    fn try_from(name: &str) -> Result<Self, Self::Error> {
        Self::new(name)
    }
}

/// Why a string is not a valid alias or tag name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NameError {
    /// The name is empty.
    Empty,
    /// The name starts or ends with whitespace.
    SurroundingWhitespace,
    /// The name contains a control or forbidden character.
    ForbiddenChar(char),
}

impl fmt::Display for NameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("name is empty"),
            Self::SurroundingWhitespace => f.write_str("name starts or ends with whitespace"),
            Self::ForbiddenChar(c) if c.is_control() => {
                write!(f, "name contains control character {}", c.escape_unicode())
            }
            Self::ForbiddenChar(c) => write!(f, "name contains forbidden character '{c}'"),
        }
    }
}

impl std::error::Error for NameError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_names() {
        for name in [
            "client",
            "ACME",
            "Équipe Rouge",
            "Cœur d'Équipe",
            "Straße",
            "client_ACME",
            "Rapport Q3 (final)",
            "2026",
            "a",
            "#client",
            "@acme",
            "-archived",
            "archived-",
            ".hidden",
            "Ελληνικά",
            "Кириллица",
            "日本語",
            "🦀 rust",
            "inner  double  spaces",
            "a.b,c;d=e+f&g%h!i[j]k{l}m~n'o`p^q$r@s#t",
        ] {
            let parsed = Name::new(name);
            assert!(parsed.is_ok(), "{name:?} should be valid: {parsed:?}");
            assert_eq!(parsed.unwrap().as_str(), name, "name kept as typed");
        }
    }

    #[test]
    fn empty() {
        assert_eq!(Name::new(""), Err(NameError::Empty));
    }

    #[test]
    fn surrounding_whitespace() {
        for name in [
            " client",
            "client ",
            "\tclient",
            "client\n",
            " ",
            "\u{a0}client",   // no-break space
            "client\u{3000}", // ideographic space
        ] {
            assert_eq!(
                Name::new(name),
                Err(NameError::SurroundingWhitespace),
                "{name:?}"
            );
        }
    }

    #[test]
    fn forbidden_characters() {
        for (name, c) in [
            ("a/b", '/'),
            ("a:b", ':'),
            ("a\\b", '\\'),
            ("a*b", '*'),
            ("a?b", '?'),
            ("a\"b", '"'),
            ("a<b", '<'),
            ("a>b", '>'),
            ("a|b", '|'),
            ("a\0b", '\0'),
            ("a\tb", '\t'),
            ("a\nb", '\n'),
            ("a\u{1b}b", '\u{1b}'),
            ("a\u{7f}b", '\u{7f}'),
            ("a\u{85}b", '\u{85}'),
            ("../x", '/'),
        ] {
            assert_eq!(
                Name::new(name),
                Err(NameError::ForbiddenChar(c)),
                "{name:?}"
            );
        }
    }

    #[test]
    fn first_forbidden_character_is_reported() {
        assert_eq!(Name::new("a|b/c"), Err(NameError::ForbiddenChar('|')));
    }

    #[test]
    fn error_messages() {
        assert_eq!(NameError::Empty.to_string(), "name is empty");
        assert_eq!(
            NameError::ForbiddenChar('/').to_string(),
            "name contains forbidden character '/'"
        );
        assert_eq!(
            NameError::ForbiddenChar('\0').to_string(),
            "name contains control character \\u{0}"
        );
    }

    #[test]
    fn try_from_and_display() {
        let name = Name::try_from("Équipe Rouge").unwrap();
        assert_eq!(name.to_string(), "Équipe Rouge");
        assert!(Name::try_from("a/b").is_err());
    }
}
