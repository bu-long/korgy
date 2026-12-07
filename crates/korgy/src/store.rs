//! The metadata store: identity markers and `.korgy/byid/<id>/`
//! (SPEC §3.1–3.2, DESIGN §4).
//!
//! Changes are made in two steps: [`plan`] reads the filesystem and lists
//! the files to create and remove, and [`apply`] makes the change. This lets
//! `--dry-run` show exactly what would happen.
//!
//! Attribute files are created exclusively and removed with `unlink`; they
//! are never rewritten, so their content (reserved for future use) and any
//! unknown file in a metadata directory are preserved.

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};
use crate::id::{self, Id};
use crate::name::Name;
use crate::root::Root;
use crate::slug::slug;

/// How many fresh identifiers to try before giving up (DESIGN §4). With
/// 36^12 identifiers, a single collision is already practically impossible.
const ID_ATTEMPTS: usize = 8;

/// Kind of attribute file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AttrKind {
    /// `@<alias>`
    Alias,
    /// `#<tag>`
    Tag,
}

impl AttrKind {
    /// The file name prefix of this kind.
    pub fn prefix(self) -> char {
        match self {
            Self::Alias => '@',
            Self::Tag => '#',
        }
    }

    fn from_prefix(c: char) -> Option<Self> {
        match c {
            '@' => Some(Self::Alias),
            '#' => Some(Self::Tag),
            _ => None,
        }
    }
}

/// An alias or a tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attr {
    /// Alias or tag.
    pub kind: AttrKind,
    /// The name as the user typed it.
    pub name: Name,
}

impl Attr {
    /// An alias.
    pub fn alias(name: Name) -> Self {
        Self {
            kind: AttrKind::Alias,
            name,
        }
    }

    /// A tag.
    pub fn tag(name: Name) -> Self {
        Self {
            kind: AttrKind::Tag,
            name,
        }
    }

    /// The name as `gy` writes it: tags in lower case, aliases as typed
    /// (SPEC §3.2).
    pub fn stored_name(&self) -> String {
        match self.kind {
            AttrKind::Tag => self.name.as_str().to_lowercase(),
            AttrKind::Alias => self.name.to_string(),
        }
    }

    /// The attribute file name: `@<name>` or `#<name>`.
    pub fn file_name(&self) -> String {
        format!("{}{}", self.kind.prefix(), self.stored_name())
    }
}

/// The metadata of one folder, read from `.korgy/byid/<id>/`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Metadata {
    /// Aliases, sorted by slug.
    pub aliases: Vec<Name>,
    /// Tags, sorted by slug.
    pub tags: Vec<Name>,
    /// Entries that are not valid attribute files (unknown files, invalid
    /// names, non-UTF-8 names). They are preserved and left to `gy scan`.
    pub ignored: Vec<OsString>,
}

/// Reads the metadata of identifier `id`. A missing metadata directory
/// gives empty metadata.
pub fn read_metadata(root: &Root, id: &Id) -> Result<Metadata> {
    let mut meta = Metadata::default();
    for entry in list_meta_dir(&root.meta_dir(id))? {
        match entry {
            MetaEntry::Attr { kind, raw, .. } => match Name::new(&raw) {
                Ok(name) => match kind {
                    AttrKind::Alias => meta.aliases.push(name),
                    AttrKind::Tag => meta.tags.push(name),
                },
                Err(_) => meta.ignored.push(attr_file_name(kind, &raw).into()),
            },
            MetaEntry::Other(name) => meta.ignored.push(name),
        }
    }
    let key = |n: &Name| (slug(n.as_str()), n.as_str().to_owned());
    meta.aliases.sort_by_cached_key(key);
    meta.tags.sort_by_cached_key(key);
    meta.ignored.sort();
    Ok(meta)
}

/// Reads the identifier of `folder` from its `.=` marker.
///
/// Returns `None` without a marker. Several markers, or an invalid one, are
/// a conflict: `gy` refuses to change such a folder until `gy scan` sorts it
/// out (SPEC §3.1).
pub fn folder_id(folder: &Path) -> Result<Option<Id>> {
    let mut found = None;
    for entry in fs::read_dir(folder).map_err(io_err(folder))? {
        let name = entry.map_err(io_err(folder))?.file_name();
        match id::parse_marker(&name) {
            None => {}
            Some(Ok(id)) if found.is_none() => found = Some(id),
            Some(Ok(_)) => {
                return Err(Error::MultipleMarkers {
                    folder: folder.to_path_buf(),
                });
            }
            Some(Err(source)) => {
                return Err(Error::InvalidMarker {
                    path: folder.join(name),
                    source,
                });
            }
        }
    }
    Ok(found)
}

