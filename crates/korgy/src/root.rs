//! Root discovery and the `.korgy/` layout (SPEC §1.1, DESIGN §3).
//!
//! A root is a directory containing a `.korgy/` directory. `gy` finds it by
//! walking up from the current directory, as `git` finds `.git/`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};
use crate::id::Id;

/// Name of the Korgy directory at the top of a root.
pub const KORGY_DIR: &str = ".korgy";

/// Name of the metadata directory inside [`KORGY_DIR`].
pub const BYID_DIR: &str = "byid";

/// Name of the file inside [`KORGY_DIR`] holding the root's identifier.
pub const ROOT_FILE: &str = "root";

/// A Korgy root: a directory containing `.korgy/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Root {
    path: PathBuf,
}

impl Root {
    /// Finds the root containing `start`: the nearest directory, `start`
    /// included, that contains a `.korgy/` directory.
    ///
    /// `start` is resolved to its physical path first. The walk stops:
    /// - at a filesystem boundary (it never enters a different device);
    /// - after `home`, when `start` is inside `home` (so a stray `.korgy/`
    ///   above the home directory is never picked up).
    ///
    /// `home` is passed in rather than read from the environment, so callers
    /// and tests control it.
    pub fn discover(start: &Path, home: Option<&Path>) -> Result<Self> {
        let start = canonicalize(start)?;
        let home = home.and_then(|h| fs::canonicalize(h).ok());
        let ceiling = home.filter(|h| start.starts_with(h));
        let start_dev = device(&start)?;

        let mut dir = start.as_path();
        loop {
            if has_korgy_dir(dir)? {
                return Ok(Self {
                    path: dir.to_path_buf(),
                });
            }
            if ceiling.as_deref() == Some(dir) {
                break;
            }
            let Some(parent) = dir.parent() else { break };
            if device(parent)? != start_dev {
                break;
            }
            dir = parent;
        }
        Err(Error::RootNotFound { start })
    }

    /// Makes the existing directory `path` a root (`gy init`): creates
    /// `.korgy/` and writes a new root identifier to `.korgy/root`
    /// (DESIGN §3).
    ///
    /// A `.korgy/` made by hand, without `.korgy/root`, is completed. A
    /// directory that already has `.korgy/root` is refused. `path` itself is
    /// not created: `gy` writes nothing outside `.korgy/` but markers.
    pub fn init(path: &Path) -> Result<Self> {
        let path = canonicalize(path)?;
        if !fs::metadata(&path).map_err(io_err(&path))?.is_dir() {
            return Err(Error::NotADirectory { path });
        }
        let root = Self { path };
        let korgy = root.korgy_dir();
        match fs::create_dir(&korgy) {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => {
                return Err(Error::Io {
                    path: korgy,
                    source: e,
                });
            }
            _ => {}
        }
        let file = korgy.join(ROOT_FILE);
        let mut out = match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&file)
        {
            Ok(out) => out,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                return Err(Error::AlreadyRoot { path: root.path });
            }
            Err(source) => return Err(Error::Io { path: file, source }),
        };
        let id = Id::generate()?;
        if let Err(source) = io::Write::write_all(&mut out, format!("{id}\n").as_bytes()) {
            drop(out);
            let _ = fs::remove_file(&file);
            return Err(Error::Io { path: file, source });
        }
        Ok(root)
    }

    /// Reads the root identifier from `.korgy/root` (DESIGN §3). The cache
    /// is keyed by it, so moving the root keeps its cache.
    ///
    /// A `.korgy/` made by hand has none: `gy init` adds it. `gy` does not
    /// add it implicitly, because two machines doing so at once would give
    /// one synchronized root two identifiers.
    pub fn read_id(&self) -> Result<Id> {
        let file = self.korgy_dir().join(ROOT_FILE);
        let content = match fs::read_to_string(&file) {
            Ok(content) => content,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Err(Error::NoRootId {
                    path: self.path.clone(),
                });
            }
            Err(source) => return Err(Error::Io { path: file, source }),
        };
        Id::parse(content.trim_end()).map_err(|source| Error::InvalidRootId { path: file, source })
    }

    /// Opens `path` as a root, without walking up (for `--root`).
    pub fn open(path: &Path) -> Result<Self> {
        let path = canonicalize(path)?;
        if has_korgy_dir(&path)? {
            Ok(Self { path })
        } else {
            Err(Error::NotARoot { path })
        }
    }

    /// The root directory (physical, absolute path).
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// `<root>/.korgy`
    pub fn korgy_dir(&self) -> PathBuf {
        self.path.join(KORGY_DIR)
    }

    /// `<root>/.korgy/byid`
    pub fn byid_dir(&self) -> PathBuf {
        self.korgy_dir().join(BYID_DIR)
    }

    /// `<root>/.korgy/byid/<id>`: the metadata directory of a folder.
    pub fn meta_dir(&self, id: &Id) -> PathBuf {
        self.byid_dir().join(id.as_str())
    }
}

