//! Directory listings for `gy ls` (SPEC §5.7): entries with their file
//! metadata and, for folders inside a root, their Korgy metadata.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use crate::error::{Error, Result};
use crate::id::Id;
use crate::name::Name;
use crate::slug::{fold, nfc, slug};
use crate::store;

/// What a directory entry is (from `lstat`: links are not followed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Dir,
    File,
    Symlink,
    Fifo,
    Socket,
    BlockDevice,
    CharDevice,
}

/// One listed entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The name to show: the file name, or the path as given for
    /// command-line arguments, `.` and `..`.
    pub name: OsString,
    pub path: PathBuf,
    pub kind: Kind,
    pub size: u64,
    /// Seconds since the Unix epoch.
    pub mtime: i64,
    /// Permission bits and setuid/setgid/sticky (`st_mode & 0o7777`).
    pub mode: u32,
    pub nlink: u64,
    pub uid: u32,
    pub gid: u32,
    /// Allocated size in 512-byte blocks.
    pub blocks: u64,
    /// Owner and group names, once looked up with [`Names`]; `None` if
    /// not looked up or unknown (then shown as numbers).
    pub owner: Option<String>,
    pub group: Option<String>,
    /// Where a symbolic link points.
    pub target: Option<PathBuf>,
    /// Korgy metadata of a folder inside a root, when asked for.
    pub id: Option<Id>,
    pub aliases: Vec<String>,
    /// In lower case (SPEC §3.2).
    pub tags: Vec<String>,
}

impl Entry {
    /// Reads `path` without following a final symbolic link. `name` is what
    /// to display.
    pub fn read(path: &Path, name: OsString) -> Result<Self> {
        let meta = fs::symlink_metadata(path).map_err(|source| Error::Io {
            path: path.to_path_buf(),
            source,
        })?;
        let ft = meta.file_type();
        let kind = kind(&ft);
        let target = ft.is_symlink().then(|| fs::read_link(path).ok()).flatten();
        let (mode, nlink, uid, gid, blocks) = unix_fields(&meta);
        Ok(Self {
            name,
            path: path.to_path_buf(),
            kind,
            size: meta.len(),
            mtime: meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .and_then(|d| i64::try_from(d.as_secs()).ok())
                .unwrap_or(0),
            mode,
            nlink,
            uid,
            gid,
            blocks,
            owner: None,
            group: None,
            target,
            id: None,
            aliases: Vec::new(),
            tags: Vec::new(),
        })
    }

    /// Whether the name starts with `.` (hidden, as for `ls`).
    pub fn is_hidden(&self) -> bool {
        self.name.as_encoded_bytes().starts_with(b".")
    }

    /// Whether any execute bit is set.
    pub fn is_executable(&self) -> bool {
        self.mode & 0o111 != 0
    }

    /// Fills the Korgy metadata of a folder from its own markers. They
    /// travel with the folder, so this needs no root. Broken markers
    /// (several `.=`) leave the identifier empty: `gy ls` shows what it
    /// can, and `gy describe` explains problems.
    pub fn load_meta(&mut self) {
        if self.kind != Kind::Dir {
            return;
        }
        let Ok(m) = store::read_markers(&self.path) else {
            return;
        };
        self.aliases = m.aliases.iter().map(ToString::to_string).collect();
        self.tags = m.tags.iter().map(|t| t.as_str().to_lowercase()).collect();
        self.id = m.id().cloned();
    }

    /// Whether the folder carries every tag of `tags` itself (slug
    /// equality, as `gy get folder -t`).
    pub fn has_tags(&self, tags: &[Name]) -> bool {
        tags.iter().all(|t| {
            let wanted = slug(t.as_str());
            !wanted.is_empty() && self.tags.iter().any(|have| slug(have) == wanted)
        })
    }
}

/// Owner and group names (`ls -l`), each id looked up once: a listing
/// of a thousand files of one user asks the system once.
#[derive(Debug, Default)]
pub struct Names {
    users: HashMap<u32, Option<String>>,
    groups: HashMap<u32, Option<String>>,
}

impl Names {
    /// Fills `owner` and `group` of each entry.
    pub fn fill(&mut self, entries: &mut [Entry]) {
        for e in entries {
            e.owner = self.user(e.uid);
            e.group = self.group(e.gid);
        }
    }

    /// The user name of `uid`, if the system knows it.
    pub fn user(&mut self, uid: u32) -> Option<String> {
        self.users
            .entry(uid)
            .or_insert_with(|| user_name(uid))
            .clone()
    }