/// Deletes the whole metadata directory of `id` (`gy scan --prune`) and
/// returns the names of the entries it held, sorted, for the log.
///
/// The caller must have checked that no folder carries `id` and asked for
/// confirmation: this is the one place `gy` deletes metadata it did not
/// just create (CLAUDE.md: only when a command explicitly does so).
pub fn prune(root: &Root, id: &Id) -> Result<Vec<String>> {
    let dir = root.meta_dir(id);
    let mut removed: Vec<String> = fs::read_dir(&dir)
        .map_err(io_err(&dir))?
        .filter_map(|e| e.ok().map(|e| e.file_name().to_string_lossy().into_owned()))
        .collect();
    removed.sort();
    fs::remove_dir_all(&dir).map_err(io_err(&dir))?;
    Ok(removed)
}

/// Identifiers of every folder that has alias `name` (compared by slug),
/// read from `.korgy/byid/`, sorted.
///
/// Aliases should be unique within a root (SPEC §3.2), so this is normally
/// empty or a single identifier.
pub fn alias_owners(root: &Root, name: &Name) -> Result<Vec<Id>> {
    let byid = root.byid_dir();
    let entries = match fs::read_dir(&byid) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => return Err(Error::Io { path: byid, source }),
    };
    let mut owners = Vec::new();
    for entry in entries {
        let entry = entry.map_err(io_err(&byid))?;
        // Anything that is not an identifier directory is left to `gy scan`.
        let Some(Ok(id)) = entry.file_name().to_str().map(Id::parse) else {
            continue;
        };
        if !entry.file_type().map_err(io_err(&byid))?.is_dir() {
            continue;
        }
        let has_alias = list_meta_dir(&entry.path())?.iter().any(|e| {
            matches!(e, MetaEntry::Attr { kind: AttrKind::Alias, raw, .. }
                if same_name(raw, name.as_str()))
        });
        if has_alias {
            owners.push(id);
        }
    }
    owners.sort();
    Ok(owners)
}

/// The filesystem changes for one `gy tag` or `gy alias` command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// The folder (physical, absolute path).
    pub folder: PathBuf,
    /// The folder's identifier once the plan is applied; `None` if it has
    /// none and nothing is added.
    pub id: Option<Id>,
    /// The marker to create when the folder gets a new identifier.
    pub new_marker: Option<PathBuf>,
    /// Attribute files to create.
    pub create: Vec<PathBuf>,
    /// Attribute files to remove.
    pub remove: Vec<PathBuf>,
}

impl Plan {
    /// Whether applying the plan changes nothing.
    pub fn is_empty(&self) -> bool {
        self.new_marker.is_none() && self.create.is_empty() && self.remove.is_empty()
    }
}

