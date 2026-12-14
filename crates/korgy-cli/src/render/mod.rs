//! Rendering: the only place that prints (CLAUDE.md).
//!
//! Results go to stdout, diagnostics to stderr (SPEC §7). Listings support
//! `-o text|wide|json|yaml|name` (SPEC §4.1).

use std::error::Error as _;
use std::io::{self, Write};
use std::path::Path;
use std::time::Duration;

use crate::cmd::scan::Scanned;
use korgy::store::AttrKind;

use crate::cmd::edit::{Edited, What};
use crate::cmd::{Output, Warning};
use crate::error::CliError;

mod config;
mod describe;
mod find;
mod folders;
mod lists;
mod ls;
pub mod style;
mod table;
mod transfer;

use style::{Style, paint};

/// What rendering needs to know about stdout.
#[derive(Debug, Clone, Copy, Default)]
pub struct Options {
    /// Whether stdout is a terminal (pretty JSON, table width).
    pub tty: bool,
    /// Terminal width to fit tables in, if known.
    pub width: Option<usize>,
    /// Whether to use colors (SPEC §7).
    pub color: bool,
}

impl Options {
    /// For stdout: on a terminal, the width is `COLUMNS` if set (so users
    /// can override it), else the terminal's own width; a pipe gets full
    /// rows.
    pub fn for_stdout(tty: bool, color: bool) -> Self {
        let width = tty
            .then(|| {
                let columns = std::env::var("COLUMNS").ok().and_then(|c| c.parse().ok());
                columns.or_else(|| {
                    terminal_size::terminal_size_of(io::stdout())
                        .map(|(terminal_size::Width(w), _)| usize::from(w))
                })
            })
            .flatten()
            .filter(|w: &usize| *w > 0);
        Self { tty, width, color }
    }
}

/// Writes a command's result to `out`.
pub fn output(out: &mut impl Write, result: &Output, opts: &Options) -> io::Result<()> {
    match result {
        Output::Init(i) => writeln!(out, "Initialized Korgy root in {}", i.path.display()),
        Output::Edit(e) => edited(out, e, opts.color),
        Output::Describe(d) => describe::render(out, d, opts),
        Output::Ls(l) => ls::render(out, l, opts),
        Output::Found(f) => find::render(out, f, opts),
        Output::Transferred(t) => transfer::render(out, t),
        Output::Config(c) => config::render(out, c, opts),
        Output::Completion(script) => out.write_all(script.as_bytes()),
        Output::Folders(list) => folders::render(out, list, opts),
        Output::Tags(list) => lists::tags(out, list, opts),
        Output::Aliases(list) => lists::aliases(out, list, opts),
        Output::Scan(s) => scanned(out, s, opts.color),
        Output::Version(v) => writeln!(out, "gy {v}"),
    }
}

fn scanned(out: &mut impl Write, s: &Scanned, color: bool) -> io::Result<()> {
    let r = &s.report;
    // A report line's label, padded to align the details; problems stand out.
    let label = |text: &str, style: Option<Style>| {
        let pad = " ".repeat(17usize.saturating_sub(text.len()));
        match style {
            Some(st) => format!("{}{pad}", paint(text, st, color)),
            None => format!("{text}{pad}"),
        }
    };
    let warn = Some(Style::Warning);
    let plural = if r.folders == 1 { "" } else { "s" };
    if r.is_clean() {
        let note = if r.compared {
            "no changes"
        } else {
            "cache rebuilt"
        };
        return writeln!(out, "scanned {} folder{plural}: {note}", r.folders);
    }
    writeln!(out, "scanned {} folder{plural}", r.folders)?;
    for m in &r.moved {
        writeln!(
            out,
            "{}{} → {}",
            label("moved", None),
            display_rel(&m.from),
            display_rel(&m.to)
        )?;
    }
    for d in &r.deleted {
        writeln!(out, "{}{}", label("deleted", None), display_rel(&d.path))?;
    }
    for c in &r.attrs_added {
        writeln!(
            out,
            "{}{}{} on {}",
            label("added", None),
            marker(c.kind),
            c.name,
            display_rel(&c.path)
        )?;
    }
    for c in &r.attrs_removed {
        writeln!(
            out,
            "{}{}{} on {}",
            label("removed", None),
            marker(c.kind),
            c.name,
            display_rel(&c.path)
        )?;
    }
    for d in &r.duplicates {
        let paths: Vec<_> = d.paths.iter().map(|p| display_rel(p)).collect();
        writeln!(
            out,
            "{}{} in {}",
            label("duplicate id", warn),
            d.id,
            paths.join(", ")
        )?;
    }
    for p in &r.multiple_markers {
        writeln!(out, "{}{}", label("several markers", warn), display_rel(p))?;
    }
    for p in &r.invalid_markers {
        writeln!(out, "{}{}", label("invalid marker", warn), p.display())?;
    }
    for c in &r.alias_conflicts {
        let paths: Vec<_> = c.paths.iter().map(|p| display_rel(p)).collect();
        writeln!(
            out,
            "{}@{} on {}",
            label("alias conflict", warn),
            c.slug,
            paths.join(", ")
        )?;
    }
    for p in &r.nested_roots {
        writeln!(
            out,
            "{}{} (not scanned)",
            label("nested root", None),
            p.display()
        )?;
    }
    for p in &r.unreadable {
        writeln!(out, "{}{}", label("unreadable", warn), display_rel(p))?;
    }
    Ok(())
}

