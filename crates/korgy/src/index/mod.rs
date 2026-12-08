//! The local cache (SPEC §6, DESIGN §6–7).
//!
//! A SQLite database per root, at `<cache dir>/korgy/<root id>/index.db`,
//! outside the root. The filesystem is the source of truth: the cache is a
//! per-machine snapshot, rebuilt by [`Index::scan`], and comparing the new
//! snapshot with the previous one is how `gy scan` reports changes made
//! outside Korgy.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, Transaction, params};

use crate::error::{Error, Result};
use crate::id::Id;
use crate::name::Name;
use crate::query::{Fields, Matcher};
use crate::root::Root;
use crate::slug::slug;
use crate::store::{self, Attr, AttrKind, Plan};

/// What `gy get folder` asks the cache (SPEC §5.1).
#[derive(Debug, Clone, Default)]
pub struct Search {
    /// `QUERY`; `None` lists every folder.
    pub matcher: Option<Matcher>,
    /// What `QUERY` is compared with.
    pub fields: Fields,
    /// `-t`: tags every result must carry itself (by slug; not inherited).
    pub tags: Vec<Name>,
    /// `--under`: only strict descendants of this root-relative folder.
    pub under: Option<PathBuf>,
    /// `--max-depth`: depth below the root, or below `under`.
    pub max_depth: Option<usize>,
}

/// A folder found by [`Index::search`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    /// Root-relative path.
    pub path: PathBuf,
    pub name: String,
    pub id: Option<Id>,
    /// Aliases and tags, sorted by slug.
    pub aliases: Vec<String>,
    pub tags: Vec<String>,
    /// Modification time at the last scan (seconds since the Unix epoch).
    pub mtime: i64,
    /// What matched `QUERY`, if one was given.
    pub matched: Option<Matched>,
}

/// The first field that matched, in the order name, alias, tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Matched {
    pub field: AttrField,
    pub value: String,
}

/// A searchable field of a folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttrField {
    Name,
    Alias,
    Tag,
}

mod walk;

pub use walk::{Folder, Snapshot, walk};

/// Version of the database schema. On a mismatch the cache is rebuilt
/// rather than migrated: it is disposable (DESIGN §6).
pub const SCHEMA_VERSION: i64 = 1;

const SCHEMA: &str = "
    DROP TABLE IF EXISTS folder;
    DROP TABLE IF EXISTS attr;
    CREATE TABLE folder (
        rowid INTEGER PRIMARY KEY,
        path BLOB NOT NULL UNIQUE,
        parent INTEGER,
        name TEXT NOT NULL,
        name_slug TEXT NOT NULL,
        mtime INTEGER NOT NULL,
        id TEXT
    );
    CREATE INDEX folder_id ON folder (id);
    CREATE TABLE attr (
        id TEXT NOT NULL,
        kind TEXT NOT NULL CHECK (kind IN ('alias', 'tag')),
        value TEXT NOT NULL,
        slug TEXT NOT NULL,
        PRIMARY KEY (id, kind, slug)
    );
    CREATE INDEX attr_slug ON attr (kind, slug);
    DELETE FROM meta;
";

/// An open cache database.
pub struct Index {
    conn: Connection,
    lock_path: PathBuf,
}

impl Index {
    /// Where the cache of the root with identifier `root_id` lives, under
    /// the user's cache directory `cache_home`.
    pub fn path_for(cache_home: &Path, root_id: &Id) -> PathBuf {
        cache_home
            .join("korgy")
            .join(root_id.as_str())
            .join("index.db")
    }