    /// The group name of `gid`, if the system knows it.
    pub fn group(&mut self, gid: u32) -> Option<String> {
        self.groups
            .entry(gid)
            .or_insert_with(|| group_name(gid))
            .clone()
    }
}

/// Through the system's user database (`getpwuid_r`: local accounts,
/// Directory Services on macOS, LDAP…), not `/etc/passwd`.
#[cfg(unix)]
fn user_name(uid: u32) -> Option<String> {
    use nix::unistd::{Uid, User};
    User::from_uid(Uid::from_raw(uid))
        .ok()
        .flatten()
        .map(|u| u.name)
}

#[cfg(unix)]
fn group_name(gid: u32) -> Option<String> {
    use nix::unistd::{Gid, Group};
    Group::from_gid(Gid::from_raw(gid))
        .ok()
        .flatten()
        .map(|g| g.name)
}

#[cfg(not(unix))]
fn user_name(_uid: u32) -> Option<String> {
    None
}

#[cfg(not(unix))]
fn group_name(_gid: u32) -> Option<String> {
    None
}

/// Which entries starting with `.` to list.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Hidden {
    /// None (the default).
    #[default]
    Skip,
    /// All but `.` and `..` (`-A`).
    AlmostAll,
    /// All, including `.` and `..` (`-a`).
    All,
}

/// Lists the entries of directory `dir`.
pub fn read_dir(dir: &Path, hidden: Hidden) -> Result<Vec<Entry>> {
    let io = |source| Error::Io {
        path: dir.to_path_buf(),
        source,
    };
    let mut entries = Vec::new();
    if hidden == Hidden::All {
        entries.push(Entry::read(dir, ".".into())?);
        entries.push(Entry::read(&dir.join(".."), "..".into())?);
    }
    for e in fs::read_dir(dir).map_err(io)? {
        let e = e.map_err(io)?;
        let name = e.file_name();
        if hidden == Hidden::Skip && name.as_encoded_bytes().starts_with(b".") {
            continue;
        }
        // Korgy's markers are never listed, even with -a.
        if store::is_marker(&name, e.file_type().is_ok_and(|t| t.is_file())) {
            continue;
        }
        // An entry removed between listing and reading is skipped.
        if let Ok(entry) = Entry::read(&e.path(), name) {
            entries.push(entry);
        }
    }
    Ok(entries)
}

/// Sort order (GNU `ls`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SortKey {
    /// By name, ignoring case and accents, then byte order (the default).
    #[default]
    Name,
    /// Newest first (`-t`).
    Time,
    /// Largest first (`-S`).
    Size,
    /// By extension, then name (`-X`).
    Extension,
    /// Natural order of numbers in names: `v2` before `v10` (`-v`).
    Version,
}

/// Sorts entries as `ls` does: by `key`, reversed with `reverse`, with
/// directories first if `dirs_first` (not reversed).
pub fn sort(entries: &mut [Entry], key: SortKey, reverse: bool, dirs_first: bool) {
    entries.sort_by(|a, b| {
        if dirs_first {
            let (ad, bd) = (a.kind == Kind::Dir, b.kind == Kind::Dir);
            if ad != bd {
                return bd.cmp(&ad);
            }
        }
        let by_name = || name_order(&a.name, &b.name);
        let ord = match key {
            SortKey::Name => by_name(),
            SortKey::Time => b.mtime.cmp(&a.mtime).then_with(by_name),
            SortKey::Size => b.size.cmp(&a.size).then_with(by_name),
            SortKey::Extension => extension(&a.name)
                .cmp(&extension(&b.name))
                .then_with(by_name),
            SortKey::Version => version_order(&a.name.to_string_lossy(), &b.name.to_string_lossy())
                .then_with(by_name),
        };
        if reverse { ord.reverse() } else { ord }
    });
}

/// Name order close to a locale's collation: slugs first (case, accents
/// and punctuation ignored), then case-folded names, then bytes, so the
/// order is total and stable.
fn name_order(a: &OsString, b: &OsString) -> Ordering {
    let (a_str, b_str) = (a.to_string_lossy(), b.to_string_lossy());
    slug(&a_str)
        .cmp(&slug(&b_str))
        .then_with(|| fold(&nfc(&a_str)).cmp(&fold(&nfc(&b_str))))
        .then_with(|| a.as_encoded_bytes().cmp(b.as_encoded_bytes()))
}

