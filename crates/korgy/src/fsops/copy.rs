//! `gy cp` (SPEC §5.7, DESIGN §9): a documented subset of GNU `cp`, plus
//! Korgy's metadata rules.
//!
//! Data first, metadata second:
//! - the copy never contains `.=` markers (they would duplicate
//!   identifiers) nor a root's `.korgy/` (it would clone the root);
//! - [`plan_metadata`] runs *before* copying, so alias conflicts fail
//!   early; [`apply_metadata`] runs after, giving each copied folder that
//!   had metadata a new identifier in the destination root, with its tags
//!   and, on request, its aliases with a suffix.
//!
//! Inside the copied tree symbolic links are never followed: they are
//! copied as links.

use std::fs::{self, Metadata};
use std::io;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};
use crate::fsops::transfer::{Backup, Overwrite, inside, io_err, same_file};
use crate::id::{self, Id};
use crate::name::Name;
use crate::root::{KORGY_DIR, Root};
use crate::store::{self, Attr, Plan};

/// Suffix added to aliases copied with `--copy-aliases`.
pub const ALIAS_COPY_SUFFIX: &str = "-copy";

/// What `-p`/`--preserve` keeps.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Preserve {
    pub mode: bool,
    /// Owner and group, where permitted (silently skipped otherwise, as
    /// GNU cp does for non-root users).
    pub ownership: bool,
    pub timestamps: bool,
}

impl Preserve {
    pub const ALL: Self = Self {
        mode: true,
        ownership: true,
        timestamps: true,
    };
}

#[derive(Debug, Clone, Default)]
pub struct CopyOptions {
    /// `-r`/`-R`: copy directories.
    pub recursive: bool,
    /// Follow a source that is itself a symbolic link (GNU's default
    /// without `-R`/`-a`); links inside a tree are always copied as links.
    pub dereference: bool,
    pub preserve: Preserve,
    pub overwrite: Overwrite,
    /// `-f`: remove a target that cannot be opened, and retry.
    pub force: bool,
    /// `-u`: skip targets at least as new as their source.
    pub update: bool,
    pub backup: Option<Backup>,
    /// Copy everything, markers and `.korgy/` included (for `gy mv`
    /// across filesystems, where the copy replaces the original).
    pub exact: bool,
}

/// One thing `cp` did, for `-v`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Copied {
        from: PathBuf,
        to: PathBuf,
        /// Where the replaced target was backed up.
        backup: Option<PathBuf>,
    },
    Skipped {
        to: PathBuf,
        reason: Skip,
    },
    /// `gy mv`: renamed in place.
    Renamed {
        from: PathBuf,
        to: PathBuf,
        backup: Option<PathBuf>,
    },
    /// `gy mv` across filesystems: the original removed after its copy
    /// was verified.
    Removed {
        path: PathBuf,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skip {
    /// `-n`: the target exists.
    Exists,
    /// `-u`: the target is not older than the source.
    NotNewer,
    /// `-i`: the user said no.
    Declined,
}

/// Copies `source` to `target`. `ask` answers `-i` for a target.
pub fn copy(
    source: &Path,
    target: &Path,
    opts: &CopyOptions,
    ask: &mut dyn FnMut(&Path) -> bool,
) -> Result<Vec<Action>> {
    let meta = if opts.dereference {
        fs::metadata(source)
    } else {
        fs::symlink_metadata(source)
    }
    .map_err(io_err(source))?;
    if meta.is_dir() {
        if !opts.recursive {
            return Err(transfer(format!(
                "-r not specified; omitting directory '{}'",
                source.display()
            )));
        }
        if inside(source, target) {
            return Err(transfer(format!(
                "cannot copy a directory, '{}', into itself, '{}'",
                source.display(),
                target.display()
            )));
        }
    }
    let mut copier = Copier {
        opts,
        ask,
        actions: Vec::new(),
    };
    copier.entry(source, target, &meta)?;
    Ok(copier.actions)
}

struct Copier<'a> {
    opts: &'a CopyOptions,
    ask: &'a mut dyn FnMut(&Path) -> bool,
    actions: Vec<Action>,
}

