//! Markers in managed folders (SPEC §3.1, DESIGN §4): `.=<id>`,
//! `..=<parent id>`, `.@<alias>`, `.#<tag>`.
//!
//! Markers are empty regular files whose names hold the values: `gy`
//! creates, renames or removes them and never writes content, so content
//! found in one (reserved for future use) is preserved. Only regular files
//! count: a symbolic link named `.#notes.txt` is an editor's lock file, not
//! a tag.
//!
//! Changes are made in two steps: [`plan`] reads the folder and lists the
//! markers to create and remove, and [`apply`] makes the change. This lets
//! `--dry-run` show exactly what would happen.

use std::ffi::{OsStr, OsString};
use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};
use crate::id::{self, Id, IdError};
use crate::name::Name;
use crate::root::Root;
use crate::slug::slug;

/// Kind of attribute marker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AttrKind {
    /// `.@<alias>`
    Alias,
    /// `.#<tag>`
    Tag,
}

impl AttrKind {
    /// The character after the dot: `@` or `#`.
    pub fn prefix(self) -> char {
        match self {
            Self::Alias => '@',
            Self::Tag => '#',
        }
    }

    /// The marker's file name prefix: `.@` or `.#`.
    pub fn marker_prefix(self) -> &'static str {
        match self {
            Self::Alias => ".@",
            Self::Tag => ".#",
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
    /// (SPEC §3.1).
    pub fn stored_name(&self) -> String {
        match self.kind {
            AttrKind::Tag => self.name.as_str().to_lowercase(),
            AttrKind::Alias => self.name.to_string(),
        }
    }

    /// The marker's file name: `.@<name>` or `.#<name>`.
    pub fn file_name(&self) -> String {
        format!("{}{}", self.kind.marker_prefix(), self.stored_name())
    }
}

/// What a directory entry's name says, if it is a marker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Marker {
    /// `.=<id>`
    Id(std::result::Result<Id, IdError>),
    /// `..=<id>`
    Parent(std::result::Result<Id, IdError>),
    /// `.@<name>` or `.#<name>`; the name is as found (it may be invalid).
    Attr { kind: AttrKind, raw: String },
}

/// Reads a file name as a marker. The caller checks that the entry is a
/// regular file.
pub fn parse_marker_name(name: &OsStr) -> Option<Marker> {
    if let Some(r) = id::parse_parent_marker(name) {
        return Some(Marker::Parent(r));
    }
    if let Some(r) = id::parse_marker(name) {
        return Some(Marker::Id(r));
    }
    let s = name.to_str()?;
    for kind in [AttrKind::Alias, AttrKind::Tag] {
        if let Some(raw) = s.strip_prefix(kind.marker_prefix()) {
            return Some(Marker::Attr {
                kind,
                raw: raw.to_owned(),
            });
        }
    }
    None
}

/// Whether a directory entry is a Korgy marker: a regular file named like
/// one. Listings (`gy ls`, `gy find`, contents counts) never show them:
/// they are Korgy's own files.
pub fn is_marker(name: &OsStr, is_file: bool) -> bool {
    is_file && parse_marker_name(name).is_some()
}

/// Every marker of one folder, from one listing.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Markers {
    /// Valid `.=` identifiers (normally zero or one).
    pub ids: Vec<Id>,
    /// Valid `..=` identifiers (normally zero or one).
    pub parents: Vec<Id>,
    /// File names of `.=`/`..=` markers with an invalid identifier.
    pub invalid: Vec<OsString>,
    /// Aliases, sorted by slug.
    pub aliases: Vec<Name>,
    /// Tags, sorted by slug.
    pub tags: Vec<Name>,
    /// `.@`/`.#` markers whose name is not a valid alias or tag (kept,
    /// left to `gy scan` and `gy describe`).
    pub ignored: Vec<OsString>,
    /// Attribute markers as found: kind, raw name, file name (to remove
    /// every spelling of a name).
    entries: Vec<(AttrKind, String, OsString)>,
}

impl Markers {
    /// The identifier, if exactly one valid `.=` marker.
    pub fn id(&self) -> Option<&Id> {
        match self.ids.as_slice() {
            [id] => Some(id),
            _ => None,
        }
    }

    /// The parent identifier, if exactly one valid `..=` marker.
    pub fn parent(&self) -> Option<&Id> {
        match self.parents.as_slice() {
            [id] => Some(id),
            _ => None,
        }
    }

    /// Adds one directory entry. `is_file`: whether it is a regular file
    /// (only those are markers).
    pub fn add_entry(&mut self, name: &OsStr, is_file: bool) {
        if !is_file {
            return;
        }
        match parse_marker_name(name) {
            Some(Marker::Id(Ok(id))) => self.ids.push(id),
            Some(Marker::Parent(Ok(id))) => self.parents.push(id),
            Some(Marker::Id(Err(_)) | Marker::Parent(Err(_))) => self.invalid.push(name.to_owned()),
            Some(Marker::Attr { kind, raw }) => {
                match Name::new(&raw) {
                    Ok(n) if kind == AttrKind::Alias => self.aliases.push(n),
                    Ok(n) => self.tags.push(n),
                    Err(_) => self.ignored.push(name.to_owned()),
                }
                self.entries.push((kind, raw, name.to_owned()));
            }
            None => {}
        }
    }