/// The extension used by `-X`: after the last `.`, not counting a leading
/// one (`.bashrc` has none).
fn extension(name: &OsString) -> String {
    let s = name.to_string_lossy();
    match s.rfind('.') {
        Some(i) if i > 0 => fold(&s[i + 1..]),
        _ => String::new(),
    }
}

/// Compares names with runs of digits compared as numbers.
fn version_order(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a, b);
    loop {
        match (a.chars().next(), b.chars().next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let na = a.find(|c: char| !c.is_ascii_digit()).unwrap_or(a.len());
                let nb = b.find(|c: char| !c.is_ascii_digit()).unwrap_or(b.len());
                let (da, db) = (
                    a[..na].trim_start_matches('0'),
                    b[..nb].trim_start_matches('0'),
                );
                let ord = da.len().cmp(&db.len()).then_with(|| da.cmp(db));
                if ord != Ordering::Equal {
                    return ord;
                }
                a = &a[na..];
                b = &b[nb..];
            }
            (Some(x), Some(y)) => {
                if x != y {
                    return x.cmp(&y);
                }
                a = &a[x.len_utf8()..];
                b = &b[y.len_utf8()..];
            }
        }
    }
}

#[cfg(unix)]
fn kind(ft: &fs::FileType) -> Kind {
    use std::os::unix::fs::FileTypeExt;
    if ft.is_symlink() {
        Kind::Symlink
    } else if ft.is_dir() {
        Kind::Dir
    } else if ft.is_fifo() {
        Kind::Fifo
    } else if ft.is_socket() {
        Kind::Socket
    } else if ft.is_block_device() {
        Kind::BlockDevice
    } else if ft.is_char_device() {
        Kind::CharDevice
    } else {
        Kind::File
    }
}

#[cfg(not(unix))]
fn kind(ft: &fs::FileType) -> Kind {
    if ft.is_symlink() {
        Kind::Symlink
    } else if ft.is_dir() {
        Kind::Dir
    } else {
        Kind::File
    }
}

#[cfg(unix)]
fn unix_fields(meta: &fs::Metadata) -> (u32, u64, u32, u32, u64) {
    use std::os::unix::fs::MetadataExt;
    (
        meta.mode() & 0o7777,
        meta.nlink(),
        meta.uid(),
        meta.gid(),
        meta.blocks(),
    )
}

