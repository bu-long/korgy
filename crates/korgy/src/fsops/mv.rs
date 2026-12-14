//! `gy mv` (SPEC §5.7, DESIGN §9).
//!
//! - Within a filesystem: `rename(2)`. Markers move with the folders, so
//!   their metadata needs nothing; only the moved folder's `..=` is renamed
//!   to name its new nearest managed ancestor ([`update_parent`]).
//! - Across filesystems: an exact copy (markers and all, every attribute
//!   preserved), then a comparison of the two trees, and only then the
//!   source is deleted. If the comparison fails, both are kept. The delete
//!   uses `std::fs::remove_dir_all`, which works relative to directory
//!   descriptors and never follows a symbolic link swapped in meanwhile.
//! - Between roots: [`check_aliases`] refuses, *before* anything moves, an
//!   alias already used in the destination root.

use std::fs::{self, Metadata};
use std::io;
use std::path::Path;

use crate::error::{Error, Result};
use crate::fsops::copy::{self, Action, CopyOptions, Preserve, Skip};
use crate::fsops::transfer::{Backup, Overwrite, inside, io_err, same_file};
use crate::root::{KORGY_DIR, Root};
use crate::slug::slug;
use crate::store;

#[derive(Debug, Clone, Default)]
pub struct MoveOptions {
    pub overwrite: Overwrite,
    /// `-u`: skip targets at least as new as their source.
    pub update: bool,
    pub backup: Option<Backup>,
}