    /// Opens (or creates) the database at `path`. A database with another
    /// schema version is emptied, to be rebuilt by the next scan.
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(|source| Error::Io {
                path: dir.to_path_buf(),
                source,
            })?;
        }
        let conn = Connection::open(path)?;
        // WAL: readers never block, and are never blocked by the writer.
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
        )?;
        let version: Option<i64> = conn
            .query_row(
                "SELECT CAST(value AS INTEGER) FROM meta WHERE key = 'schema_version'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        if version != Some(SCHEMA_VERSION) {
            conn.execute_batch(SCHEMA)?;
            conn.execute(
                "INSERT INTO meta (key, value) VALUES ('schema_version', ?1)",
                [SCHEMA_VERSION.to_string()],
            )?;
        }
        Ok(Self {
            conn,
            lock_path: path.with_extension("lock"),
        })
    }

    /// When the cache was last filled by a scan; `None` if never.
    pub fn last_scan(&self) -> Result<Option<SystemTime>> {
        let secs: Option<i64> = self
            .conn
            .query_row(
                "SELECT CAST(value AS INTEGER) FROM meta WHERE key = 'last_scan'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        Ok(secs
            .and_then(|s| u64::try_from(s).ok())
            .map(|s| UNIX_EPOCH + Duration::from_secs(s)))
    }

    /// Reads the filesystem, replaces the cache with it, and reports what
    /// changed since the previous scan.
    ///
    /// With `full`, or without a previous scan, nothing is compared: the
    /// report lists only the problems found (duplicates, orphans, …).
    pub fn scan(&mut self, root: &Root, full: bool) -> Result<Report> {
        // One writer at a time (DESIGN §6); released when `_lock` drops.
        let lock = fs::File::create(&self.lock_path).map_err(|source| Error::Io {
            path: self.lock_path.clone(),
            source,
        })?;
        lock.lock().map_err(|source| Error::Io {
            path: self.lock_path.clone(),
            source,
        })?;
        let _lock = lock;

        let snap = walk(root)?;
        let compare = !full && self.last_scan()?.is_some();
        let tx = self.conn.transaction()?;
        let previous = if compare {
            Some(Previous::load(&tx)?)
        } else {
            None
        };
        store_snapshot(&tx, &snap)?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        tx.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('last_scan', ?1)",
            [now.to_string()],
        )?;
        tx.commit()?;
        Ok(Report::new(previous.as_ref(), &snap))
    }

    /// Identifiers with alias `name` (by slug), according to the cache.
    pub fn alias_ids(&self, name: &Name) -> Result<Vec<Id>> {
        let slug = slug(name.as_str());
        let (sql, key) = if slug.is_empty() {
            // An empty slug never matches: compare names exactly.
            (
                "SELECT DISTINCT id FROM attr WHERE kind = 'alias' AND value = ?1 ORDER BY id",
                name.as_str().to_owned(),
            )
        } else {
            (
                "SELECT DISTINCT id FROM attr WHERE kind = 'alias' AND slug = ?1 ORDER BY id",
                slug,
            )
        };
        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt.query_map([key], |row| row.get::<_, String>(0))?;
        let mut ids = Vec::new();
        for row in rows {
            if let Ok(id) = Id::parse(&row?) {
                ids.push(id);
            }
        }
        Ok(ids)
    }

    /// Root-relative paths of the folders with identifier `id`, according
    /// to the cache (more than one when the identifier is duplicated).
    pub fn paths_of(&self, id: &Id) -> Result<Vec<PathBuf>> {
        let mut stmt = self
            .conn
            .prepare("SELECT path FROM folder WHERE id = ?1 ORDER BY path")?;
        let rows = stmt.query_map([id.as_str()], |row| row.get::<_, Vec<u8>>(0))?;
        rows.map(|r| Ok(bytes_to_path(r?))).collect()
    }

    /// Records a change made by `gy` (SPEC §6: "changes made through `gy`
    /// update the filesystem and the cache together"), so the next scan
    /// does not report it as made outside Korgy.
    ///
    /// Does nothing if the cache was never filled: the first scan will.
    pub fn record_change(
        &mut self,
        root: &Root,
        plan: &Plan,
        add: &[Attr],
        remove: &[Attr],
    ) -> Result<()> {
        let Some(id) = &plan.id else { return Ok(()) };
        if self.last_scan()?.is_none() {
            return Ok(());
        }
        let tx = self.conn.transaction()?;
        if plan.new_marker.is_some() {
            let rel = plan
                .folder
                .strip_prefix(root.path())
                .unwrap_or(&plan.folder);
            let updated = tx.execute(
                "UPDATE folder SET id = ?1 WHERE path = ?2",
                params![id.as_str(), path_to_bytes(rel)],
            )?;
            if updated == 0 {
                // A folder created since the last scan.
                let parent: Option<i64> = match rel.parent() {
                    Some(p) => tx
                        .query_row(
                            "SELECT rowid FROM folder WHERE path = ?1",
                            [path_to_bytes(p)],
                            |row| row.get(0),
                        )
                        .optional()?,
                    None => None,
                };
                let name = rel
                    .file_name()
                    .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                tx.execute(
                    "INSERT INTO folder (path, parent, name, name_slug, mtime, id)
                     VALUES (?1, ?2, ?3, ?4, 0, ?5)",
                    params![path_to_bytes(rel), parent, name, slug(&name), id.as_str()],
                )?;
            }
        }
        for a in add {
            tx.execute(
                "INSERT OR IGNORE INTO attr (id, kind, value, slug) VALUES (?1, ?2, ?3, ?4)",
                params![
                    id.as_str(),
                    kind_str(a.kind),
                    a.stored_name(),
                    slug(a.name.as_str())
                ],
            )?;
        }
        for r in remove {
            let s = slug(r.name.as_str());
            if s.is_empty() {
                tx.execute(
                    "DELETE FROM attr WHERE id = ?1 AND kind = ?2 AND value = ?3",
                    params![id.as_str(), kind_str(r.kind), r.name.as_str()],
                )?;
            } else {
                tx.execute(
                    "DELETE FROM attr WHERE id = ?1 AND kind = ?2 AND slug = ?3",
                    params![id.as_str(), kind_str(r.kind), s],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }
}

impl Index {
    /// Finds folders (the root itself excluded), sorted by path.
    ///
    /// Reads the cache only; the caller scans first if it was never filled.
    /// Matching runs in Rust over precomputed slugs (DESIGN §6 allows an
    /// FTS index later if this is too slow).
    pub fn search(&self, search: &Search) -> Result<Vec<Hit>> {
        // (value, slug) of each identifier's aliases and tags.
        type Attrs = (Vec<(String, String)>, Vec<(String, String)>);
        let mut attrs: BTreeMap<String, Attrs> = BTreeMap::new();
        let mut stmt = self
            .conn
            .prepare("SELECT id, kind, value, slug FROM attr ORDER BY slug, value")?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?;
        for row in rows {
            let (id, kind, value, slug) = row?;
            let entry = attrs.entry(id).or_default();
            match parse_kind(&kind) {
                Some(AttrKind::Alias) => entry.0.push((value, slug)),
                Some(AttrKind::Tag) => entry.1.push((value, slug)),
                None => {}
            }
        }

        let required: Vec<String> = search.tags.iter().map(|t| slug(t.as_str())).collect();
        let base = search.under.as_deref().unwrap_or(Path::new(""));
        let empty: Attrs = (Vec::new(), Vec::new());

        let mut hits = Vec::new();
        let mut stmt = self.conn.prepare(
            "SELECT path, name, name_slug, mtime, id FROM folder
             WHERE length(path) > 0 ORDER BY path",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, Vec<u8>>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, Option<String>>(4)?,
            ))
        })?;
        for row in rows {
            let (path, name, name_slug, mtime, id) = row?;
            let path = bytes_to_path(path);

            let Ok(below) = path.strip_prefix(base) else {
                continue;
            };
            let depth = below.components().count();
            if depth == 0 || search.max_depth.is_some_and(|max| depth > max) {
                continue;
            }

            let (aliases, tags) = id.as_ref().and_then(|id| attrs.get(id)).unwrap_or(&empty);
            // Empty slugs never match (SPEC §3.3).
            if !required
                .iter()
                .all(|r| !r.is_empty() && tags.iter().any(|(_, s)| s == r))
            {
                continue;
            }

            let matched = match &search.matcher {
                None => None,
                Some(m) => {
                    let f = search.fields;
                    let found = (f.name && m.matches(&name, Some(&name_slug)))
                        .then(|| (AttrField::Name, name.clone()))
                        .or_else(|| {
                            f.alias
                                .then(|| first_match(m, aliases, AttrField::Alias))
                                .flatten()
                        })
                        .or_else(|| {
                            f.tag
                                .then(|| first_match(m, tags, AttrField::Tag))
                                .flatten()
                        });
                    match found {
                        Some((field, value)) => Some(Matched { field, value }),
                        None => continue,
                    }
                }
            };

            hits.push(Hit {
                path,
                name,
                id: id.and_then(|id| Id::parse(&id).ok()),
                aliases: aliases.iter().map(|(v, _)| v.clone()).collect(),
                tags: tags.iter().map(|(v, _)| v.to_lowercase()).collect(),
                mtime,
                matched,
            });
        }
        Ok(hits)
    }
}