impl Copier<'_> {
    fn entry(&mut self, src: &Path, dst: &Path, meta: &Metadata) -> Result<()> {
        let ft = meta.file_type();
        if ft.is_dir() {
            self.dir(src, dst, meta)
        } else if ft.is_symlink() {
            self.link(src, dst, meta)
        } else if ft.is_file() {
            self.file(src, dst, meta)
        } else if is_fifo(meta) {
            self.fifo(src, dst, meta)
        } else {
            Err(transfer(format!(
                "cannot copy special file '{}'",
                src.display()
            )))
        }
    }

    fn dir(&mut self, src: &Path, dst: &Path, meta: &Metadata) -> Result<()> {
        match fs::symlink_metadata(dst) {
            // Copying into an existing directory merges, as GNU cp -r.
            Ok(m) if m.is_dir() => {}
            Ok(_) => {
                return Err(transfer(format!(
                    "cannot overwrite non-directory '{}' with directory '{}'",
                    dst.display(),
                    src.display()
                )));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                fs::create_dir(dst).map_err(io_err(dst))?;
            }
            Err(source) => {
                return Err(Error::Io {
                    path: dst.to_path_buf(),
                    source,
                });
            }
        }
        self.actions.push(Action::Copied {
            from: src.to_path_buf(),
            to: dst.to_path_buf(),
            backup: None,
        });
        let mut children: Vec<_> = fs::read_dir(src)
            .map_err(io_err(src))?
            .collect::<io::Result<_>>()
            .map_err(io_err(src))?;
        children.sort_by_key(fs::DirEntry::file_name);
        for child in children {
            let name = child.file_name();
            // Korgy's own files: never copied (see the module doc).
            if !self.opts.exact && (id::parse_marker(&name).is_some() || name == KORGY_DIR) {
                continue;
            }
            let child_meta = fs::symlink_metadata(child.path()).map_err(io_err(&child.path()))?;
            self.entry(&child.path(), &dst.join(&name), &child_meta)?;
        }
        // After the children, so their copies do not change it again.
        preserve(dst, meta, self.opts.preserve, false)
    }

    /// Handles an existing target. Returns `Ok(None)` to skip, or the
    /// backup made (if any) to go ahead.
    fn existing(
        &mut self,
        src: &Path,
        dst: &Path,
        meta: &Metadata,
    ) -> Result<Option<Option<PathBuf>>> {
        let dst_meta = match fs::symlink_metadata(dst) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Some(None)),
            Err(source) => {
                return Err(Error::Io {
                    path: dst.to_path_buf(),
                    source,
                });
            }
        };
        if dst_meta.is_dir() {
            return Err(transfer(format!(
                "cannot overwrite directory '{}' with non-directory",
                dst.display()
            )));
        }
        if same_file(src, dst) {
            return Err(transfer(format!(
                "'{}' and '{}' are the same file",
                src.display(),
                dst.display()
            )));
        }
        let skip = |reason| Action::Skipped {
            to: dst.to_path_buf(),
            reason,
        };
        if self.opts.update && mtime(&dst_meta) >= mtime(meta) {
            self.actions.push(skip(Skip::NotNewer));
            return Ok(None);
        }
        match self.opts.overwrite {
            Overwrite::Never => {
                self.actions.push(skip(Skip::Exists));
                return Ok(None);
            }
            Overwrite::Ask if !(self.ask)(dst) => {
                self.actions.push(skip(Skip::Declined));
                return Ok(None);
            }
            _ => {}
        }
        let backup = match &self.opts.backup {
            Some(b) => Some(b.make(dst)?),
            None => None,
        };
        Ok(Some(backup))
    }

    fn file(&mut self, src: &Path, dst: &Path, meta: &Metadata) -> Result<()> {
        let Some(backup) = self.existing(src, dst, meta)? else {
            return Ok(());
        };
        if let Err(e) = fs::copy(src, dst) {
            // -f: a target that cannot be opened is removed, then retried.
            if self.opts.force && backup.is_none() && e.kind() == io::ErrorKind::PermissionDenied {
                fs::remove_file(dst).map_err(io_err(dst))?;
                fs::copy(src, dst).map_err(io_err(dst))?;
            } else {
                return Err(Error::Io {
                    path: dst.to_path_buf(),
                    source: e,
                });
            }
        }
        self.actions.push(Action::Copied {
            from: src.to_path_buf(),
            to: dst.to_path_buf(),
            backup,
        });
        // std::fs::copy clones files on macOS (clonefile), which keeps
        // their times; GNU cp gives copies new times unless -p.
        if !self.opts.preserve.timestamps {
            touch_now(dst)?;
        }
        preserve(dst, meta, self.opts.preserve, false)
    }

    fn link(&mut self, src: &Path, dst: &Path, meta: &Metadata) -> Result<()> {
        let Some(backup) = self.existing(src, dst, meta)? else {
            return Ok(());
        };
        if backup.is_none() && fs::symlink_metadata(dst).is_ok() {
            fs::remove_file(dst).map_err(io_err(dst))?;
        }
        let points_to = fs::read_link(src).map_err(io_err(src))?;
        symlink(&points_to, dst)?;
        self.actions.push(Action::Copied {
            from: src.to_path_buf(),
            to: dst.to_path_buf(),
            backup,
        });
        preserve(dst, meta, self.opts.preserve, true)
    }

    fn fifo(&mut self, src: &Path, dst: &Path, meta: &Metadata) -> Result<()> {
        let Some(backup) = self.existing(src, dst, meta)? else {
            return Ok(());
        };
        if backup.is_none() && fs::symlink_metadata(dst).is_ok() {
            fs::remove_file(dst).map_err(io_err(dst))?;
        }
        mkfifo(dst, meta)?;
        self.actions.push(Action::Copied {
            from: src.to_path_buf(),
            to: dst.to_path_buf(),
            backup,
        });
        preserve(dst, meta, self.opts.preserve, false)
    }
}

