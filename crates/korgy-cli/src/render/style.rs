//! Colors (SPEC §7): one meaning per color, in this module only.
//!
//! Colors are ANSI SGR sequences written directly; they never carry
//! meaning on their own (every colored item is also identifiable by its
//! column, prefix or label).

use crate::cli::ColorChoice;

/// What a piece of text is, which decides its color.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// Table headers.
    Header,
    /// Folder names.
    Folder,
    /// Symbolic links (`gy ls`).
    Link,
    Alias,
    Tag,
    /// The field that matched the query.
    Match,
    /// Something to look at: problems in reports, warnings.
    Warning,
    /// Errors, and destructive results (pruned metadata).
    Error,
}

impl Style {
    fn sgr(self) -> &'static str {
        match self {
            Self::Header => "1",
            Self::Folder => "1;34",
            Self::Link => "35",
            Self::Alias => "36",
            Self::Tag => "32",
            Self::Match => "1;4;33",
            Self::Warning => "33",
            Self::Error => "1;31",
        }
    }
}

/// `text` in `style`, or unchanged when colors are off.
pub fn paint(text: &str, style: Style, on: bool) -> String {
    if on && !text.is_empty() {
        format!("\x1b[{}m{text}\x1b[0m", style.sgr())
    } else {
        text.to_owned()
    }
}

/// Whether to color a stream (SPEC §7): `--color always|never` decide;
/// in `auto`, `NO_COLOR` (non-empty) turns colors off, `CLICOLOR_FORCE`
/// (non-empty and not `0`) turns them on, and otherwise colors follow
/// whether the stream is a terminal.
pub fn enabled(choice: ColorChoice, is_tty: bool, env: impl Fn(&str) -> Option<String>) -> bool {
    let set = |name: &str| env(name).is_some_and(|v| !v.is_empty());
    match choice {
        ColorChoice::Always => true,
        ColorChoice::Never => false,
        ColorChoice::Auto if set("NO_COLOR") => false,
        ColorChoice::Auto
            if set("CLICOLOR_FORCE") && env("CLICOLOR_FORCE").as_deref() != Some("0") =>
        {
            true
        }
        ColorChoice::Auto => is_tty,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |name| {
            vars.iter()
                .find(|(n, _)| *n == name)
                .map(|(_, v)| (*v).to_owned())
        }
    }

    #[test]
    fn choice_and_environment() {
        use ColorChoice::*;
        // (choice, stream is a terminal, environment, expected)
        type Case<'a> = (ColorChoice, bool, &'a [(&'a str, &'a str)], bool);
        let cases: &[Case] = &[
            (Auto, true, &[], true),
            (Auto, false, &[], false),
            (Auto, true, &[("NO_COLOR", "1")], false),
            (Auto, true, &[("NO_COLOR", "")], true), // empty means unset
            (Auto, false, &[("CLICOLOR_FORCE", "1")], true),
            (Auto, false, &[("CLICOLOR_FORCE", "0")], false),
            (
                Auto,
                false,
                &[("NO_COLOR", "1"), ("CLICOLOR_FORCE", "1")],
                false,
            ),
            (Always, false, &[("NO_COLOR", "1")], true),
            (Never, true, &[("CLICOLOR_FORCE", "1")], false),
        ];
        for (choice, tty, vars, expected) in cases {
            assert_eq!(
                enabled(*choice, *tty, env(vars)),
                *expected,
                "{choice:?} tty={tty} {vars:?}"
            );
        }
    }

    #[test]
    fn painting() {
        assert_eq!(paint("acme", Style::Alias, true), "\x1b[36macme\x1b[0m");
        assert_eq!(paint("acme", Style::Alias, false), "acme");
        assert_eq!(paint("", Style::Alias, true), "");
    }
}