/// A tag and how many folders carry it (SPEC §5.5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagCount {
    /// The tag's spelling (the first one, by byte order, if several).
    pub name: String,
    pub slug: String,
    /// Folders carrying it; metadata without a folder is not counted.
    pub folders: usize,
}

/// An alias and the folder that has it (SPEC §5.5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AliasEntry {
    pub name: String,
    pub slug: String,
    pub id: Id,
    /// Root-relative; `None` if no folder has the identifier (orphaned).
    pub path: Option<PathBuf>,
    /// Whether the alias (by slug) points to more than one folder.
    pub duplicate: bool,
}

impl Index {
    /// Every tag carried by a folder, sorted by slug.
    pub fn tags(&self) -> Result<Vec<TagCount>> {
        let mut stmt = self.conn.prepare(
            "SELECT min(a.value), a.slug, count(DISTINCT f.rowid)
             FROM attr a JOIN folder f ON f.id = a.id
             WHERE a.kind = 'tag'
             GROUP BY a.slug ORDER BY a.slug",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(TagCount {
                name: row.get::<_, String>(0)?.to_lowercase(),
                slug: row.get(1)?,
                folders: row.get::<_, i64>(2)?.try_into().unwrap_or(0),
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Every alias with its folder, sorted by slug then path; aliases
    /// pointing to several folders are flagged (SPEC §5.5).
    pub fn aliases(&self) -> Result<Vec<AliasEntry>> {
        let mut stmt = self.conn.prepare(
            "SELECT a.value, a.slug, a.id, f.path
             FROM attr a LEFT JOIN folder f ON f.id = a.id
             WHERE a.kind = 'alias'
             ORDER BY a.slug, f.path",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<Vec<u8>>>(3)?,
            ))
        })?;
        let mut entries = Vec::new();
        for row in rows {
            let (name, slug, id, path) = row?;
            if let Ok(id) = Id::parse(&id) {
                entries.push(AliasEntry {
                    name,
                    slug,
                    id,
                    path: path.map(bytes_to_path),
                    duplicate: false,
                });
            }
        }
        // An empty slug never matches, so it is never a duplicate.
        let mut folders: BTreeMap<&str, usize> = BTreeMap::new();
        for e in &entries {
            if !e.slug.is_empty() && e.path.is_some() {
                *folders.entry(&e.slug).or_default() += 1;
            }
        }
        let duplicated: BTreeSet<String> = folders
            .into_iter()
            .filter(|(_, n)| *n > 1)
            .map(|(s, _)| s.to_owned())
            .collect();
        for e in &mut entries {
            e.duplicate = duplicated.contains(&e.slug);
        }
        Ok(entries)
    }
}