/// Applies `-p`: owner and group first (they can clear setuid bits), then
/// times, then mode.
fn preserve(dst: &Path, meta: &Metadata, p: Preserve, is_link: bool) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if p.ownership {
            // Changing ownership needs privileges; like GNU cp for a
            // non-root user, failure is not an error.
            let _ = std::os::unix::fs::lchown(dst, Some(meta.uid()), Some(meta.gid()));
        }
        if p.timestamps {
            use nix::sys::stat::{UtimensatFlags, utimensat};
            use nix::sys::time::TimeSpec;
            let spec = |secs: i64, nsecs: i64| TimeSpec::new(secs, nsecs);
            let flag = if is_link {
                UtimensatFlags::NoFollowSymlink
            } else {
                UtimensatFlags::FollowSymlink
            };
            utimensat(
                nix::fcntl::AT_FDCWD,
                dst,
                &spec(meta.atime(), meta.atime_nsec()),
                &spec(meta.mtime(), meta.mtime_nsec()),
                flag,
            )
            .map_err(|errno| Error::Io {
                path: dst.to_path_buf(),
                source: io::Error::from(errno),
            })?;
        }
    }
    if p.mode && !is_link {
        fs::set_permissions(dst, meta.permissions()).map_err(io_err(dst))?;
    }
    Ok(())
}

/// Sets a file's access and modification times to now (without opening
/// it, so unreadable files work too).
#[cfg(unix)]
fn touch_now(dst: &Path) -> Result<()> {
    use nix::sys::stat::{UtimensatFlags, utimensat};
    use nix::sys::time::TimeSpec;
    utimensat(
        nix::fcntl::AT_FDCWD,
        dst,
        &TimeSpec::UTIME_NOW,
        &TimeSpec::UTIME_NOW,
        UtimensatFlags::FollowSymlink,
    )
    .map_err(|errno| Error::Io {
        path: dst.to_path_buf(),
        source: io::Error::from(errno),
    })
}

#[cfg(not(unix))]
fn touch_now(_dst: &Path) -> Result<()> {
    Ok(())
}

fn mtime(meta: &Metadata) -> std::time::SystemTime {
    meta.modified().unwrap_or(std::time::UNIX_EPOCH)
}

#[cfg(unix)]
fn is_fifo(meta: &Metadata) -> bool {
    use std::os::unix::fs::FileTypeExt;
    meta.file_type().is_fifo()
}

#[cfg(not(unix))]
fn is_fifo(_meta: &Metadata) -> bool {
    false
}

#[cfg(unix)]
fn symlink(points_to: &Path, dst: &Path) -> Result<()> {
    std::os::unix::fs::symlink(points_to, dst).map_err(io_err(dst))
}

#[cfg(not(unix))]
fn symlink(_points_to: &Path, dst: &Path) -> Result<()> {
    Err(transfer(format!(
        "cannot create symbolic link '{}'",
        dst.display()
    )))
}

#[cfg(unix)]
fn mkfifo(dst: &Path, meta: &Metadata) -> Result<()> {
    use nix::sys::stat::Mode;
    use std::os::unix::fs::PermissionsExt;
    let mode = Mode::from_bits_truncate(meta.permissions().mode() as nix::libc::mode_t);
    nix::unistd::mkfifo(dst, mode).map_err(|errno| Error::Io {
        path: dst.to_path_buf(),
        source: io::Error::from(errno),
    })
}

#[cfg(not(unix))]
fn mkfifo(dst: &Path, _meta: &Metadata) -> Result<()> {
    Err(transfer(format!("cannot create fifo '{}'", dst.display())))
}

fn transfer(message: String) -> Error {
    Error::Transfer { message }
}

