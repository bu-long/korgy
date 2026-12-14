//! Reading the filesystem into a [`Snapshot`] (DESIGN §7).
//!
//! The walk records directories only; it never follows symbolic links,
//! stays on the root's filesystem, skips the root's `.korgy/`, and does not
//! enter nested roots (directories with their own `.korgy/`). Each folder's
//! markers come with its own listing: there is nothing else to read.
//!
//! The walk is sequential for now; DESIGN §7 proposes a parallel walk
//! (`jwalk`) if large trees need it.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use crate::error::{Error, Result};
use crate::root::{KORGY_DIR, Root};
use crate::store::Markers;

/// Everything the cache records about a root, read from the filesystem.
#[derive(Debug, Default)]
pub struct Snapshot {
    /// Every folder, parents before children; the root itself first, with
    /// an empty path.
    pub folders: Vec<Folder>,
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
    /// Its markers (identity, parent, aliases, tags).
    pub markers: Markers,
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
            markers: Markers::default(),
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
            // DirEntry::metadata does not follow symbolic links.
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_file() {
                // The folder's markers come with the same listing.
                folder.markers.add_entry(&file_name, true);
                continue;
            }
            if !meta.is_dir() || device(&meta) != root_dev {
                continue;
            }
            if rel.as_os_str().is_empty() && file_name == KORGY_DIR {
                continue;
            }
            let nested = is_dir(&abs.join(&file_name).join(KORGY_DIR));
            children.push((rel.join(&file_name), mtime_secs(&meta), !nested));
        }
        folder.markers.finish();
        snap.folders.push(folder);
        children.sort();
        stack.extend(children.into_iter().rev());
    }

    snap.nested_roots.sort();
    snap.unreadable.sort();
    snap.unreadable.dedup();
    Ok(snap)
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