fn first_match(
    m: &Matcher,
    values: &[(String, String)],
    field: AttrField,
) -> Option<(AttrField, String)> {
    values
        .iter()
        .find(|(v, s)| m.matches(v, Some(s)))
        .map(|(v, _)| {
            // Tags are shown in lower case, even if made by hand otherwise.
            let shown = if field == AttrField::Tag {
                v.to_lowercase()
            } else {
                v.clone()
            };
            (field, shown)
        })
}

impl Index {
    /// Records `gy mv` of the folder at root-relative `old` to `new`, in
    /// the same root: the folder and everything below it change path.
    /// A folder the target replaced (an empty directory) is dropped.
    pub fn record_move(&mut self, old: &Path, new: &Path) -> Result<()> {
        if self.last_scan()?.is_none() {
            return Ok(());
        }
        let tx = self.conn.transaction()?;
        let rows = folder_rows(&tx)?;
        // The replaced target, if any.
        for (rowid, path) in &rows {
            if path.starts_with(new) && !path.starts_with(old) {
                tx.execute("DELETE FROM folder WHERE rowid = ?1", [rowid])?;
            }
        }
        for (rowid, path) in &rows {
            if let Ok(rest) = path.strip_prefix(old) {
                let moved = new.join(rest);
                tx.execute(
                    "UPDATE folder SET path = ?1 WHERE rowid = ?2",
                    params![path_to_bytes(&moved), rowid],
                )?;
            }
        }
        // The moved folder itself: new parent and name.
        let parent: Option<i64> = match new.parent() {
            Some(p) => tx
                .query_row(
                    "SELECT rowid FROM folder WHERE path = ?1",
                    [path_to_bytes(p)],
                    |row| row.get(0),
                )
                .optional()?,
            None => None,
        };
        let name = new
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        tx.execute(
            "UPDATE folder SET parent = ?1, name = ?2, name_slug = ?3 WHERE path = ?4",
            params![parent, name, slug(&name), path_to_bytes(new)],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Records that the folder at root-relative `old` left this root
    /// (`gy mv` to another root or out of every root). `moved_ids` are the
    /// identifiers whose metadata left with it.
    pub fn record_removal(&mut self, old: &Path, moved_ids: &[Id]) -> Result<()> {
        if self.last_scan()?.is_none() {
            return Ok(());
        }
        let tx = self.conn.transaction()?;
        for (rowid, path) in folder_rows(&tx)? {
            if path.starts_with(old) {
                tx.execute("DELETE FROM folder WHERE rowid = ?1", [rowid])?;
            }
        }
        for id in moved_ids {
            tx.execute("DELETE FROM attr WHERE id = ?1", [id.as_str()])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Records the folder at root-relative `new`, and everything below it,
    /// arriving in this root (`gy mv` from elsewhere): folders as a scan
    /// would see them, and the metadata of their identifiers.
    pub fn record_import(&mut self, root: &Root, new: &Path) -> Result<()> {
        if self.last_scan()?.is_none() {
            return Ok(());
        }
        let tx = self.conn.transaction()?;
        let mut stack = vec![new.to_path_buf()];
        while let Some(rel) = stack.pop() {
            let abs = root.path().join(&rel);
            let Ok(entries) = fs::read_dir(&abs) else {
                continue;
            };
            let mut markers = Vec::new();
            for e in entries.filter_map(|e| e.ok()) {
                let name = e.file_name();
                match crate::id::parse_marker(&name) {
                    Some(Ok(id)) => markers.push(id),
                    Some(Err(_)) => {}
                    None => {
                        let is_dir = e.file_type().is_ok_and(|t| t.is_dir());
                        if is_dir
                            && name != crate::root::KORGY_DIR
                            && !e.path().join(crate::root::KORGY_DIR).is_dir()
                        {
                            stack.push(rel.join(&name));
                        }
                    }
                }
            }
            let parent: Option<i64> = match rel.parent() {
                Some(p) => tx
                    .query_row(
                        "SELECT rowid FROM folder WHERE path = ?1",
                        [path_to_bytes(p)],
                        |row| row.get(0),
                    )
                    .optional()?,
                None => None,
            };
            let name = rel
                .file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            let mtime = fs::metadata(&abs)
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .and_then(|d| i64::try_from(d.as_secs()).ok())
                .unwrap_or(0);
            let id = match markers.as_slice() {
                [id] => Some(id),
                _ => None,
            };
            tx.execute(
                "INSERT OR REPLACE INTO folder (path, parent, name, name_slug, mtime, id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    path_to_bytes(&rel),
                    parent,
                    name,
                    slug(&name),
                    mtime,
                    id.map(Id::as_str)
                ],
            )?;
            if let Some(id) = id {
                let meta = store::read_metadata(root, id)?;
                let attrs = meta
                    .aliases
                    .iter()
                    .map(|n| (AttrKind::Alias, n))
                    .chain(meta.tags.iter().map(|n| (AttrKind::Tag, n)));
                for (kind, n) in attrs {
                    tx.execute(
                        "INSERT OR IGNORE INTO attr (id, kind, value, slug) VALUES (?1, ?2, ?3, ?4)",
                        params![id.as_str(), kind_str(kind), n.as_str(), slug(n.as_str())],
                    )?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Forgets the metadata of `id` after `gy scan --prune` removed it.
    pub fn forget(&mut self, id: &Id) -> Result<()> {
        self.conn
            .execute("DELETE FROM attr WHERE id = ?1", [id.as_str()])?;
        Ok(())
    }
}

/// Finds the folder with alias `name` (DESIGN §8). Returns its absolute
/// path.
///
/// Looks the alias up in the cache, scanning first if the cache was never
/// filled (SPEC §6). If the cache does not know the alias, the metadata
/// store is read again, since the alias may have been added elsewhere. The
/// folder found must still carry the identifier: otherwise it moved since
/// the last scan, and the caller is asked to run `gy scan` rather than act
/// on the wrong folder.
pub fn resolve_alias(index: &mut Index, root: &Root, name: &Name) -> Result<PathBuf> {
    if index.last_scan()?.is_none() {
        index.scan(root, true)?;
    }
    let mut ids = index.alias_ids(name)?;
    if ids.is_empty() {
        ids = store::alias_owners(root, name)?;
    }
    let id = match ids.as_slice() {
        [] => {
            return Err(Error::AliasNotFound {
                name: name.to_string(),
            });
        }
        [id] => id,
        _ => {
            return Err(Error::AmbiguousAlias {
                name: name.to_string(),
                ids,
            });
        }
    };
    let paths = index.paths_of(id)?;
    let rel = match paths.as_slice() {
        [] => {
            return Err(Error::StaleCache {
                name: name.to_string(),
            });
        }
        [rel] => rel,
        _ => {
            return Err(Error::AmbiguousAlias {
                name: name.to_string(),
                ids: vec![id.clone(); paths.len()],
            });
        }
    };
    let folder = root.path().join(rel);
    match store::folder_id(&folder) {
        Ok(Some(found)) if found == *id => Ok(folder),
        _ => Err(Error::StaleCache {
            name: name.to_string(),
        }),
    }
}

/// Replaces the folder and attr tables with `snap`.
fn store_snapshot(tx: &Transaction<'_>, snap: &Snapshot) -> Result<()> {
    tx.execute_batch("DELETE FROM folder; DELETE FROM attr;")?;
    let mut rowids: BTreeMap<&Path, i64> = BTreeMap::new();
    {
        let mut insert = tx.prepare(
            "INSERT INTO folder (path, parent, name, name_slug, mtime, id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?;
        for f in &snap.folders {
            let parent = f.path.parent().and_then(|p| rowids.get(p)).copied();
            // Several markers: no identifier until `gy scan` resolves them.
            let id = match f.markers.as_slice() {
                [id] => Some(id.as_str()),
                _ => None,
            };
            insert.execute(params![
                path_to_bytes(&f.path),
                parent,
                f.name,
                slug(&f.name),
                f.mtime,
                id
            ])?;
            rowids.insert(&f.path, tx.last_insert_rowid());
        }
    }
    let mut insert =
        tx.prepare("INSERT OR IGNORE INTO attr (id, kind, value, slug) VALUES (?1, ?2, ?3, ?4)")?;
    for (id, meta) in &snap.metadata {
        let attrs = meta
            .aliases
            .iter()
            .map(|n| (AttrKind::Alias, n))
            .chain(meta.tags.iter().map(|n| (AttrKind::Tag, n)));
        for (kind, name) in attrs {
            insert.execute(params![
                id.as_str(),
                kind_str(kind),
                name.as_str(),
                slug(name.as_str())
            ])?;
        }
    }
    Ok(())
}

/// The previous snapshot, as far as change detection needs it.
struct Previous {
    /// Paths of each identifier.
    paths: BTreeMap<Id, Vec<PathBuf>>,
    /// Attributes, by (identifier, kind, slug), with their spelling.
    attrs: BTreeMap<(Id, AttrKind, String), String>,
}

impl Previous {
    fn load(tx: &Transaction<'_>) -> Result<Self> {
        let mut paths: BTreeMap<Id, Vec<PathBuf>> = BTreeMap::new();
        let mut stmt = tx.prepare("SELECT id, path FROM folder WHERE id IS NOT NULL")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Vec<u8>>(1)?))
        })?;
        for row in rows {
            let (id, path) = row?;
            // Rows written by an older `gy` may be invalid: skip them.
            if let Ok(id) = Id::parse(&id) {
                paths.entry(id).or_default().push(bytes_to_path(path));
            }
        }
        let mut attrs = BTreeMap::new();
        let mut stmt = tx.prepare("SELECT id, kind, value, slug FROM attr")?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?;
        for row in rows {
            let (id, kind, value, slug) = row?;
            if let (Ok(id), Some(kind)) = (Id::parse(&id), parse_kind(&kind)) {
                attrs.insert((id, kind, slug), value);
            }
        }
        Ok(Self { paths, attrs })
    }
}

/// What `gy scan` found. Paths are relative to the root.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Report {
    /// Number of folders in the root, the root included.
    pub folders: usize,
    /// Whether the scan was compared with a previous one; if not, the
    /// change lists below are empty.
    pub compared: bool,

    /// Changes since the previous scan, made outside Korgy.
    pub moved: Vec<Moved>,
    pub deleted: Vec<Deleted>,
    pub attrs_added: Vec<AttrChange>,
    pub attrs_removed: Vec<AttrChange>,

    /// Problems in the current state.
    pub duplicates: Vec<Duplicate>,
    pub multiple_markers: Vec<PathBuf>,
    pub invalid_markers: Vec<PathBuf>,
    /// Identifiers with metadata but no folder.
    pub orphans: Vec<Id>,
    pub alias_conflicts: Vec<AliasConflict>,
    pub nested_roots: Vec<PathBuf>,
    pub unreadable: Vec<PathBuf>,
}

/// A folder found at a new path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Moved {
    pub id: Id,
    pub from: PathBuf,
    pub to: PathBuf,
}

/// A folder no longer found; its metadata, if any, is orphaned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deleted {
    pub id: Id,
    pub path: PathBuf,
}

/// An attribute file added or removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttrChange {
    pub id: Id,
    pub kind: AttrKind,
    pub name: String,
}