#[cfg(not(unix))]
fn unix_fields(_meta: &fs::Metadata) -> (u32, u64, u32, u32, u64) {
    (0, 1, 0, 0, 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::root::Root;
    use crate::store::Attr;
    use tempfile::TempDir;

    fn names(entries: &[Entry]) -> Vec<String> {
        entries
            .iter()
            .map(|e| e.name.to_string_lossy().into_owned())
            .collect()
    }

    fn dir_with(files: &[&str], dirs: &[&str]) -> TempDir {
        let tmp = TempDir::new().unwrap();
        for d in dirs {
            fs::create_dir_all(tmp.path().join(d)).unwrap();
        }
        for f in files {
            fs::write(tmp.path().join(f), "x".repeat(f.len())).unwrap();
        }
        tmp
    }

    #[cfg(unix)]
    #[test]
    fn owner_and_group_names() {
        use std::os::unix::fs::MetadataExt;
        let tmp = dir_with(&["f"], &[]);
        let mut entries = read_dir(tmp.path(), Hidden::Skip).unwrap();
        let mut names = Names::default();
        names.fill(&mut entries);
        // The current user owns the file and has a name.
        let uid = fs::metadata(tmp.path().join("f")).unwrap().uid();
        assert_eq!(entries[0].uid, uid);
        assert!(entries[0].owner.as_deref().is_some_and(|n| !n.is_empty()));
        assert!(entries[0].group.is_some());
        // Unknown ids stay unnamed (shown as numbers).
        assert_eq!(names.user(4_000_000_000), None);
    }

    #[test]
    fn markers_are_never_listed() {
        let tmp = dir_with(
            &[
                ".=k3f9x2m7q8ab",
                "..=000000000000",
                ".#client",
                ".@acme",
                "f",
            ],
            &[".#dir"],
        );
        let mut e = read_dir(tmp.path(), Hidden::All).unwrap();
        sort(&mut e, SortKey::Name, false, false);
        // Even with -a; a directory named like a marker is not one.
        assert_eq!(names(&e), [".", "..", ".#dir", "f"]);
    }

    #[test]
    fn hidden_entries() {
        let tmp = dir_with(&["a", ".hidden"], &["d"]);
        let listed = |h| {
            let mut e = read_dir(tmp.path(), h).unwrap();
            sort(&mut e, SortKey::Name, false, false);
            names(&e)
        };
        assert_eq!(listed(Hidden::Skip), ["a", "d"]);
        // As in a UTF-8 locale, the leading dot is ignored for ordering.
        assert_eq!(listed(Hidden::AlmostAll), ["a", "d", ".hidden"]);
        assert_eq!(listed(Hidden::All), [".", "..", "a", "d", ".hidden"]);
    }

    #[test]
    fn kinds_and_links() {
        let tmp = dir_with(&["f"], &["d"]);
        #[cfg(unix)]
        std::os::unix::fs::symlink("d", tmp.path().join("link")).unwrap();
        let entries = read_dir(tmp.path(), Hidden::Skip).unwrap();
        let get = |n: &str| entries.iter().find(|e| e.name == n).unwrap();
        assert_eq!(get("f").kind, Kind::File);
        assert_eq!(get("f").size, 1);
        assert_eq!(get("d").kind, Kind::Dir);
        #[cfg(unix)]
        {
            assert_eq!(get("link").kind, Kind::Symlink);
            assert_eq!(get("link").target, Some(PathBuf::from("d")));
        }
    }

    #[test]
    fn sort_orders() {
        let tmp = dir_with(&["b.txt", "A.md", "c", "file10", "file9", "Éa"], &["zdir"]);
        let sorted = |key, reverse, dirs_first| {
            let mut e = read_dir(tmp.path(), Hidden::Skip).unwrap();
            sort(&mut e, key, reverse, dirs_first);
            names(&e)
        };
        // Case and accents ignored by default.
        assert_eq!(
            sorted(SortKey::Name, false, false),
            ["A.md", "b.txt", "c", "Éa", "file10", "file9", "zdir"]
        );
        assert_eq!(sorted(SortKey::Name, true, false)[0], "zdir");
        assert_eq!(sorted(SortKey::Name, false, true)[0], "zdir");
        // -X: no extension first, then md, txt.
        assert_eq!(
            sorted(SortKey::Extension, false, false),
            ["c", "Éa", "file10", "file9", "zdir", "A.md", "b.txt"]
        );
        // -v: file9 before file10.
        let v = sorted(SortKey::Version, false, false);
        let pos = |n: &str| v.iter().position(|x| x == n).unwrap();
        assert!(pos("file9") < pos("file10"), "{v:?}");
        // -S: largest first (content length = name length here; the
        // directory's own size depends on the filesystem, so skip it).
        let by_size = sorted(SortKey::Size, false, false);
        let files: Vec<_> = by_size.iter().filter(|n| *n != "zdir").collect();
        assert_eq!(files[0], "file10");
    }

    #[test]
    fn version_order_cases() {
        use Ordering::*;
        for (a, b, expected) in [
            ("v2", "v10", Less),
            ("v010", "v10", Equal),
            ("a", "a1", Less),
            ("1.2.10", "1.2.9", Greater),
            ("x", "y", Less),
        ] {
            assert_eq!(version_order(a, b), expected, "{a} vs {b}");
        }
    }

    #[test]
    fn korgy_metadata_and_tag_filter() {
        let tmp = TempDir::new().unwrap();
        let root = Root::init(tmp.path()).unwrap();
        fs::create_dir_all(root.path().join("ACME")).unwrap();
        fs::create_dir_all(root.path().join("plain")).unwrap();
        let add = [
            Attr::alias(Name::new("acme").unwrap()),
            Attr::tag(Name::new("Client").unwrap()),
        ];
        let plan = store::plan(&root, &root.path().join("ACME"), &add, &[]).unwrap();
        store::apply(&root, &plan).unwrap();

        let mut entries = read_dir(root.path(), Hidden::Skip).unwrap();
        for e in &mut entries {
            e.load_meta();
        }
        let acme = entries.iter().find(|e| e.name == "ACME").unwrap();
        assert_eq!(acme.id, plan.id);
        assert_eq!(acme.aliases, ["acme"]);
        assert_eq!(acme.tags, ["client"]);
        let plain = entries.iter().find(|e| e.name == "plain").unwrap();
        assert_eq!(plain.id, None);

        let client = [Name::new("CLIENT").unwrap()];
        assert!(acme.has_tags(&client));
        assert!(!plain.has_tags(&client));
        assert!(acme.has_tags(&[]));
    }
}
