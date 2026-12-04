//! Folder search: how a query matches a name, alias or tag (SPEC §5.1).

use regex::{Regex, RegexBuilder};

use crate::error::{Error, Result};
use crate::slug::{fold, nfc, slug};

/// Where the query must occur in the target.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Position {
    /// Anywhere (the default).
    #[default]
    Substring,
    /// The whole target.
    Exact,
    /// At the start.
    Prefix,
    /// At the end.
    Suffix,
}

/// How the query and targets are compared.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Comparison {
    /// Slugs (the default, SPEC §3.3).
    #[default]
    Slug,
    /// Raw names after NFC normalization, ignoring case (`--no-slug`).
    Nfc,
    /// Raw names after NFC normalization, case-sensitive (`-I`).
    NfcCaseSensitive,
}

/// What `QUERY` is compared with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fields {
    pub name: bool,
    pub alias: bool,
    pub tag: bool,
}

impl Default for Fields {
    fn default() -> Self {
        Self {
            name: true,
            alias: true,
            tag: true,
        }
    }
}

/// A compiled `QUERY`.
#[derive(Debug, Clone)]
pub struct Matcher {
    kind: Kind,
}

#[derive(Debug, Clone)]
enum Kind {
    /// A literal, already slugged or normalized as `comparison` requires.
    Literal {
        text: String,
        position: Position,
        comparison: Comparison,
    },
    /// A glob over the whole name (NFC; folded unless case-sensitive).
    Glob {
        pattern: Vec<char>,
        case_sensitive: bool,
    },
    /// A regular expression, unanchored, over the NFC name.
    Regex(Regex),
}

impl Matcher {
    /// A literal query: no metacharacters (SPEC §5.1).
    pub fn literal(query: &str, position: Position, comparison: Comparison) -> Self {
        let text = match comparison {
            Comparison::Slug => slug(query),
            Comparison::Nfc => fold(&nfc(query)),
            Comparison::NfcCaseSensitive => nfc(query),
        };
        Self {
            kind: Kind::Literal {
                text,
                position,
                comparison,
            },
        }
    }

    /// A glob (`*`, `?`, `[abc]`, `[a-z]`, `[!x]`, `\` to escape), matched
    /// against the whole raw name after NFC, case-insensitively unless
    /// `case_sensitive`. Slugging would destroy the metacharacters.
    pub fn glob(pattern: &str, case_sensitive: bool) -> Self {
        let pattern = if case_sensitive {
            nfc(pattern)
        } else {
            fold(&nfc(pattern))
        };
        Self {
            kind: Kind::Glob {
                pattern: pattern.chars().collect(),
                case_sensitive,
            },
        }
    }

    /// A regular expression (the `regex` crate's syntax), matched anywhere
    /// in the raw name after NFC (anchor with `^` and `$`), case-insensitively
    /// unless `case_sensitive`. Matching time is linear in the name length,
    /// whatever the pattern.
    pub fn regex(pattern: &str, case_sensitive: bool) -> Result<Self> {
        let regex = RegexBuilder::new(&nfc(pattern))
            .case_insensitive(!case_sensitive)
            .build()
            .map_err(|source| Error::InvalidPattern {
                pattern: pattern.to_owned(),
                source,
            })?;
        Ok(Self {
            kind: Kind::Regex(regex),
        })
    }

    /// Whether the target matches. `raw` is the name as written; `slugged`
    /// its slug, if already known (the cache stores slugs).
    pub fn matches(&self, raw: &str, slugged: Option<&str>) -> bool {
        match &self.kind {
            Kind::Literal {
                text,
                position,
                comparison,
            } => {
                // An empty slug never matches (SPEC §3.3); an empty query
                // in the other modes is no query either.
                if text.is_empty() {
                    return false;
                }
                let target = match comparison {
                    Comparison::Slug => match slugged {
                        Some(s) => s.to_owned(),
                        None => slug(raw),
                    },
                    Comparison::Nfc => fold(&nfc(raw)),
                    Comparison::NfcCaseSensitive => nfc(raw),
                };
                match position {
                    Position::Substring => target.contains(text.as_str()),
                    Position::Exact => target == *text,
                    Position::Prefix => target.starts_with(text.as_str()),
                    Position::Suffix => target.ends_with(text.as_str()),
                }
            }
            Kind::Glob {
                pattern,
                case_sensitive,
            } => {
                let target = if *case_sensitive {
                    nfc(raw)
                } else {
                    fold(&nfc(raw))
                };
                glob_match(pattern, &target.chars().collect::<Vec<_>>())
            }
            Kind::Regex(regex) => regex.is_match(&nfc(raw)),
        }
    }
}

/// Matches `text` against a glob, anchored at both ends. Iterative, with
/// backtracking to the last `*` only, so it is linear in practice.
fn glob_match(pattern: &[char], text: &[char]) -> bool {
    let (mut p, mut t) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while t < text.len() {
        match pattern.get(p) {
            Some('*') => {
                star = Some((p, t));
                p += 1;
                continue;
            }
            Some('?') => {
                p += 1;
                t += 1;
                continue;
            }
            Some('[') => {
                if let Some((matched, next)) = class_match(pattern, p, text[t]) {
                    if matched {
                        p = next;
                        t += 1;
                        continue;
                    }
                } else if text[t] == '[' {
                    // An unclosed `[` is literal.
                    p += 1;
                    t += 1;
                    continue;
                }
            }
            Some('\\') if p + 1 < pattern.len() => {
                if pattern[p + 1] == text[t] {
                    p += 2;
                    t += 1;
                    continue;
                }
            }
            Some(c) if *c == text[t] => {
                p += 1;
                t += 1;
                continue;
            }
            _ => {}
        }
        // Mismatch: let the last `*` absorb one more character.
        match star {
            Some((sp, st)) => {
                p = sp + 1;
                t = st + 1;
                star = Some((sp, st + 1));
            }
            None => return false,
        }
    }
    pattern[p..].iter().all(|c| *c == '*')
}