/// One identifier in several folders, typically after a copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Duplicate {
    pub id: Id,
    pub paths: Vec<PathBuf>,
}

/// One alias (by slug) on several folders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AliasConflict {
    pub slug: String,
    pub ids: Vec<Id>,
}

impl Report {
    /// Whether there is nothing to report besides the folder count.
    pub fn is_clean(&self) -> bool {
        *self
            == Self {
                folders: self.folders,
                compared: self.compared,
                ..Self::default()
            }
    }

    fn new(previous: Option<&Previous>, snap: &Snapshot) -> Self {
        let mut report = Self {
            folders: snap.folders.len(),
            compared: previous.is_some(),
            nested_roots: snap.nested_roots.clone(),
            unreadable: snap.unreadable.clone(),
            ..Self::default()
        };

        let mut paths: BTreeMap<&Id, Vec<&Path>> = BTreeMap::new();
        for f in &snap.folders {
            for id in &f.markers {
                paths.entry(id).or_default().push(&f.path);
            }
            if f.markers.len() > 1 {
                report.multiple_markers.push(f.path.clone());
            }
            for name in &f.invalid_markers {
                report.invalid_markers.push(f.path.join(name));
            }
        }
        for (id, p) in &paths {
            if p.len() > 1 {
                report.duplicates.push(Duplicate {
                    id: (*id).clone(),
                    paths: p.iter().map(|p| p.to_path_buf()).collect(),
                });
            }
        }

        let mut aliases: BTreeMap<String, BTreeSet<&Id>> = BTreeMap::new();
        for (id, meta) in &snap.metadata {
            if !paths.contains_key(id) {
                report.orphans.push(id.clone());
            }
            for a in &meta.aliases {
                let s = slug(a.as_str());
                if !s.is_empty() {
                    aliases.entry(s).or_default().insert(id);
                }
            }
        }
        for (slug, ids) in aliases {
            if ids.len() > 1 {
                report.alias_conflicts.push(AliasConflict {
                    slug,
                    ids: ids.into_iter().cloned().collect(),
                });
            }
        }

        if let Some(prev) = previous {
            for (id, old) in &prev.paths {
                match (old.as_slice(), paths.get(id).map(Vec::as_slice)) {
                    (_, None) => {
                        for path in old {
                            report.deleted.push(Deleted {
                                id: id.clone(),
                                path: path.clone(),
                            });
                        }
                    }
                    ([from], Some([to])) if from != to => report.moved.push(Moved {
                        id: id.clone(),
                        from: from.clone(),
                        to: to.to_path_buf(),
                    }),
                    _ => {}
                }
            }

            let mut current = BTreeMap::new();
            for (id, meta) in &snap.metadata {
                let attrs = meta
                    .aliases
                    .iter()
                    .map(|n| (AttrKind::Alias, n))
                    .chain(meta.tags.iter().map(|n| (AttrKind::Tag, n)));
                for (kind, name) in attrs {
                    current
                        .entry((id.clone(), kind, slug(name.as_str())))
                        .or_insert_with(|| name.to_string());
                }
            }
            let change = |((id, kind, _), name): (&(Id, AttrKind, String), &String)| AttrChange {
                id: id.clone(),
                kind: *kind,
                name: name.clone(),
            };
            report.attrs_added = current
                .iter()
                .filter(|(k, _)| !prev.attrs.contains_key(*k))
                .map(change)
                .collect();
            report.attrs_removed = prev
                .attrs
                .iter()
                .filter(|(k, _)| !current.contains_key(*k))
                .map(change)
                .collect();
        }
        report
    }
}