/// Plans adding `add` to `folder` and removing `remove` from it.
///
/// Attributes are identified by kind and slug (SPEC §3.2):
/// - adding an attribute whose slug is already present does nothing, and
///   keeps the existing spelling;
/// - removing an attribute removes every file of that kind with the same
///   slug (several spellings can exist when files are made by hand).
///
/// Refused: a name both added and removed, and adding a name whose slug is
/// empty (it could never be searched). A folder without identifier gets a
/// new one only if something is added.
pub fn plan(root: &Root, folder: &Path, add: &[Attr], remove: &[Attr]) -> Result<Plan> {
    let folder = check_folder(root, folder)?;

    for a in add {
        if slug(a.name.as_str()).is_empty() {
            return Err(Error::EmptySlug {
                name: a.name.to_string(),
            });
        }
        if remove
            .iter()
            .any(|r| r.kind == a.kind && same_name(r.name.as_str(), a.name.as_str()))
        {
            return Err(Error::AddAndRemove {
                name: a.name.to_string(),
            });
        }
    }

    let id = folder_id(&folder)?;
    let existing = match &id {
        Some(id) => list_meta_dir(&root.meta_dir(id))?,
        None => Vec::new(),
    };
    let exists = |kind: AttrKind, name: &str| {
        existing.iter().any(|e| match e {
            MetaEntry::Attr { kind: k, raw, .. } => *k == kind && same_name(raw, name),
            MetaEntry::Other(_) => false,
        })
    };

    // Attribute files to create, by file name; duplicates in `add` count once.
    let mut to_create: Vec<&Attr> = Vec::new();
    for a in add {
        let name = a.name.as_str();
        let duplicate = to_create
            .iter()
            .any(|c| c.kind == a.kind && same_name(c.name.as_str(), name));
        if !duplicate && !exists(a.kind, name) {
            to_create.push(a);
        }
    }

    let (id, new_marker) = match id {
        Some(id) => (Some(id), None),
        None if to_create.is_empty() => (None, None),
        None => {
            let id = fresh_id(root)?;
            let marker = folder.join(id.marker_name());
            (Some(id), Some(marker))
        }
    };

    let (create, remove) = match &id {
        Some(id) => {
            let dir = root.meta_dir(id);
            let create = to_create.iter().map(|a| dir.join(a.file_name())).collect();
            let remove = existing
                .iter()
                .filter_map(|e| match e {
                    MetaEntry::Attr {
                        kind,
                        raw,
                        file_name,
                    } if remove
                        .iter()
                        .any(|r| r.kind == *kind && same_name(r.name.as_str(), raw)) =>
                    {
                        Some(dir.join(file_name))
                    }
                    _ => None,
                })
                .collect();
            (create, remove)
        }
        None => (Vec::new(), Vec::new()),
    };

    Ok(Plan {
        folder,
        id,
        new_marker,
        create,
        remove,
    })
}

/// Applies a plan made by [`plan`].
///
/// For a new identifier, follows DESIGN §4: create the metadata directory
/// and attribute files, then the marker; if the marker cannot be created,
/// the metadata is removed again, so a folder never points to nothing.
pub fn apply(root: &Root, plan: &Plan) -> Result<()> {
    if let (Some(marker), Some(id)) = (&plan.new_marker, &plan.id) {
        let byid = root.byid_dir();
        fs::create_dir_all(&byid).map_err(io_err(&byid))?;
        let dir = root.meta_dir(id);
        fs::create_dir(&dir).map_err(|source| {
            if source.kind() == io::ErrorKind::AlreadyExists {
                Error::IdInUse { id: id.clone() }
            } else {
                Error::Io {
                    path: dir.clone(),
                    source,
                }
            }
        })?;
        let result = plan
            .create
            .iter()
            .try_for_each(|f| create_exclusive(f))
            .and_then(|()| create_new(marker));
        if let Err(err) = result {
            // Best effort: an orphan left behind is reported by `gy scan`.
            for f in &plan.create {
                let _ = fs::remove_file(f);
            }
            let _ = fs::remove_dir(&dir);
            return Err(err);
        }
    } else {
        if let Some(id) = &plan.id
            && !plan.create.is_empty()
        {
            // The metadata directory may have been removed by hand.
            let dir = root.meta_dir(id);
            fs::create_dir_all(&dir).map_err(io_err(&dir))?;
        }
        plan.create.iter().try_for_each(|f| create_exclusive(f))?;
    }

    for f in &plan.remove {
        match fs::remove_file(f) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => {
                return Err(Error::Io {
                    path: f.clone(),
                    source: e,
                });
            }
            _ => {}
        }
    }
    Ok(())
}

/// Whether two names are the same alias or tag: equal slugs, or, when a
/// slug is empty, equal names (an empty slug never matches, SPEC §3.3).
fn same_name(a: &str, b: &str) -> bool {
    let (sa, sb) = (slug(a), slug(b));
    if sa.is_empty() || sb.is_empty() {
        a == b
    } else {
        sa == sb
    }
}

/// A new identifier whose metadata directory does not exist yet.
fn fresh_id(root: &Root) -> Result<Id> {
    for _ in 0..ID_ATTEMPTS {
        let id = Id::generate()?;
        let dir = root.meta_dir(&id);
        match fs::symlink_metadata(&dir) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(id),
            Err(source) => return Err(Error::Io { path: dir, source }),
            Ok(_) => {}
        }
    }
    Err(Error::NoFreeId)
}

/// Resolves `folder` and checks it is a directory of the root, outside
/// `.korgy/`.
fn check_folder(root: &Root, folder: &Path) -> Result<PathBuf> {
    let path = fs::canonicalize(folder).map_err(io_err(folder))?;
    if !path.starts_with(root.path()) {
        return Err(Error::NotInRoot { path });
    }
    if path.starts_with(root.korgy_dir()) {
        return Err(Error::InKorgyDir { path });
    }
    if !fs::metadata(&path).map_err(io_err(&path))?.is_dir() {
        return Err(Error::NotADirectory { path });
    }
    Ok(path)
}

