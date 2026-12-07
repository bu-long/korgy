//! The log of actions that delete metadata (DESIGN §4.1).
//!
//! Entries live in the root, under `.korgy/log/`, so they travel with it
//! and every machine sees them. Each entry is its own file, named
//! `<UTC time>-<random>.json`: names sort chronologically, and machines
//! writing at the same time never touch the same file, so synchronization
//! never conflicts (like attribute files, SPEC §3.2).

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::id::Id;
use crate::root::Root;
use crate::time::{utc_compact, utc_rfc3339};

/// Name of the log directory inside `.korgy/`.
pub const LOG_DIR: &str = "log";

/// One logged action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// When, as `YYYY-MM-DDTHH:MM:SSZ`.
    pub time: String,
    pub action: Action,
    /// The identifier whose metadata was affected.
    pub id: String,
    /// File names removed from `.korgy/byid/<id>/`.
    pub removed: Vec<String>,
}

/// What was done.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    /// `gy scan --prune` removed orphaned metadata.
    Prune,
}

impl Entry {
    /// An entry for `action` on `id`, dated `secs` (Unix seconds).
    pub fn new(action: Action, id: &Id, removed: Vec<String>, secs: i64) -> Self {
        Self {
            time: utc_rfc3339(secs),
            action,
            id: id.to_string(),
            removed,
        }
    }
}

/// Writes `entry` to a new file in `.korgy/log/` and returns its path.
pub fn record(root: &Root, entry: &Entry, secs: i64) -> Result<PathBuf> {
    let dir = root.korgy_dir().join(LOG_DIR);
    fs::create_dir_all(&dir).map_err(io_err(&dir))?;
    let mut json = serde_json::to_vec(entry).map_err(|e| Error::Io {
        path: dir.clone(),
        source: io::Error::other(e),
    })?;
    json.push(b'\n');
    // A random suffix keeps names unique across machines; retry on the
    // practically impossible collision.
    for _ in 0..8 {
        let path = dir.join(format!("{}-{}.json", utc_compact(secs), Id::generate()?));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                file.write_all(&json).map_err(io_err(&path))?;
                return Ok(path);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(source) => return Err(Error::Io { path, source }),
        }
    }
    Err(Error::NoFreeId)
}

/// Reads every entry, oldest first. Files that are not valid entries are
/// skipped: the log is informative and must not block anything.
pub fn read_all(root: &Root) -> Result<Vec<Entry>> {
    let dir = root.korgy_dir().join(LOG_DIR);
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => return Err(Error::Io { path: dir, source }),
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    files.sort();
    Ok(files
        .iter()
        .filter_map(|p| serde_json::from_slice(&fs::read(p).ok()?).ok())
        .collect())
}

fn io_err(path: &Path) -> impl FnOnce(io::Error) -> Error + '_ {
    move |source| Error::Io {
        path: path.to_path_buf(),
        source,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn record_and_read_back() {
        let tmp = TempDir::new().unwrap();
        let root = Root::init(tmp.path()).unwrap();
        let id = Id::parse("k3f9x2m7q8ab").unwrap();
        let secs = 1_764_806_400 + 3_723;
        let entry = Entry::new(
            Action::Prune,
            &id,
            vec!["@acme".into(), "#client".into()],
            secs,
        );

        let path = record(&root, &entry, secs).unwrap();
        let name = path.file_name().unwrap().to_str().unwrap();
        assert!(
            name.starts_with("20251204T010203Z-") && name.ends_with(".json"),
            "{name}"
        );
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "{\"time\":\"2025-12-04T01:02:03Z\",\"action\":\"prune\",\"id\":\"k3f9x2m7q8ab\",\"removed\":[\"@acme\",\"#client\"]}\n"
        );

        // Same second, same entry: a second file, never an overwrite.
        let second = record(&root, &entry, secs).unwrap();
        assert_ne!(path, second);
        let older = Entry::new(Action::Prune, &id, vec![], secs - 60);
        record(&root, &older, secs - 60).unwrap();
        fs::write(root.korgy_dir().join(LOG_DIR).join("junk.json"), "not json").unwrap();

        let all = read_all(&root).unwrap();
        assert_eq!(all, [older, entry.clone(), entry]);
    }

    #[test]
    fn empty_log() {
        let tmp = TempDir::new().unwrap();
        let root = Root::init(tmp.path()).unwrap();
        assert!(read_all(&root).unwrap().is_empty());
    }
}