/// The metadata to give copied folders, worked out before copying.
#[derive(Debug, Default)]
pub struct MetaPlan {
    pub folders: Vec<PlannedFolder>,
    /// Copied folders that have metadata but land outside every root: their
    /// metadata cannot follow them.
    pub outside: Vec<PathBuf>,
}

#[derive(Debug)]
pub struct PlannedFolder {
    /// The copy, where it will be.
    pub target: PathBuf,
    pub root: Root,
    pub add: Vec<Attr>,
}

/// Plans the metadata of the copy of `source` at `target` (SPEC §5.7):
/// tags are copied; aliases only with `copy_aliases`, suffixed with
/// [`ALIAS_COPY_SUFFIX`], and refused if that alias is already used in the
/// destination root.
pub fn plan_metadata(
    source: &Path,
    target: &Path,
    opts: &CopyOptions,
    copy_aliases: bool,
) -> Result<MetaPlan> {
    let mut plan = MetaPlan::default();
    let meta = if opts.dereference {
        fs::metadata(source)
    } else {
        fs::symlink_metadata(source)
    };
    if !meta.is_ok_and(|m| m.is_dir()) || !opts.recursive {
        return Ok(plan);
    }
    let dest_root = nearest_existing(target).and_then(|a| Root::discover(&a, None).ok());
    let mut folders = Vec::new();
    collect_ids(source, target, &mut folders)?;
    for (src_dir, dst_dir, id) in folders {
        // Metadata lives in the source folder's root.
        let Ok(src_root) = Root::discover(&src_dir, None) else {
            continue;
        };
        let meta = store::read_metadata(&src_root, &id)?;
        if meta.tags.is_empty() && (meta.aliases.is_empty() || !copy_aliases) {
            continue;
        }
        let Some(root) = &dest_root else {
            plan.outside.push(dst_dir);
            continue;
        };
        let mut add: Vec<Attr> = meta.tags.into_iter().map(Attr::tag).collect();
        if copy_aliases {
            for alias in meta.aliases {
                let copied = Name::new(&format!("{alias}{ALIAS_COPY_SUFFIX}"))?;
                let owners = store::alias_owners(root, &copied)?;
                let planned = plan.folders.iter().flat_map(|f| &f.add).any(|a| {
                    a.kind == store::AttrKind::Alias
                        && crate::slug::slug(a.name.as_str()) == crate::slug::slug(copied.as_str())
                });
                if !owners.is_empty() || planned {
                    return Err(transfer(format!(
                        "alias '@{copied}' (copy of '@{alias}') is already used in the destination root; nothing was copied"
                    )));
                }
                add.push(Attr::alias(copied));
            }
        }
        plan.folders.push(PlannedFolder {
            target: dst_dir,
            root: root.clone(),
            add,
        });
    }
    Ok(plan)
}

/// A folder given metadata by [`apply_metadata`].
#[derive(Debug)]
pub struct Assigned {
    pub root: Root,
    pub plan: Plan,
    pub added: Vec<Attr>,
}

/// Gives each planned copy its new identifier and metadata.
pub fn apply_metadata(plan: MetaPlan) -> Result<Vec<Assigned>> {
    let mut assigned = Vec::new();
    for f in plan.folders {
        // The copy may not exist if it was skipped (-n, -i, -u).
        if !f.target.is_dir() {
            continue;
        }
        let p = store::plan(&f.root, &f.target, &f.add, &[])?;
        store::apply(&f.root, &p)?;
        assigned.push(Assigned {
            root: f.root,
            plan: p,
            added: f.add,
        });
    }
    Ok(assigned)
}

/// `(source folder, its copy, identifier)` for every folder of the tree
/// that has a valid marker. Links are not followed; `.korgy/` is skipped.
fn collect_ids(src: &Path, dst: &Path, out: &mut Vec<(PathBuf, PathBuf, Id)>) -> Result<()> {
    if let Ok(Some(id)) = store::folder_id(src) {
        out.push((src.to_path_buf(), dst.to_path_buf(), id));
    }
    let mut children: Vec<_> = fs::read_dir(src)
        .map_err(io_err(src))?
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()) && e.file_name() != KORGY_DIR)
        .collect();
    children.sort_by_key(fs::DirEntry::file_name);
    for c in children {
        collect_ids(&c.path(), &dst.join(c.file_name()), out)?;
    }
    Ok(())
}

/// The nearest existing ancestor of `path` (itself included).
fn nearest_existing(path: &Path) -> Option<PathBuf> {
    path.ancestors().find(|a| a.exists()).map(Path::to_path_buf)
}

#[cfg(test)]
mod tests;