/// An entry of a metadata directory.
enum MetaEntry {
    /// `@…` or `#…` with a UTF-8 name.
    Attr {
        kind: AttrKind,
        raw: String,
        file_name: OsString,
    },
    /// Anything else.
    Other(OsString),
}

/// Lists a metadata directory; a missing directory is empty.
fn list_meta_dir(dir: &Path) -> Result<Vec<MetaEntry>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => {
            return Err(Error::Io {
                path: dir.to_path_buf(),
                source,
            });
        }
    };
    let mut out = Vec::new();
    for entry in entries {
        let file_name = entry.map_err(io_err(dir))?.file_name();
        let parsed = file_name.to_str().and_then(|s| {
            let mut chars = s.chars();
            let kind = AttrKind::from_prefix(chars.next()?)?;
            Some((kind, chars.as_str().to_owned()))
        });
        out.push(match parsed {
            Some((kind, raw)) => MetaEntry::Attr {
                kind,
                raw,
                file_name,
            },
            None => MetaEntry::Other(file_name),
        });
    }
    Ok(out)
}

fn attr_file_name(kind: AttrKind, raw: &str) -> String {
    format!("{}{raw}", kind.prefix())
}

/// Creates an empty attribute file; an existing one is left untouched.
fn create_exclusive(path: &Path) -> Result<()> {
    match create_new(path) {
        Err(Error::Io { source, .. }) if source.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        other => other,
    }
}

