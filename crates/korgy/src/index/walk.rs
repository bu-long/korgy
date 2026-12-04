//! Reading the filesystem into a [`Snapshot`] (DESIGN §7).
//!
//! The walk records directories only; it never follows symbolic links,
//! stays on the root's filesystem, skips the root's `.korgy/`, and does not
//! enter nested roots (directories with their own `.korgy/`). Metadata is
//! read separately from `.korgy/byid/`.
//!
//! The walk is sequential for now; DESIGN §7 proposes a parallel walk
//! (`jwalk`) if large trees need it.

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use crate::error::{Error, Result};
use crate::id::{self, Id};
use crate::root::{KORGY_DIR, Root};
use crate::store::{self, Metadata};

/// Everything the cache records about a root, read from the filesystem.
#[derive(Debug, Default)]
pub struct Snapshot {
    /// Every folder, parents before children; the root itself first, with
    /// an empty path.
    pub folders: Vec<Folder>,
    /// Metadata of every identifier directory in `.korgy/byid/`.
    pub metadata: Vec<(Id, Metadata)>,
    /// Nested roots, recorded as folders but not entered (root-relative).
    pub nested_roots: Vec<PathBuf>,
    /// Folders that could not be listed (root-relative).
    pub unreadable: Vec<PathBuf>,
}

/// One folder of the snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    /// Root-relative path; empty for the root.
    pub path: PathBuf,
    /// The folder's name (lossy for non-UTF-8 names).
    pub name: String,
    /// Modification time, in seconds since the Unix epoch (0 if unknown).
    pub mtime: i64,
    /// Identifiers of its valid `.=` markers (normally zero or one).
    pub markers: Vec<Id>,
    /// File names of its invalid `.=` markers.
    pub invalid_markers: Vec<OsString>,
}

/// Reads the folders and metadata of `root`.
pub fn walk(root: &Root) -> Result<Snapshot> {
    let root_meta = fs::metadata(root.path()).map_err(io_err(root.path()))?;
    let root_dev = device(&root_meta);
    let mut snap = Snapshot::default();

    // Depth-first, children sorted, so parents come before children and
    // the order is stable. Each entry: path, mtime, whether to enter it
    // (nested roots are recorded but not entered).
    let mut stack = vec![(PathBuf::new(), mtime_secs(&root_meta), true)];
    while let Some((rel, mtime, enter)) = stack.pop() {
        let abs = root.path().join(&rel);
        let name = match rel.file_name() {
            Some(n) => n.to_string_lossy().into_owned(),
            None => root
                .path()
                .file_name()
                .map_or_else(|| "/".to_owned(), |n| n.to_string_lossy().into_owned()),
        };
        let mut folder = Folder {
            path: rel.clone(),
            name,
            mtime,
            markers: Vec::new(),
            invalid_markers: Vec::new(),
        };
        if !enter {
            snap.nested_roots.push(rel);
            snap.folders.push(folder);
            continue;
        }

        let entries = match fs::read_dir(&abs) {
            Ok(entries) => entries,
            Err(source) if rel.as_os_str().is_empty() => {
                return Err(Error::Io { path: abs, source });
            }
            Err(_) => {
                snap.unreadable.push(rel);
                snap.folders.push(folder);
                continue;
            }
        };

        let mut children = Vec::new();
        for entry in entries {
            let Ok(entry) = entry else {
                snap.unreadable.push(rel.clone());
                continue;
            };
            let file_name = entry.file_name();
            match id::parse_marker(&file_name) {
                Some(Ok(id)) => folder.markers.push(id),
                Some(Err(_)) => folder.invalid_markers.push(file_name),
                None => {
                    // DirEntry::metadata does not follow symbolic links.
                    let Ok(meta) = entry.metadata() else { continue };
                    if !meta.is_dir() || device(&meta) != root_dev {
                        continue;
                    }
                    if rel.as_os_str().is_empty() && file_name == KORGY_DIR {
                        continue;
                    }
                    let nested = is_dir(&abs.join(&file_name).join(KORGY_DIR));
                    children.push((rel.join(&file_name), mtime_secs(&meta), !nested));
                }
            }
        }
        folder.markers.sort();
        folder.invalid_markers.sort();
        snap.folders.push(folder);
        children.sort();
        stack.extend(children.into_iter().rev());
    }

    snap.metadata = read_all_metadata(root)?;
    snap.nested_roots.sort();
    snap.unreadable.sort();
    snap.unreadable.dedup();
    Ok(snap)
}

/// Reads every identifier directory of `.korgy/byid/`.
fn read_all_metadata(root: &Root) -> Result<Vec<(Id, Metadata)>> {
    let byid = root.byid_dir();
    let entries = match fs::read_dir(&byid) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => return Err(Error::Io { path: byid, source }),
    };
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry.map_err(io_err(&byid))?;
        let Some(Ok(id)) = entry.file_name().to_str().map(Id::parse) else {
            continue;
        };
        if entry.file_type().map_err(io_err(&byid))?.is_dir() {
            let meta = store::read_metadata(root, &id)?;
            out.push((id, meta));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

fn is_dir(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_dir())
}

fn mtime_secs(meta: &fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}

#[cfg(unix)]
fn device(meta: &fs::Metadata) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    Some(meta.dev())
}

/// Device numbers are not available: filesystem boundaries are not detected.
#[cfg(not(unix))]
fn device(_meta: &fs::Metadata) -> Option<u64> {
    None
}

fn io_err(path: &Path) -> impl FnOnce(io::Error) -> Error + '_ {
    move |source| Error::Io {
        path: path.to_path_buf(),
        source,
    }
}