    /// Sorts values (after the last [`Markers::add_entry`]).
    pub fn finish(&mut self) {
        let key = |n: &Name| (slug(n.as_str()), n.as_str().to_owned());
        self.aliases.sort_by_cached_key(key);
        self.tags.sort_by_cached_key(key);
        self.ids.sort();
        self.parents.sort();
        self.invalid.sort();
        self.ignored.sort();
    }

    /// Whether the folder has any marker at all.
    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
            && self.parents.is_empty()
            && self.invalid.is_empty()
            && self.entries.is_empty()
    }

    fn has_attr(&self, kind: AttrKind, name: &str) -> bool {
        self.entries
            .iter()
            .any(|(k, raw, _)| *k == kind && same_name(raw, name))
    }
}

/// Reads the markers of `folder`.
pub fn read_markers(folder: &Path) -> Result<Markers> {
    let mut markers = Markers::default();
    for entry in fs::read_dir(folder).map_err(io_err(folder))? {
        let entry = entry.map_err(io_err(folder))?;
        let is_file = entry.file_type().is_ok_and(|t| t.is_file());
        markers.add_entry(&entry.file_name(), is_file);
    }
    markers.finish();
    Ok(markers)
}

/// The metadata of a folder: its aliases and tags.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Metadata {
    /// Aliases, sorted by slug.
    pub aliases: Vec<Name>,
    /// Tags, sorted by slug.
    pub tags: Vec<Name>,
    /// Attribute markers with invalid names (preserved).
    pub ignored: Vec<OsString>,
}

/// Reads the aliases and tags of `folder`.
pub fn read_metadata(folder: &Path) -> Result<Metadata> {
    let m = read_markers(folder)?;
    Ok(Metadata {
        aliases: m.aliases,
        tags: m.tags,
        ignored: m.ignored,
    })
}

/// Reads the identifier of `folder` from its `.=` marker.
///
/// Returns `None` without a marker. Several markers, or an invalid one, are
/// a conflict: `gy` refuses to change such a folder until `gy scan` sorts it
/// out (SPEC §3.1).
pub fn folder_id(folder: &Path) -> Result<Option<Id>> {
    let m = read_markers(folder)?;
    checked_id(folder, &m)
}

fn checked_id(folder: &Path, m: &Markers) -> Result<Option<Id>> {
    if let Some(name) = m
        .invalid
        .iter()
        .find(|n| matches!(parse_marker_name(n), Some(Marker::Id(_))))
    {
        let source = match parse_marker_name(name) {
            Some(Marker::Id(Err(e))) => e,
            _ => IdError::NotUtf8,
        };
        return Err(Error::InvalidMarker {
            path: folder.join(name),
            source,
        });
    }
    match m.ids.as_slice() {
        [] => Ok(None),
        [id] => Ok(Some(id.clone())),
        _ => Err(Error::MultipleMarkers {
            folder: folder.to_path_buf(),
        }),
    }
}

/// The identifier of the nearest managed ancestor of `folder` within
/// `root` (the root itself included): what `folder`'s `..=` should name.
/// `None` if `folder` is the root or nothing above it is managed.
pub fn nearest_managed_ancestor(root: &Root, folder: &Path) -> Result<Option<Id>> {
    let mut dir = folder;
    while dir != root.path() {
        let Some(parent) = dir.parent() else {
            return Ok(None);
        };
        if !parent.starts_with(root.path()) {
            return Ok(None);
        }
        if let Some(id) = read_markers(parent)?.id() {
            return Ok(Some(id.clone()));
        }
        dir = parent;
    }
    Ok(None)
}

/// The filesystem changes for one `gy tag` or `gy alias` command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// The folder (physical, absolute path).
    pub folder: PathBuf,
    /// The folder's identifier once the plan is applied; `None` if it has
    /// none and nothing is added.
    pub id: Option<Id>,
    /// The `.=` marker to create when the folder becomes managed.
    pub new_marker: Option<PathBuf>,
    /// The `..=` marker to create with it.
    pub new_parent: Option<PathBuf>,
    /// Attribute markers to create.
    pub create: Vec<PathBuf>,
    /// Attribute markers to remove.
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
/// Attributes are identified by kind and slug (SPEC §3.1):
/// - adding an attribute whose slug is already present does nothing, and
///   keeps the existing spelling;
/// - removing an attribute removes every marker of that kind with the same
///   slug (several spellings can exist when markers are made by hand).
///
/// Refused: a name both added and removed, and adding a name whose slug is
/// empty (it could never be searched). A folder becomes managed (new `.=`
/// and `..=`) only if something is added.
pub fn plan(root: &Root, folder: &Path, add: &[Attr], remove: &[Attr]) -> Result<Plan> {
    plan_inner(root, folder, add, remove, false)
}

