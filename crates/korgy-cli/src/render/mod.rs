//! Rendering: the only place that prints (CLAUDE.md).
//!
//! Results go to stdout, diagnostics to stderr (SPEC §7). The `-o` formats
//! come with the first listing command.

use std::error::Error as _;
use std::io::{self, Write};
use std::path::Path;

use crate::cmd::Output;
use crate::cmd::edit::{Edited, What};
use crate::error::CliError;

/// Writes a command's result to `out`.
pub fn output(out: &mut impl Write, result: &Output) -> io::Result<()> {
    match result {
        Output::Init(i) => writeln!(out, "Initialized Korgy root in {}", i.path.display()),
        Output::Edit(e) => edited(out, e),
        Output::Version(v) => writeln!(out, "gy {v}"),
    }
}

fn edited(out: &mut impl Write, e: &Edited) -> io::Result<()> {
    let folder = format!("folder/{}", display_rel(&e.folder));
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

/// Writes an error and its causes to `err`: a one-line summary, then the
/// cause chain (SPEC §7).
pub fn error(err: &mut impl Write, e: &CliError) -> io::Result<()> {
    writeln!(err, "gy: error: {e}")?;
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
        output(&mut buf, result).unwrap();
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
            render(&edited(
                true,
                &["a/.=id", ".korgy/byid/id/#x"],
                &[".korgy/byid/id/#y"]
            )),
            "would create a/.=id\nwould create .korgy/byid/id/#x\nwould remove .korgy/byid/id/#y\n"
        );
        assert_eq!(
            render(&edited(true, &[], &[])),
            "folder/Clients/ACME unchanged (dry run)\n"
        );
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
        error(&mut buf, &e).unwrap();
        assert_eq!(
            String::from_utf8(buf).unwrap(),
            "gy: error: cannot access /r/x\n  caused by: denied\n"
        );
    }
}