/// `.@` or `.#`, as the marker is named.
fn marker(kind: AttrKind) -> &'static str {
    kind.marker_prefix()
}

fn edited(out: &mut impl Write, e: &Edited, color: bool) -> io::Result<()> {
    let folder = format!(
        "folder/{}",
        paint(&display_rel(&e.folder), Style::Folder, color)
    );
    if e.dry_run {
        for p in &e.created {
            writeln!(out, "would create {}", p.display())?;
        }
        for p in &e.removed {
            writeln!(out, "would remove {}", p.display())?;
        }
        if e.is_unchanged() {
            writeln!(out, "{folder} unchanged (dry run)")?;
        }
        return Ok(());
    }
    let verb = match (e.is_unchanged(), e.what) {
        (true, _) => "unchanged",
        (false, What::Tag) => "tagged",
        (false, What::Alias) => "aliased",
    };
    writeln!(out, "{folder} {verb}")
}

/// A root-relative path for display; the root itself is `.`.
fn display_rel(path: &Path) -> String {
    if path.as_os_str().is_empty() {
        ".".to_owned()
    } else {
        path.display().to_string()
    }
}

/// Writes a warning to `err`.
pub fn warning(err: &mut impl Write, w: &Warning, color: bool) -> io::Result<()> {
    write!(err, "gy: {} ", paint("warning:", Style::Warning, color))?;
    match w {
        Warning::StaleCache { age } => writeln!(
            err,
            "the cache was last updated {} ago; results may be out of date (run `gy scan`)",
            human_age(*age)
        ),
        Warning::CacheNotUpdated { reason } => writeln!(
            err,
            "the change was made but the cache was not updated ({reason}); the next `gy scan` will report it"
        ),
        Warning::Unreadable { path, reason } => {
            writeln!(err, "cannot read {}: {reason}", path.display())
        }
    }
}

/// Asks a yes/no question on stderr and reads the answer from stdin;
/// anything but `y` or `yes` is no.
pub fn confirm(question: &str) -> io::Result<bool> {
    let mut err = io::stderr().lock();
    write!(err, "{question} [y/N] ")?;
    err.flush()?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    Ok(matches!(answer.trim().to_lowercase().as_str(), "y" | "yes"))
}

/// A duration in the largest whole unit: `3 days`, `1 hour`, `5 minutes`.
fn human_age(age: Duration) -> String {
    let secs = age.as_secs();
    let (n, unit) = match secs {
        0..60 => (secs, "second"),
        60..3600 => (secs / 60, "minute"),
        3600..86_400 => (secs / 3600, "hour"),
        _ => (secs / 86_400, "day"),
    };
    let plural = if n == 1 { "" } else { "s" };
    format!("{n} {unit}{plural}")
}