/// Moves `source` to `target`. `ask` answers `-i`.
pub fn move_entry(
    source: &Path,
    target: &Path,
    opts: &MoveOptions,
    ask: &mut dyn FnMut(&Path) -> bool,
) -> Result<Vec<Action>> {
    let meta = fs::symlink_metadata(source).map_err(io_err(source))?;
    // Same file: an error, unless only the name's case changes (a rename
    // on case-insensitive filesystems, as on macOS by default).
    let case_rename =
        fs::symlink_metadata(target).is_ok() && same_file(source, target) && source != target;
    if !case_rename && fs::symlink_metadata(target).is_ok() && same_file(source, target) {
        return Err(transfer(format!(
            "'{}' and '{}' are the same file",
            source.display(),
            target.display()
        )));
    }
    if meta.is_dir() && inside(source, target) {
        return Err(transfer(format!(
            "cannot move '{}' to a subdirectory of itself, '{}'",
            source.display(),
            target.display()
        )));
    }

    let mut backup = None;
    if !case_rename {
        match fs::symlink_metadata(target) {
            Ok(t) => {
                if t.is_dir() && !meta.is_dir() {
                    return Err(transfer(format!(
                        "cannot overwrite directory '{}' with non-directory",
                        target.display()
                    )));
                }
                if !t.is_dir() && meta.is_dir() {
                    return Err(transfer(format!(
                        "cannot overwrite non-directory '{}' with directory '{}'",
                        target.display(),
                        source.display()
                    )));
                }
                let skip = |reason| {
                    Ok(vec![Action::Skipped {
                        to: target.to_path_buf(),
                        reason,
                    }])
                };
                if opts.update && mtime(&t) >= mtime(&meta) {
                    return skip(Skip::NotNewer);
                }
                match opts.overwrite {
                    Overwrite::Never => return skip(Skip::Exists),
                    Overwrite::Ask if !ask(target) => return skip(Skip::Declined),
                    _ => {}
                }
                if let Some(b) = &opts.backup {
                    backup = Some(b.make(target)?);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(source_err) => {
                return Err(Error::Io {
                    path: target.to_path_buf(),
                    source: source_err,
                });
            }
        }
    }

    match fs::rename(source, target) {
        Ok(()) => Ok(vec![Action::Renamed {
            from: source.to_path_buf(),
            to: target.to_path_buf(),
            backup,
        }]),
        Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {
            let mut actions = move_across(source, target, &meta)?;
            if let Some(Action::Copied { backup: b, .. }) = actions.first_mut() {
                *b = backup;
            }
            Ok(actions)
        }
        Err(e) => Err(transfer(format!(
            "cannot move '{}' to '{}': {e}",
            source.display(),
            target.display()
        ))),
    }
}

/// Moves across filesystems: exact copy, verification, then removal of
/// the source. The target, if it exists, is an empty directory or a file
/// already backed up or meant to be replaced.
pub(crate) fn move_across(source: &Path, target: &Path, meta: &Metadata) -> Result<Vec<Action>> {
    if let Ok(t) = fs::symlink_metadata(target) {
        // rename(2) would replace an empty directory or a file: do the same.
        if t.is_dir() {
            fs::remove_dir(target).map_err(|e| {
                transfer(format!(
                    "cannot move '{}' to '{}': {e}",
                    source.display(),
                    target.display()
                ))
            })?;
        } else {
            fs::remove_file(target).map_err(io_err(target))?;
        }
    }
    let exact = CopyOptions {
        recursive: true,
        dereference: false,
        preserve: Preserve::ALL,
        overwrite: Overwrite::Replace,
        force: false,
        update: false,
        backup: None,
        exact: true,
        keep_markers: true,
    };
    copy::copy(source, target, &exact, &mut |_| false)?;
    if !same_tree(source, target) {
        return Err(transfer(format!(
            "the copy of '{}' at '{}' does not match it: both were kept",
            source.display(),
            target.display()
        )));
    }
    if meta.is_dir() {
        fs::remove_dir_all(source).map_err(io_err(source))?;
    } else {
        fs::remove_file(source).map_err(io_err(source))?;
    }
    Ok(vec![
        Action::Copied {
            from: source.to_path_buf(),
            to: target.to_path_buf(),
            backup: None,
        },
        Action::Removed {
            path: source.to_path_buf(),
        },
    ])
}

/// Whether two trees have the same entries, kinds, file sizes and link
/// targets (links are not followed).
pub(crate) fn same_tree(a: &Path, b: &Path) -> bool {
    let (Ok(ma), Ok(mb)) = (fs::symlink_metadata(a), fs::symlink_metadata(b)) else {
        return false;
    };
    let (ta, tb) = (ma.file_type(), mb.file_type());
    if ta.is_dir() != tb.is_dir()
        || ta.is_symlink() != tb.is_symlink()
        || ta.is_file() != tb.is_file()
    {
        return false;
    }
    if ta.is_symlink() {
        return fs::read_link(a).ok() == fs::read_link(b).ok();
    }
    if ta.is_file() {
        return ma.len() == mb.len();
    }
    if !ta.is_dir() {
        return true;
    }
    let names = |p: &Path| -> Option<Vec<std::ffi::OsString>> {
        let mut n: Vec<_> = fs::read_dir(p)
            .ok()?
            .map(|e| e.map(|e| e.file_name()))
            .collect::<io::Result<_>>()
            .ok()?;
        n.sort();
        Some(n)
    };
    match (names(a), names(b)) {
        (Some(na), Some(nb)) if na == nb => na.iter().all(|n| same_tree(&a.join(n), &b.join(n))),
        _ => false,
    }
}

fn mtime(meta: &Metadata) -> std::time::SystemTime {
    meta.modified().unwrap_or(std::time::UNIX_EPOCH)
}

fn transfer(message: String) -> Error {
    Error::Transfer { message }
}

/// Refuses, before anything moves, to bring into another root an alias
/// already used there (SPEC §5.7). Markers travel with the folder, so this
/// is the only check a move between roots needs. Checked against the
/// destination tree itself, not a cache.
pub fn check_aliases(source: &Path, target: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(source).map_err(io_err(source))?;
    // A whole root moved into another becomes a nested root: its aliases
    // stay in its own namespace.
    if !meta.is_dir() || source.join(KORGY_DIR).is_dir() {
        return Ok(());
    }
    let from = source.parent().and_then(|p| Root::discover(p, None).ok());
    let Some(to) = destination_root(target) else {
        return Ok(());
    };
    if from.as_ref().is_some_and(|f| f.path() == to.path()) {
        return Ok(());
    }
    let mut moved = Vec::new();
    collect_aliases(source, &mut moved)?;
    if moved.is_empty() {
        return Ok(());
    }
    let taken: Vec<String> = crate::index::walk(&to)?
        .folders
        .iter()
        .flat_map(|f| f.markers.aliases.iter().map(|a| slug(a.as_str())))
        .collect();
    if let Some(alias) = moved.iter().find(|a| taken.contains(&slug(a.as_str()))) {
        return Err(transfer(format!(
            "alias '@{alias}' is already used in the destination root; nothing was moved"
        )));
    }
    Ok(())
}

/// After a move, renames the moved folder's `..=` to name its new nearest
/// managed ancestor (SPEC §3.1). Its descendants keep theirs: their parent
/// keeps its identifier. Does nothing for an unmanaged folder or outside
/// every root (the markers wait, unchanged, for the folder to return).
pub fn update_parent(target: &Path) -> Result<bool> {
    if !fs::symlink_metadata(target).is_ok_and(|m| m.is_dir()) {
        return Ok(false);
    }
    if store::folder_id(target)?.is_none() {
        return Ok(false);
    }
    let Some(root) = target.parent().and_then(|p| Root::discover(p, None).ok()) else {
        return Ok(false);
    };
    let target = fs::canonicalize(target).map_err(io_err(target))?;
    match store::nearest_managed_ancestor(&root, &target)? {
        Some(parent) => store::set_parent(&target, &parent),
        None => Ok(false),
    }
}

/// Aliases of a tree's folders (not entering nested roots).
fn collect_aliases(dir: &Path, out: &mut Vec<crate::name::Name>) -> Result<()> {
    out.extend(store::read_markers(dir)?.aliases);
    for entry in fs::read_dir(dir)
        .map_err(io_err(dir))?
        .filter_map(|e| e.ok())
    {
        let path = entry.path();
        if entry.file_type().is_ok_and(|t| t.is_dir())
            && entry.file_name() != KORGY_DIR
            && !path.join(KORGY_DIR).is_dir()
        {
            collect_aliases(&path, out)?;
        }
    }
    Ok(())
}

fn destination_root(target: &Path) -> Option<Root> {
    target
        .parent()
        .and_then(|p| p.ancestors().find(|a| a.exists()))
        .and_then(|a| Root::discover(a, None).ok())
}

#[cfg(test)]
mod tests;