/// Creates an empty file, failing if it exists (`O_CREAT|O_EXCL`).
fn create_new(path: &Path) -> Result<()> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map(drop)
        .map_err(io_err(path))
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
    use crate::error::ErrorKind;
    use tempfile::TempDir;

    struct Fixture {
        _tmp: TempDir,
        root: Root,
    }

    impl Fixture {
        /// A root with the given folders.
        fn new(dirs: &[&str]) -> Self {
            let tmp = TempDir::new().unwrap();
            fs::create_dir(tmp.path().join(".korgy")).unwrap();
            for d in dirs {
                fs::create_dir_all(tmp.path().join(d)).unwrap();
            }
            let root = Root::open(tmp.path()).unwrap();
            Self { _tmp: tmp, root }
        }

        fn path(&self, rel: &str) -> PathBuf {
            self.root.path().join(rel)
        }

        fn change(&self, folder: &str, add: &[Attr], remove: &[Attr]) -> Plan {
            let plan = plan(&self.root, &self.path(folder), add, remove).unwrap();
            apply(&self.root, &plan).unwrap();
            plan
        }

        fn meta(&self, folder: &str) -> Metadata {
            let id = folder_id(&self.path(folder)).unwrap().unwrap();
            read_metadata(&self.root, &id).unwrap()
        }

        /// Puts a marker on `folder` and returns its metadata directory.
        fn mark(&self, folder: &str, id: &str) -> PathBuf {
            let id = Id::parse(id).unwrap();
            fs::write(self.path(folder).join(id.marker_name()), "").unwrap();
            let dir = self.root.meta_dir(&id);
            fs::create_dir_all(&dir).unwrap();
            dir
        }
    }

    fn tag(s: &str) -> Attr {
        Attr::tag(Name::new(s).unwrap())
    }

    fn alias(s: &str) -> Attr {
        Attr::alias(Name::new(s).unwrap())
    }

    fn names(v: &[Name]) -> Vec<&str> {
        v.iter().map(Name::as_str).collect()
    }

    #[test]
    fn first_tag_assigns_an_identifier() {
        let fx = Fixture::new(&["Clients/ACME"]);
        let plan = fx.change("Clients/ACME", &[tag("client"), alias("acme")], &[]);

        let id = plan.id.clone().unwrap();
        let folder = fx.path("Clients/ACME");
        assert_eq!(plan.new_marker, Some(folder.join(id.marker_name())));
        assert!(folder.join(id.marker_name()).is_file());
        assert_eq!(folder_id(&folder).unwrap(), Some(id.clone()));

        let dir = fx.root.meta_dir(&id);
        assert!(dir.join("#client").is_file());
        assert!(dir.join("@acme").is_file());
        let meta = fx.meta("Clients/ACME");
        assert_eq!(names(&meta.tags), ["client"]);
        assert_eq!(names(&meta.aliases), ["acme"]);
    }

    #[test]
    fn marker_and_attribute_files_are_empty() {
        let fx = Fixture::new(&["a"]);
        let plan = fx.change("a", &[tag("x")], &[]);
        assert_eq!(fs::read(plan.new_marker.unwrap()).unwrap(), b"");
        assert_eq!(fs::read(&plan.create[0]).unwrap(), b"");
    }

    #[test]
    fn later_tags_reuse_the_identifier() {
        let fx = Fixture::new(&["a"]);
        let first = fx.change("a", &[tag("one")], &[]);
        let second = fx.change("a", &[tag("two")], &[]);
        assert_eq!(first.id, second.id);
        assert_eq!(second.new_marker, None);
        assert_eq!(names(&fx.meta("a").tags), ["one", "two"]);
    }

    #[test]
    fn adding_is_idempotent_by_slug() {
        let fx = Fixture::new(&["a"]);
        fx.change("a", &[tag("Client")], &[]);
        for again in ["Client", "client", "CLIENT"] {
            let plan = plan(&fx.root, &fx.path("a"), &[tag(again)], &[]).unwrap();
            assert!(plan.is_empty(), "{again}");
        }
        // Tags are stored in lower case, whatever was typed.
        assert_eq!(names(&fx.meta("a").tags), ["client"]);
    }

    #[test]
    fn duplicates_in_one_command_count_once() {
        let fx = Fixture::new(&["a"]);
        let plan = fx.change("a", &[tag("Équipe"), tag("equipe")], &[]);
        assert_eq!(plan.create.len(), 1);
        assert_eq!(names(&fx.meta("a").tags), ["équipe"]);
    }

    #[test]
    fn aliases_and_tags_are_separate() {
        let fx = Fixture::new(&["a"]);
        fx.change("a", &[tag("acme"), alias("acme")], &[]);
        let plan = fx.change("a", &[], &[tag("ACME")]);
        assert_eq!(plan.remove.len(), 1);
        let meta = fx.meta("a");
        assert!(meta.tags.is_empty());
        assert_eq!(names(&meta.aliases), ["acme"]);
    }

    #[test]
    fn removing_matches_every_spelling() {
        let fx = Fixture::new(&["a"]);
        let dir = fx.mark("a", "k3f9x2m7q8ab");
        // Spellings that differ beyond case: on case-insensitive
        // filesystems (macOS by default), #Client and #client are one file.
        for f in ["#Équipe Rouge", "#equipe-rouge", "#other", "@equipe rouge"] {
            fs::write(dir.join(f), "").unwrap();
        }
        let plan = fx.change("a", &[], &[tag("EQUIPE_ROUGE")]);
        assert_eq!(plan.remove.len(), 2);
        let meta = fx.meta("a");
        assert_eq!(names(&meta.tags), ["other"]);
        assert_eq!(names(&meta.aliases), ["equipe rouge"]);
    }

    #[test]
    fn removing_absent_attributes_changes_nothing() {
        let fx = Fixture::new(&["a", "b"]);
        fx.change("a", &[tag("x")], &[]);
        assert!(
            plan(&fx.root, &fx.path("a"), &[], &[tag("y")])
                .unwrap()
                .is_empty()
        );
        // No identifier is assigned just to remove nothing.
        let plan = plan(&fx.root, &fx.path("b"), &[], &[tag("y")]).unwrap();
        assert!(plan.is_empty());
        assert_eq!(plan.id, None);
    }

    #[test]
    fn add_and_remove_in_one_plan() {
        let fx = Fixture::new(&["a"]);
        fx.change("a", &[tag("draft")], &[]);
        fx.change("a", &[tag("final")], &[tag("draft")]);
        assert_eq!(names(&fx.meta("a").tags), ["final"]);
    }

    #[test]
    fn same_name_added_and_removed_is_refused() {
        let fx = Fixture::new(&["a"]);
        let err = plan(&fx.root, &fx.path("a"), &[tag("x")], &[tag("X")]).unwrap_err();
        assert!(matches!(&err, Error::AddAndRemove { name } if name == "x"));
        assert_eq!(err.kind(), ErrorKind::Usage);
    }

    #[test]
    fn empty_slug_is_refused_when_adding() {
        let fx = Fixture::new(&["a"]);
        let err = plan(&fx.root, &fx.path("a"), &[tag("!!!")], &[]).unwrap_err();
        assert!(matches!(&err, Error::EmptySlug { name } if name == "!!!"));
        assert_eq!(err.kind(), ErrorKind::Usage);
    }

    #[test]
    fn empty_slug_files_made_by_hand_can_be_removed() {
        let fx = Fixture::new(&["a"]);
        let dir = fx.mark("a", "k3f9x2m7q8ab");
        fs::write(dir.join("#!!!"), "").unwrap();
        fs::write(dir.join("#???"), "").unwrap();
        // Only the exact name matches: different empty slugs are not equal.
        fx.change("a", &[], &[tag("!!!")]);
        assert!(!dir.join("#!!!").exists());
        assert!(dir.join("#???").exists());
    }

    #[test]
    fn content_and_unknown_files_are_preserved() {
        let fx = Fixture::new(&["a"]);
        let dir = fx.mark("a", "k3f9x2m7q8ab");
        fs::write(dir.join("#client"), "future data").unwrap();
        fs::write(dir.join("notes.txt"), "keep me").unwrap();
        fx.change("a", &[tag("client"), tag("new")], &[]);
        assert_eq!(
            fs::read_to_string(dir.join("#client")).unwrap(),
            "future data"
        );
        assert_eq!(
            fs::read_to_string(dir.join("notes.txt")).unwrap(),
            "keep me"
        );
        assert_eq!(fx.meta("a").ignored, [OsString::from("notes.txt")]);
    }

    #[test]
    fn marker_content_is_preserved() {
        let fx = Fixture::new(&["a"]);
        fx.mark("a", "k3f9x2m7q8ab");
        let marker = fx.path("a/.=k3f9x2m7q8ab");
        fs::write(&marker, "something").unwrap();
        fx.change("a", &[tag("x")], &[]);
        assert_eq!(fs::read_to_string(marker).unwrap(), "something");
    }

    #[test]
    fn missing_metadata_directory_is_recreated() {
        let fx = Fixture::new(&["a"]);
        let dir = fx.mark("a", "k3f9x2m7q8ab");
        fs::remove_dir(&dir).unwrap();
        assert_eq!(fx.meta("a"), Metadata::default());
        fx.change("a", &[tag("x")], &[]);
        assert!(dir.join("#x").is_file());
    }

    #[test]
    fn read_metadata_sorts_and_ignores() {
        let fx = Fixture::new(&["a"]);
        let dir = fx.mark("a", "k3f9x2m7q8ab");
        for f in ["#zeta", "#Alpha", "#élan", "# padded", "README", "@b", "@A"] {
            fs::write(dir.join(f), "").unwrap();
        }
        let meta = fx.meta("a");
        assert_eq!(names(&meta.tags), ["Alpha", "élan", "zeta"]);
        assert_eq!(names(&meta.aliases), ["A", "b"]);
        assert_eq!(
            meta.ignored,
            [OsString::from("# padded"), OsString::from("README")]
        );
    }

    #[test]
    fn dry_run_plan_writes_nothing() {
        let fx = Fixture::new(&["a"]);
        let plan = plan(&fx.root, &fx.path("a"), &[tag("x")], &[]).unwrap();
        assert!(plan.new_marker.is_some());
        assert_eq!(plan.create.len(), 1);
        assert_eq!(folder_id(&fx.path("a")).unwrap(), None);
        assert!(!fx.root.byid_dir().exists());
    }

    #[test]
    fn several_markers_are_a_conflict() {
        let fx = Fixture::new(&["a"]);
        fx.mark("a", "k3f9x2m7q8ab");
        fx.mark("a", "000000000000");
        let err = plan(&fx.root, &fx.path("a"), &[tag("x")], &[]).unwrap_err();
        assert!(matches!(err, Error::MultipleMarkers { .. }));
        assert_eq!(err.kind(), ErrorKind::Conflict);
    }

    #[test]
    fn invalid_marker_is_a_conflict() {
        let fx = Fixture::new(&["a"]);
        fs::write(fx.path("a/.=NOT-AN-ID"), "").unwrap();
        let err = plan(&fx.root, &fx.path("a"), &[tag("x")], &[]).unwrap_err();
        assert!(matches!(&err, Error::InvalidMarker { path, .. } if path.ends_with(".=NOT-AN-ID")));
        assert_eq!(err.kind(), ErrorKind::Conflict);
    }

    #[test]
    fn folder_checks() {
        let fx = Fixture::new(&["a"]);
        fs::write(fx.path("file"), "").unwrap();
        let outside = TempDir::new().unwrap();
        let cases = [
            (outside.path().to_path_buf(), "NotInRoot"),
            (fx.root.korgy_dir(), "InKorgyDir"),
            (fx.path("file"), "NotADirectory"),
            (fx.path("missing"), "Io"),
        ];
        for (path, variant) in cases {
            let err = plan(&fx.root, &path, &[tag("x")], &[]).unwrap_err();
            assert!(
                format!("{err:?}").starts_with(variant),
                "{}: expected {variant}, got {err:?}",
                path.display()
            );
        }
    }

    #[test]
    fn prune_removes_the_whole_directory() {
        let fx = Fixture::new(&[]);
        let id = Id::parse("k3f9x2m7q8ab").unwrap();
        let dir = fx.root.meta_dir(&id);
        fs::create_dir_all(&dir).unwrap();
        for f in ["@acme", "#client", "notes.txt"] {
            fs::write(dir.join(f), "").unwrap();
        }
        let removed = prune(&fx.root, &id).unwrap();
        assert_eq!(removed, ["#client", "@acme", "notes.txt"]);
        assert!(!dir.exists());
        assert!(
            fx.root.byid_dir().exists(),
            "only the identifier's directory goes"
        );
    }

    #[test]
    fn alias_owners_by_slug() {
        let fx = Fixture::new(&["a", "b", "c"]);
        let a = fx.change("a", &[alias("Équipe Rouge")], &[]).id.unwrap();
        let b = fx
            .change("b", &[alias("equipe-rouge"), tag("acme")], &[])
            .id;
        fx.change("c", &[alias("other")], &[]);
        let mut expected = vec![a, b.unwrap()];
        expected.sort();
        let name = Name::new("EQUIPE ROUGE").unwrap();
        assert_eq!(alias_owners(&fx.root, &name).unwrap(), expected);
        // Tags are not aliases.
        let acme = Name::new("acme").unwrap();
        assert_eq!(alias_owners(&fx.root, &acme).unwrap(), []);
    }

    #[test]
    fn alias_owners_skips_stray_entries() {
        let fx = Fixture::new(&[]);
        assert_eq!(
            alias_owners(&fx.root, &Name::new("x").unwrap()).unwrap(),
            []
        );
        let byid = fx.root.byid_dir();
        fs::create_dir_all(byid.join("not-an-id")).unwrap();
        fs::write(byid.join("not-an-id/@x"), "").unwrap();
        fs::write(byid.join("k3f9x2m7q8ab"), "a file, not a directory").unwrap();
        assert_eq!(
            alias_owners(&fx.root, &Name::new("x").unwrap()).unwrap(),
            []
        );
    }

    #[test]
    fn the_root_itself_can_be_tagged() {
        let fx = Fixture::new(&[]);
        fx.change("", &[tag("top")], &[]);
        assert_eq!(names(&fx.meta("").tags), ["top"]);
    }

    #[cfg(unix)]
    #[test]
    fn failed_marker_rolls_back_metadata() {
        use std::os::unix::fs::PermissionsExt;
        let fx = Fixture::new(&["locked"]);
        let folder = fx.path("locked");
        let plan = plan(&fx.root, &folder, &[tag("x")], &[]).unwrap();
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).unwrap();
        let result = apply(&fx.root, &plan);
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();

        assert!(matches!(result, Err(Error::Io { .. })), "{result:?}");
        let dir = fx.root.meta_dir(plan.id.as_ref().unwrap());
        assert!(!dir.exists(), "metadata directory left behind");
        assert_eq!(folder_id(&folder).unwrap(), None);
    }

    #[test]
    fn identifier_taken_in_between_is_a_conflict() {
        let fx = Fixture::new(&["a"]);
        let plan = plan(&fx.root, &fx.path("a"), &[tag("x")], &[]).unwrap();
        fs::create_dir_all(fx.root.meta_dir(plan.id.as_ref().unwrap())).unwrap();
        let err = apply(&fx.root, &plan).unwrap_err();
        assert!(matches!(err, Error::IdInUse { .. }));
        assert_eq!(err.kind(), ErrorKind::Conflict);
        assert_eq!(folder_id(&fx.path("a")).unwrap(), None);
    }
}