/// Writes an error and its causes to `err`: a one-line summary, then the
/// cause chain (SPEC §7).
pub fn error(err: &mut impl Write, e: &CliError, color: bool) -> io::Result<()> {
    writeln!(err, "gy: {} {e}", paint("error:", Style::Error, color))?;
    let mut source = e.source();
    while let Some(cause) = source {
        writeln!(err, "  caused by: {cause}")?;
        source = cause.source();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn render(result: &Output) -> String {
        let mut buf = Vec::new();
        output(&mut buf, result, &Options::default()).unwrap();
        String::from_utf8(buf).unwrap()
    }

    fn edited(dry_run: bool, created: &[&str], removed: &[&str]) -> Output {
        Output::Edit(Edited {
            what: What::Tag,
            folder: PathBuf::from("Clients/ACME"),
            id: None,
            dry_run,
            created: created.iter().map(PathBuf::from).collect(),
            removed: removed.iter().map(PathBuf::from).collect(),
        })
    }

    #[test]
    fn edit_summary() {
        assert_eq!(
            render(&edited(false, &["x"], &[])),
            "folder/Clients/ACME tagged\n"
        );
        assert_eq!(
            render(&edited(false, &[], &[])),
            "folder/Clients/ACME unchanged\n"
        );
    }

    #[test]
    fn dry_run_lists_files() {
        assert_eq!(
            render(&edited(true, &["a/.=id", "a/.#x"], &["a/.#y"])),
            "would create a/.=id\nwould create a/.#x\nwould remove a/.#y\n"
        );
        assert_eq!(
            render(&edited(true, &[], &[])),
            "folder/Clients/ACME unchanged (dry run)\n"
        );
    }

    #[test]
    fn scan_report() {
        use korgy::id::Id;
        use korgy::index::Report;
        use korgy::index::{AttrChange, Deleted, Moved};
        use korgy::store::AttrKind;
        let id = Id::parse("k3f9x2m7q8ab").unwrap();
        let clean = Report {
            folders: 1,
            compared: true,
            ..Report::default()
        };
        let scan = |report: Report| Output::Scan(Box::new(Scanned { report }));
        assert_eq!(
            render(&scan(clean.clone())),
            "scanned 1 folder: no changes\n"
        );
        let first = Report {
            compared: false,
            folders: 3,
            ..clean.clone()
        };
        assert_eq!(render(&scan(first)), "scanned 3 folders: cache rebuilt\n");
        let changed = Report {
            folders: 2,
            moved: vec![Moved {
                id: id.clone(),
                from: PathBuf::from("a"),
                to: PathBuf::from("b/a"),
            }],
            deleted: vec![Deleted {
                id: id.clone(),
                path: PathBuf::from("c"),
            }],
            attrs_added: vec![AttrChange {
                id,
                path: PathBuf::from("b/a"),
                kind: AttrKind::Tag,
                name: "client".into(),
            }],
            ..clean
        };
        assert_eq!(
            render(&scan(changed)),
            "scanned 2 folders\n\
             moved            a → b/a\n\
             deleted          c\n\
             added            .#client on b/a\n"
        );
    }

    #[test]
    fn warnings() {
        let mut buf = Vec::new();
        warning(
            &mut buf,
            &Warning::StaleCache {
                age: Duration::from_secs(3 * 86_400 + 5),
            },
            false,
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(buf).unwrap(),
            "gy: warning: the cache was last updated 3 days ago; results may be out of date (run `gy scan`)\n"
        );
        assert_eq!(human_age(Duration::from_secs(1)), "1 second");
        assert_eq!(human_age(Duration::from_secs(120)), "2 minutes");
        assert_eq!(human_age(Duration::from_secs(3600)), "1 hour");
    }

    #[test]
    fn root_folder_is_dot() {
        assert_eq!(display_rel(Path::new("")), ".");
    }

    #[test]
    fn error_with_causes() {
        let io = io::Error::new(io::ErrorKind::PermissionDenied, "denied");
        let e = CliError::Korgy(korgy::Error::Io {
            path: PathBuf::from("/r/x"),
            source: io,
        });
        let mut buf = Vec::new();
        error(&mut buf, &e, false).unwrap();
        assert_eq!(
            String::from_utf8(buf).unwrap(),
            "gy: error: cannot access /r/x\n  caused by: denied\n"
        );
        let mut buf = Vec::new();
        error(&mut buf, &e, true).unwrap();
        assert!(
            String::from_utf8(buf)
                .unwrap()
                .starts_with("gy: \x1b[1;31merror:\x1b[0m cannot access /r/x\n")
        );
    }
}