/// Matches `c` against the class starting at `pattern[start] == '['`.
/// Returns whether it matched and the index after `]`, or `None` if the
/// class is not closed.
fn class_match(pattern: &[char], start: usize, c: char) -> Option<(bool, usize)> {
    let mut i = start + 1;
    let negated = matches!(pattern.get(i), Some('!' | '^'));
    if negated {
        i += 1;
    }
    let mut matched = false;
    let mut first = true;
    loop {
        let lo = *pattern.get(i)?;
        if lo == ']' && !first {
            return Some((matched != negated, i + 1));
        }
        first = false;
        if pattern.get(i + 1) == Some(&'-') && pattern.get(i + 2).is_some_and(|h| *h != ']') {
            let hi = pattern[i + 2];
            matched |= lo <= c && c <= hi;
            i += 3;
        } else {
            matched |= lo == c;
            i += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lit(q: &str, pos: Position, cmp: Comparison) -> Matcher {
        Matcher::literal(q, pos, cmp)
    }

    #[test]
    fn slugged_substring_by_default() {
        let m = lit("equipe rouge", Position::default(), Comparison::default());
        assert!(m.matches("Équipe_Rouge", None));
        assert!(m.matches("2026 ÉQUIPE-ROUGE archive", None));
        assert!(!m.matches("Équipe Bleue", None));
        // The cache's precomputed slug is used when given.
        assert!(m.matches("ignored", Some("equipe-rouge")));
    }

    #[test]
    fn positions() {
        let cases = [
            (Position::Exact, "acme", true),
            (Position::Exact, "acme-corp", false),
            (Position::Prefix, "acme-corp", true),
            (Position::Prefix, "old-acme", false),
            (Position::Suffix, "old-acme", true),
            (Position::Suffix, "acme-corp", false),
            (Position::Substring, "old-acme-corp", true),
        ];
        for (pos, target, expected) in cases {
            let m = lit("ACME", pos, Comparison::Slug);
            assert_eq!(m.matches(target, None), expected, "{pos:?} {target}");
        }
    }

    #[test]
    fn empty_slug_never_matches() {
        let m = lit("!!!", Position::Substring, Comparison::Slug);
        assert!(!m.matches("!!!", None));
        assert!(!m.matches("anything", None));
    }

    #[test]
    fn no_slug_keeps_punctuation_but_ignores_case() {
        let m = lit("Q3 (final)", Position::Substring, Comparison::Nfc);
        assert!(m.matches("Rapport q3 (FINAL)", None));
        assert!(!m.matches("Rapport Q3 final", None));
        // Accents matter without slugs, but NFC and NFD are the same.
        let m = lit("équipe", Position::Exact, Comparison::Nfc);
        assert!(m.matches("E\u{301}quipe", None));
        assert!(!m.matches("Equipe", None));
    }

    #[test]
    fn case_sensitive() {
        let m = lit("ACME", Position::Substring, Comparison::NfcCaseSensitive);
        assert!(m.matches("ACME Corp", None));
        assert!(!m.matches("Acme Corp", None));
    }

    #[test]
    fn regexes() {
        let cases = [
            ("acme", "Old ACME Corp", true),
            ("^acme", "Old ACME Corp", false),
            ("^acme", "ACME Corp", true),
            (r"\d{4}$", "Rapport 2026", true),
            (r"\d{4}$", "Rapport 2026 final", false),
            ("équipe", "E\u{301}QUIPE rouge", true), // NFD name, case folded
            ("^(a|b)+$", "abba", true),
        ];
        for (pattern, target, expected) in cases {
            let m = Matcher::regex(pattern, false).unwrap();
            assert_eq!(m.matches(target, None), expected, "{pattern} vs {target}");
        }
        let m = Matcher::regex("ACME", true).unwrap();
        assert!(m.matches("ACME", None));
        assert!(!m.matches("acme", None));
    }

    #[test]
    fn invalid_regex_is_a_usage_error() {
        let err = Matcher::regex("(unclosed", false).unwrap_err();
        assert!(matches!(&err, Error::InvalidPattern { pattern, .. } if pattern == "(unclosed"));
        assert_eq!(err.kind(), crate::ErrorKind::Usage);
    }

    #[test]
    fn globs() {
        let cases = [
            ("*", "anything", true),
            ("*", "", true),
            ("acme*", "ACME Corp", true),
            ("acme*", "old acme", false),
            ("*acme*", "old ACME corp", true),
            ("a?c", "abc", true),
            ("a?c", "ac", false),
            ("rapport-202[0-9]", "Rapport-2026", true),
            ("rapport-202[0-5]", "Rapport-2026", false),
            ("[!a]*", "bcd", true),
            ("[!a]*", "abc", false),
            ("[]x]", "]", true),
            ("a\\*", "a*", true),
            ("a\\*", "ab", false),
            ("[unclosed", "[unclosed", true),
            ("*.*.*", "a.b.c", true),
            (
                "*a*a*a*b",
                "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                false,
            ),
            ("équipe*", "E\u{301}QUIPE rouge", true),
        ];
        for (pattern, target, expected) in cases {
            let m = Matcher::glob(pattern, false);
            assert_eq!(m.matches(target, None), expected, "{pattern} vs {target}");
        }
        assert!(!Matcher::glob("acme*", true).matches("ACME", None));
        assert!(Matcher::glob("ACME*", true).matches("ACME", None));
    }
}
