//! Rendering of `gy cp` (and `gy mv`): GNU `-v` lines, silent otherwise.

use std::io::{self, Write};
use std::path::Path;

use korgy::fsops::copy::{Action, Skip};

use crate::cmd::cp::Transferred;

pub fn render(out: &mut impl Write, t: &Transferred) -> io::Result<()> {
    if !t.verbose {
        return Ok(());
    }
    let shown = |p: &Path| p.strip_prefix(&t.cwd).unwrap_or(p).display().to_string();
    for a in &t.actions {
        match a {
            Action::Copied { from, to, backup } => {
                // GNU mv -v across filesystems: "copied", then "removed".
                let verb = if t.moving { "copied " } else { "" };
                write!(out, "{verb}'{}' -> '{}'", shown(from), shown(to))?;
                if let Some(b) = backup {
                    write!(out, " (backup: '{}')", shown(b))?;
                }
                writeln!(out)?;
            }
            Action::Renamed { from, to, backup } => {
                write!(out, "renamed '{}' -> '{}'", shown(from), shown(to))?;
                if let Some(b) = backup {
                    write!(out, " (backup: '{}')", shown(b))?;
                }
                writeln!(out)?;
            }
            Action::Removed { path } => writeln!(out, "removed '{}'", shown(path))?,
            Action::Skipped { to, reason } => {
                let why = match reason {
                    Skip::Exists => "exists",
                    Skip::NotNewer => "not older than its source",
                    Skip::Declined => "declined",
                };
                writeln!(out, "skipped '{}' ({why})", shown(to))?;
            }
        }
    }
    for (path, id) in &t.assigned {
        writeln!(out, "folder '{}': new identifier {id}", shown(path))?;
    }
    Ok(())
}