/// Like [`plan`], but the folder becomes managed even if nothing is added:
/// for `gy cp`, where every copied managed folder gets a new identifier
/// (SPEC §5.7).
pub fn plan_managed(root: &Root, folder: &Path, add: &[Attr]) -> Result<Plan> {
    plan_inner(root, folder, add, &[], true)
}

fn plan_inner(
    root: &Root,
    folder: &Path,
    add: &[Attr],
    remove: &[Attr],
    manage: bool,
) -> Result<Plan> {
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

    let markers = read_markers(&folder)?;
    let id = checked_id(&folder, &markers)?;

    // Markers to create; duplicates in `add` count once.
    let mut to_create: Vec<&Attr> = Vec::new();
    for a in add {
        let name = a.name.as_str();
        let duplicate = to_create
            .iter()
            .any(|c| c.kind == a.kind && same_name(c.name.as_str(), name));
        if !duplicate && !markers.has_attr(a.kind, name) {
            to_create.push(a);
        }
    }

    let (id, new_marker, new_parent) = match id {
        Some(id) => (Some(id), None, None),
        None if to_create.is_empty() && !manage => (None, None, None),
        None => {
            let id = Id::generate()?;
            // The root is its own parent; others name their nearest managed
            // ancestor, which exists since the root is managed.
            let parent = if folder == root.path() {
                id.clone()
            } else {
                nearest_managed_ancestor(root, &folder)?.ok_or_else(|| Error::NoRootId {
                    path: root.path().to_path_buf(),
                })?
            };
            // A `..=` left by an interrupted assignment is kept as is.
            let new_parent = markers
                .parents
                .is_empty()
                .then(|| folder.join(parent.parent_marker_name()));
            let marker = folder.join(id.marker_name());
            (Some(id), Some(marker), new_parent)
        }
    };

    let create = to_create
        .iter()
        .map(|a| folder.join(a.file_name()))
        .collect();
    let remove = markers
        .entries
        .iter()
        .filter(|(kind, raw, _)| {
            remove
                .iter()
                .any(|r| r.kind == *kind && same_name(r.name.as_str(), raw))
        })
        .map(|(_, _, file_name)| folder.join(file_name))
        .collect();

    Ok(Plan {
        folder,
        id,
        new_marker,
        new_parent,
        create,
        remove,
    })
}

/// Applies a plan made by [`plan`].
///
/// For a new identifier, follows DESIGN §4: attributes and `..=` first, then
/// `.=` (created exclusively), the commit point. If that fails, the markers
/// this call created are removed again, so no folder is half-managed.
pub fn apply(_root: &Root, plan: &Plan) -> Result<()> {
    let mut created = Vec::new();
    let result = (|| -> Result<()> {
        for f in plan.create.iter().chain(&plan.new_parent) {
            if create_new_if_absent(f)? {
                created.push(f.clone());
            }
        }
        if let Some(marker) = &plan.new_marker {
            create_new(marker)?;
        }
        Ok(())
    })();
    if let Err(err) = result {
        // Only what this call created: hand-made markers are kept.
        for f in &created {
            let _ = fs::remove_file(f);
        }
        return Err(err);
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

/// Renames `folder`'s `..=` marker to name `parent` (or creates it). Does
/// nothing if it already does. Used by `gy mv` and `gy scan`.
pub fn set_parent(folder: &Path, parent: &Id) -> Result<bool> {
    let m = read_markers(folder)?;
    let target = folder.join(parent.parent_marker_name());
    match m.parents.as_slice() {
        [current] if current == parent => Ok(false),
        [current] => {
            let from = folder.join(current.parent_marker_name());
            fs::rename(&from, &target).map_err(io_err(&from))?;
            Ok(true)
        }
        [] => {
            create_new(&target)?;
            Ok(true)
        }
        // Several `..=`: left for `gy scan` to report, never guessed.
        _ => Err(Error::MultipleMarkers {
            folder: folder.to_path_buf(),
        }),
    }
}

/// Whether two names are the same alias or tag: equal slugs, or, when a
/// slug is empty, equal names (an empty slug never matches, SPEC §3.3).
pub(crate) fn same_name(a: &str, b: &str) -> bool {
    let (sa, sb) = (slug(a), slug(b));
    if sa.is_empty() || sb.is_empty() {
        a == b
    } else {
        sa == sb
    }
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

/// Creates an empty marker; returns whether it was created (an existing
/// one is left untouched).
fn create_new_if_absent(path: &Path) -> Result<bool> {
    match create_new(path) {
        Ok(()) => Ok(true),
        Err(Error::Io { source, .. }) if source.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e),
    }
}

/// Creates an empty file, failing if it exists (`O_CREAT|O_EXCL`).
pub(crate) fn create_new(path: &Path) -> Result<()> {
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
mod tests;
