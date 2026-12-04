//! Slugs (SPEC §3.3, DESIGN §5).
//!
//! Names, aliases, tags and queries are compared through their slug, so
//! `Équipe_Rouge`, `equipe rouge` and `ÉQUIPE-ROUGE` are the same.

use icu_casemap::CaseMapperBorrowed;
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

/// Full case folding with the compiled-in Unicode data.
const CASE_MAPPER: CaseMapperBorrowed<'static> = CaseMapperBorrowed::new();

/// Full case folding alone (step 2), for comparisons without slugs.
pub fn fold(s: &str) -> String {
    CASE_MAPPER.fold_string(s).into_owned()
}

/// Unicode NFC normalization, so macOS (NFD) and Linux (NFC) names
/// compare equal without slugging.
pub fn nfc(s: &str) -> String {
    s.nfc().collect()
}

/// Computes the slug of `s`:
///
/// 1. NFKD decomposition, then removal of combining marks (`é` → `e`); this
///    also makes NFC (Linux) and NFD (macOS) inputs equal;
/// 2. full case folding (`É` → `e`, `ß` → `ss`);
/// 3. fixed transliteration of letters that do not decompose:
///    `œ` → `oe`, `æ` → `ae`, `ø` → `o`, `ł` → `l`, `đ` → `d`, `þ` → `th`;
///    other scripts are kept as they are;
/// 4. every run of characters that are not letters or digits becomes a
///    single `-`, and leading and trailing `-` are removed.
///
/// The result may be empty (e.g. for `"!!!"`); an empty slug never matches
/// anything, which is for the caller to enforce.
pub fn slug(s: &str) -> String {
    // 1. Decompose and drop combining marks.
    let stripped: String = s.nfkd().filter(|c| !is_combining_mark(*c)).collect();

    // 2. Full case folding.
    let folded = CASE_MAPPER.fold_string(&stripped);

    // 3 and 4, in one pass. Transliterated letters are all alphanumeric
    // ASCII, so the transliteration cannot create separators.
    let mut out = String::with_capacity(folded.len());
    let mut pending_dash = false;
    for c in folded.chars() {
        if c.is_alphanumeric() {
            if pending_dash && !out.is_empty() {
                out.push('-');
            }
            pending_dash = false;
            match transliterate(c) {
                Some(t) => out.push_str(t),
                None => out.push(c),
            }
        } else {
            pending_dash = true;
        }
    }
    out
}

/// Step 3: letters that neither decompose nor fold to ASCII. Input is
/// already case-folded, so only lower-case forms appear.
fn transliterate(c: char) -> Option<&'static str> {
    Some(match c {
        'œ' => "oe",
        'æ' => "ae",
        'ø' => "o",
        'ł' => "l",
        'đ' => "d",
        'þ' => "th",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spec_examples() {
        for (input, expected) in [
            ("Rapport Q3 (final)", "rapport-q3-final"),
            ("Cœur d'Équipe", "coeur-d-equipe"),
            ("client_ACME", "client-acme"),
            ("Équipe_Rouge", "equipe-rouge"),
            ("equipe rouge", "equipe-rouge"),
            ("Client", "client"),
            ("CLIENT", "client"),
        ] {
            assert_eq!(slug(input), expected, "{input:?}");
        }
    }

    #[test]
    fn french() {
        for (input, expected) in [
            ("Élève", "eleve"),
            ("garçon", "garcon"),
            ("Noël", "noel"),
            ("ŒUVRE", "oeuvre"),
            ("Ægir", "aegir"),
            ("à l'été", "a-l-ete"),
            ("Ça va ?", "ca-va"),
        ] {
            assert_eq!(slug(input), expected, "{input:?}");
        }
    }

    #[test]
    fn german() {
        for (input, expected) in [
            ("Straße", "strasse"),
            ("STRASSE", "strasse"),
            ("ẞ", "ss"),
            ("Größe", "grosse"),
            ("Ärger über Öl", "arger-uber-ol"),
        ] {
            assert_eq!(slug(input), expected, "{input:?}");
        }
    }

    #[test]
    fn other_latin() {
        for (input, expected) in [
            ("Øresund", "oresund"),
            ("Łódź", "lodz"),
            ("Đorđe", "dorde"),
            ("Þór", "thor"),
            ("İstanbul", "istanbul"),
            ("ﬁnal", "final"), // ligature, decomposed by NFKD
        ] {
            assert_eq!(slug(input), expected, "{input:?}");
        }
    }

    #[test]
    fn non_latin_scripts_are_kept() {
        for (input, expected) in [
            ("Ελληνικά", "ελληνικα"),
            ("ΟΔΟΣ", "οδοσ"),
            ("οδός", "οδοσ"), // final sigma folds to σ
            ("Привет Мир", "привет-мир"),
            ("Йод", "иод"), // й decomposes to и + breve
            ("日本語 ファイル", "日本語-ファイル"),
            ("ｶﾀｶﾅ", "カタカナ"), // half-width, NFKD
        ] {
            assert_eq!(slug(input), expected, "{input:?}");
        }
    }

    #[test]
    fn separators() {
        for (input, expected) in [
            ("a  b", "a-b"),
            ("a - b", "a-b"),
            ("--a--", "a"),
            ("a/b\\c", "a-b-c"),
            ("(final)", "final"),
            ("a\u{a0}b", "a-b"),
            ("🦀 rust", "rust"),
            ("x²", "x2"),
            ("½", "1-2"), // NFKD: 1 ⁄ 2
        ] {
            assert_eq!(slug(input), expected, "{input:?}");
        }
    }

    #[test]
    fn empty_slugs() {
        for input in ["", "!!!", " - ", "🦀", "\u{301}"] {
            assert_eq!(slug(input), "", "{input:?}");
        }
    }

    #[test]
    fn nfc_and_nfd_are_equal() {
        let nfc = "\u{e9}quipe"; // é precomposed
        let nfd = "e\u{301}quipe"; // e + combining acute
        assert_eq!(slug(nfc), slug(nfd));
        assert_eq!(slug(nfd), "equipe");
    }

    #[test]
    fn spacing_marks_are_removed_too() {
        // SPEC says "combining marks": all of Mn, Mc and Me.
        assert!(is_combining_mark('\u{301}')); // Mn
        assert!(is_combining_mark('\u{93e}')); // Mc, Devanagari sign aa
        assert!(is_combining_mark('\u{20dd}')); // Me
    }

    /// Properties from DESIGN §5, checked on every Unicode scalar value:
    /// idempotence, and a result made of letters, digits and single inner
    /// dashes only.
    #[test]
    fn properties_over_all_chars() {
        for c in (0..=0x10_ffff).filter_map(char::from_u32) {
            let input = format!("A{c}b {c}");
            let s = slug(&input);
            assert_eq!(slug(&s), s, "not idempotent for U+{:04X}", c as u32);
            assert!(
                s.chars().all(|c| c == '-' || c.is_alphanumeric()),
                "bad character in {s:?} for U+{:04X}",
                c as u32
            );
            assert!(
                !s.starts_with('-') && !s.ends_with('-') && !s.contains("--"),
                "bad dashes in {s:?} for U+{:04X}",
                c as u32
            );
        }
    }
}