/// Every folder row: rowid and root-relative path.
fn folder_rows(tx: &Transaction<'_>) -> Result<Vec<(i64, PathBuf)>> {
    let mut stmt = tx.prepare("SELECT rowid, path FROM folder")?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, Vec<u8>>(1)?))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (rowid, path) = row?;
        out.push((rowid, bytes_to_path(path)));
    }
    Ok(out)
}

fn kind_str(kind: AttrKind) -> &'static str {
    match kind {
        AttrKind::Alias => "alias",
        AttrKind::Tag => "tag",
    }
}

fn parse_kind(s: &str) -> Option<AttrKind> {
    match s {
        "alias" => Some(AttrKind::Alias),
        "tag" => Some(AttrKind::Tag),
        _ => None,
    }
}

/// Paths are stored as raw bytes, so non-UTF-8 names survive (DESIGN §1).
#[cfg(unix)]
fn path_to_bytes(path: &Path) -> &[u8] {
    use std::os::unix::ffi::OsStrExt;
    path.as_os_str().as_bytes()
}

#[cfg(unix)]
fn bytes_to_path(bytes: Vec<u8>) -> PathBuf {
    use std::os::unix::ffi::OsStringExt;
    PathBuf::from(OsString::from_vec(bytes))
}

#[cfg(not(unix))]
fn path_to_bytes(path: &Path) -> &[u8] {
    path.as_os_str().as_encoded_bytes()
}

#[cfg(not(unix))]
fn bytes_to_path(bytes: Vec<u8>) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(test)]
mod tests;