fn canonicalize(path: &Path) -> Result<PathBuf> {
    fs::canonicalize(path).map_err(io_err(path))
}

fn io_err(path: &Path) -> impl FnOnce(io::Error) -> Error + '_ {
    move |source| Error::Io {
        path: path.to_path_buf(),
        source,
    }
}

/// Whether `dir` contains a `.korgy` directory (a symlink to one counts).
fn has_korgy_dir(dir: &Path) -> Result<bool> {
    let path = dir.join(KORGY_DIR);
    match fs::metadata(&path) {
        Ok(meta) => Ok(meta.is_dir()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(source) => Err(Error::Io { path, source }),
    }
}

#[cfg(unix)]
fn device(path: &Path) -> Result<Option<u64>> {
    use std::os::unix::fs::MetadataExt;
    fs::metadata(path)
        .map(|m| Some(m.dev()))
        .map_err(|source| Error::Io {
            path: path.to_path_buf(),
            source,
        })
}

/// Device numbers are not available: filesystem boundaries are not detected.
#[cfg(not(unix))]
fn device(_path: &Path) -> Result<Option<u64>> {
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorKind;
    use tempfile::TempDir;

    /// A temporary directory with the given subdirectories created, and its
    /// physical path (on macOS, `/var` is a symlink to `/private/var`).
    fn tree(dirs: &[&str]) -> (TempDir, PathBuf) {
        let tmp = TempDir::new().unwrap();
        let base = fs::canonicalize(tmp.path()).unwrap();
        for d in dirs {
            fs::create_dir_all(base.join(d)).unwrap();
        }
        (tmp, base)
    }

    #[test]
    fn root_is_start() {
        let (_tmp, base) = tree(&["r/.korgy"]);
        let root = Root::discover(&base.join("r"), None).unwrap();
        assert_eq!(root.path(), base.join("r"));
    }

    #[test]
    fn root_is_ancestor() {
        let (_tmp, base) = tree(&["r/.korgy", "r/Clients/ACME/2026"]);
        let root = Root::discover(&base.join("r/Clients/ACME/2026"), None).unwrap();
        assert_eq!(root.path(), base.join("r"));
    }

    #[test]
    fn nearest_root_wins() {
        let (_tmp, base) = tree(&["r/.korgy", "r/inner/.korgy", "r/inner/x"]);
        let root = Root::discover(&base.join("r/inner/x"), None).unwrap();
        assert_eq!(root.path(), base.join("r/inner"));
    }

    #[test]
    fn walking_from_inside_korgy_dir_finds_its_root() {
        let (_tmp, base) = tree(&["r/.korgy/byid"]);
        let root = Root::discover(&base.join("r/.korgy/byid"), None).unwrap();
        assert_eq!(root.path(), base.join("r"));
    }

    #[test]
    fn not_found() {
        let (_tmp, base) = tree(&["a/b"]);
        // Use base as home so the walk cannot reach a real .korgy/ above it.
        let err = Root::discover(&base.join("a/b"), Some(&base)).unwrap_err();
        assert!(matches!(&err, Error::RootNotFound { start } if *start == base.join("a/b")));
        assert_eq!(err.kind(), ErrorKind::Failure);
    }

    #[test]
    fn stops_at_home() {
        // .korgy/ in home's parent is ignored from inside home...
        let (_tmp, base) = tree(&[".korgy", "home/proj"]);
        let home = base.join("home");
        let err = Root::discover(&home.join("proj"), Some(&home)).unwrap_err();
        assert!(matches!(err, Error::RootNotFound { .. }));
        // ...but found without a home ceiling.
        let root = Root::discover(&home.join("proj"), None).unwrap();
        assert_eq!(root.path(), base);
    }

    #[test]
    fn home_itself_can_be_a_root() {
        let (_tmp, base) = tree(&["home/.korgy", "home/proj"]);
        let home = base.join("home");
        let root = Root::discover(&home.join("proj"), Some(&home)).unwrap();
        assert_eq!(root.path(), home);
    }

    #[test]
    fn home_does_not_limit_starts_outside_it() {
        let (_tmp, base) = tree(&[".korgy", "home", "elsewhere/x"]);
        let home = base.join("home");
        let root = Root::discover(&base.join("elsewhere/x"), Some(&home)).unwrap();
        assert_eq!(root.path(), base);
    }

    #[test]
    fn korgy_file_is_not_a_root() {
        let (_tmp, base) = tree(&["r/x"]);
        fs::write(base.join("r/.korgy"), "").unwrap();
        let err = Root::discover(&base.join("r/x"), Some(&base)).unwrap_err();
        assert!(matches!(err, Error::RootNotFound { .. }));
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_start_uses_physical_path() {
        let (_tmp, base) = tree(&["r/.korgy", "r/real", "outside"]);
        let link = base.join("outside/link");
        std::os::unix::fs::symlink(base.join("r/real"), &link).unwrap();
        let root = Root::discover(&link, Some(&base)).unwrap();
        assert_eq!(root.path(), base.join("r"));
    }

    #[test]
    fn missing_start_is_io_error() {
        let (_tmp, base) = tree(&[]);
        let err = Root::discover(&base.join("nope"), None).unwrap_err();
        assert!(matches!(&err, Error::Io { path, .. } if *path == base.join("nope")));
        assert_eq!(err.kind(), ErrorKind::Failure);
    }

    #[test]
    fn open_root() {
        let (_tmp, base) = tree(&["r/.korgy", "r/sub"]);
        assert_eq!(Root::open(&base.join("r")).unwrap().path(), base.join("r"));
        // open does not walk up.
        let err = Root::open(&base.join("r/sub")).unwrap_err();
        assert!(matches!(&err, Error::NotARoot { path } if *path == base.join("r/sub")));
        assert_eq!(err.kind(), ErrorKind::Usage);
    }

    #[test]
    fn init_creates_korgy_dir_and_root_id() {
        let (_tmp, base) = tree(&["r"]);
        let root = Root::init(&base.join("r")).unwrap();
        assert_eq!(root.path(), base.join("r"));
        let content = fs::read_to_string(base.join("r/.korgy/root")).unwrap();
        let id = content.strip_suffix('\n').unwrap();
        assert!(Id::parse(id).is_ok(), "{content:?}");
        assert_eq!(Root::open(&base.join("r")).unwrap(), root);
    }

    #[test]
    fn read_id() {
        let (_tmp, base) = tree(&["r", "hand/.korgy", "bad/.korgy"]);
        let root = Root::init(&base.join("r")).unwrap();
        let content = fs::read_to_string(base.join("r/.korgy/root")).unwrap();
        assert_eq!(root.read_id().unwrap().to_string(), content.trim_end());

        let err = Root::open(&base.join("hand"))
            .unwrap()
            .read_id()
            .unwrap_err();
        assert!(matches!(err, Error::NoRootId { .. }));
        assert!(err.to_string().contains("gy init"), "{err}");

        fs::write(base.join("bad/.korgy/root"), "NOT AN ID\n").unwrap();
        let err = Root::open(&base.join("bad"))
            .unwrap()
            .read_id()
            .unwrap_err();
        assert!(matches!(err, Error::InvalidRootId { .. }));
    }

    #[test]
    fn init_completes_a_hand_made_korgy_dir() {
        let (_tmp, base) = tree(&["r/.korgy/byid"]);
        Root::init(&base.join("r")).unwrap();
        assert!(base.join("r/.korgy/root").is_file());
        assert!(base.join("r/.korgy/byid").is_dir());
    }

    #[test]
    fn init_refuses_an_existing_root() {
        let (_tmp, base) = tree(&["r"]);
        Root::init(&base.join("r")).unwrap();
        let before = fs::read(base.join("r/.korgy/root")).unwrap();
        let err = Root::init(&base.join("r")).unwrap_err();
        assert!(matches!(&err, Error::AlreadyRoot { path } if *path == base.join("r")));
        assert_eq!(err.kind(), ErrorKind::Conflict);
        assert_eq!(fs::read(base.join("r/.korgy/root")).unwrap(), before);
    }

    #[test]
    fn init_does_not_create_the_directory() {
        let (_tmp, base) = tree(&[]);
        let err = Root::init(&base.join("new")).unwrap_err();
        assert!(matches!(err, Error::Io { .. }));
        assert!(!base.join("new").exists());
    }

    #[test]
    fn init_refuses_a_file() {
        let (_tmp, base) = tree(&[]);
        fs::write(base.join("f"), "").unwrap();
        let err = Root::init(&base.join("f")).unwrap_err();
        assert!(matches!(err, Error::NotADirectory { .. }));
    }

    #[test]
    fn layout() {
        let (_tmp, base) = tree(&["r/.korgy"]);
        let root = Root::open(&base.join("r")).unwrap();
        let id = Id::parse("k3f9x2m7q8ab").unwrap();
        assert_eq!(root.korgy_dir(), base.join("r/.korgy"));
        assert_eq!(root.byid_dir(), base.join("r/.korgy/byid"));
        assert_eq!(root.meta_dir(&id), base.join("r/.korgy/byid/k3f9x2m7q8ab"));
    }

    #[test]
    fn error_messages() {
        let err = Error::RootNotFound {
            start: PathBuf::from("/a/b"),
        };
        assert_eq!(
            err.to_string(),
            "no Korgy root found from /a/b: no .korgy/ directory there or in its parents (create one with `gy init`)"
        );
        let err = Error::NotARoot {
            path: PathBuf::from("/a"),
        };
        assert_eq!(
            err.to_string(),
            "/a is not a Korgy root: it has no .korgy/ directory"
        );
    }
}
