//! `gy mv` (SPEC §5.7, DESIGN §9).
//!
//! - Within a filesystem: `rename(2)`. Identity markers move with the
//!   folders, so their metadata needs nothing.
//! - Across filesystems: an exact copy (markers and all, every attribute
//!   preserved), then a comparison of the two trees, and only then the
//!   source is deleted. If the comparison fails, both are kept. The delete
//!   uses `std::fs::remove_dir_all`, which works relative to directory
//!   descriptors and never follows a symbolic link swapped in meanwhile.
//! - Between roots: [`plan_meta_move`] checks the destination root *before*
//!   anything moves (alias conflicts, identifier collisions);
//!   [`apply_meta_move`] then moves each folder's `.korgy/byid/<id>/`.

use std::fs::{self, Metadata};
use std::io;
use std::path::Path;

use crate::error::{Error, Result};
use crate::fsops::copy::{self, Action, CopyOptions, Preserve, Skip};
use crate::fsops::transfer::{Backup, Overwrite, inside, io_err, same_file};
use crate::id::Id;
use crate::root::{KORGY_DIR, Root};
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

/// Metadata to carry from one root to another.
#[derive(Debug)]
pub struct MetaMove {
    pub from: Root,
    /// `None`: the folders leave every root; their metadata stays behind.
    pub to: Option<Root>,
    pub ids: Vec<Id>,
}

/// Plans the metadata side of moving `source` to `target` (SPEC §5.7).
/// Returns `None` when nothing is needed: same root, no source root, no
/// metadata in the tree, or a whole root being moved (its metadata is
/// inside it).
///
/// Refuses, before anything moves, an alias already used in the
/// destination root or an identifier already present there.
pub fn plan_meta_move(source: &Path, target: &Path) -> Result<Option<MetaMove>> {
    let meta = fs::symlink_metadata(source).map_err(io_err(source))?;
    if !meta.is_dir() || source.join(KORGY_DIR).is_dir() {
        return Ok(None);
    }
    let Some(from) = source.parent().and_then(|p| Root::discover(p, None).ok()) else {
        return Ok(None);
    };
    let to = target
        .parent()
        .and_then(|p| p.ancestors().find(|a| a.exists()))
        .and_then(|a| Root::discover(a, None).ok());
    if to.as_ref().is_some_and(|t| t.path() == from.path()) {
        return Ok(None);
    }
    let mut ids = Vec::new();
    collect_ids(source, &mut ids)?;
    // Only identifiers with a metadata directory need anything.
    ids.retain(|id| from.meta_dir(id).is_dir());
    if ids.is_empty() {
        return Ok(None);
    }
    if let Some(dest) = &to {
        for id in &ids {
            if dest.meta_dir(id).exists() {
                return Err(transfer(format!(
                    "identifier {id} already exists in the destination root; nothing was moved"
                )));
            }
            for alias in store::read_metadata(&from, id)?.aliases {
                if !store::alias_owners(dest, &alias)?.is_empty() {
                    return Err(transfer(format!(
                        "alias '@{alias}' is already used in the destination root; nothing was moved"
                    )));
                }
            }
        }
    }
    Ok(Some(MetaMove { from, to, ids }))
}

/// Moves each identifier's metadata directory into the destination root
/// (after the data moved). Leaving every root, it stays where it is.
pub fn apply_meta_move(mm: &MetaMove) -> Result<()> {
    let Some(to) = &mm.to else {
        return Ok(());
    };
    let byid = to.byid_dir();
    fs::create_dir_all(&byid).map_err(io_err(&byid))?;
    for id in &mm.ids {
        let (src, dst) = (mm.from.meta_dir(id), to.meta_dir(id));
        match fs::rename(&src, &dst) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {
                let meta = fs::symlink_metadata(&src).map_err(io_err(&src))?;
                move_across(&src, &dst, &meta)?;
            }
            Err(source) => return Err(Error::Io { path: src, source }),
        }
    }
    Ok(())
}

/// Identifiers of the folders of a tree (not entering nested roots).
fn collect_ids(dir: &Path, out: &mut Vec<Id>) -> Result<()> {
    if let Ok(Some(id)) = store::folder_id(dir) {
        out.push(id);
    }
    for entry in fs::read_dir(dir)
        .map_err(io_err(dir))?
        .filter_map(|e| e.ok())
    {
        let path = entry.path();
        if entry.file_type().is_ok_and(|t| t.is_dir())
            && entry.file_name() != KORGY_DIR
            && !path.join(KORGY_DIR).is_dir()
        {
            collect_ids(&path, out)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
