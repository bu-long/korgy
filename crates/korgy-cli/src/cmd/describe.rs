//! `gy describe folder <REF>` (SPEC §5.2).
//!
//! Reads the folder and its metadata from the filesystem, so the answer is
//! always current; the cache is only used to resolve `@alias` and to name
//! the folders an alias conflicts with.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use korgy::id::Id;
use korgy::name::Name;
use korgy::root::{KORGY_DIR, Root};
use korgy::slug::slug;
use korgy::store;

use super::{Context, Warning, edit, relative};
use crate::cli::{DescribeArgs, OutputFormat};
use crate::error::CliError;

/// Everything `gy describe folder` shows.
#[derive(Debug, PartialEq, Eq)]
pub struct Described {
    pub name: String,
    /// Root-relative; empty for the root itself.
    pub path: PathBuf,
    pub absolute: PathBuf,
    pub id: Option<Id>,
    pub aliases: Vec<String>,
    /// In lower case (SPEC §3.2).
    pub tags: Vec<String>,
    /// Direct sub-folders and other entries, `.=` markers excluded.
    pub folders: usize,
    pub files: usize,
    /// Seconds since the Unix epoch.
    pub modified: i64,
    /// Aliases that other folders also have.
    pub conflicts: Vec<Conflict>,
    /// Problems with the folder's identity or metadata, in words.
    pub problems: Vec<String>,
    pub format: OutputFormat,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    pub alias: String,
    /// The other folders: identifier (if managed) and root-relative path.
    pub others: Vec<(Option<Id>, PathBuf)>,
}

pub fn run(ctx: &Context, args: &DescribeArgs) -> Result<(Described, Vec<Warning>), CliError> {
    let root = ctx.root()?;
    let mut warnings = Vec::new();
    let resolved = edit::resolve(ctx, &root, &args.reference, &mut warnings)?;
    let absolute = fs::canonicalize(&resolved).map_err(|source| korgy::Error::Io {
        path: resolved.clone(),
        source,
    })?;
    if !absolute.starts_with(root.path()) {
        return Err(korgy::Error::NotInRoot { path: absolute }.into());
    }
    let meta = fs::metadata(&absolute).map_err(|source| korgy::Error::Io {
        path: absolute.clone(),
        source,
    })?;
    if !meta.is_dir() {
        return Err(korgy::Error::NotADirectory { path: absolute }.into());
    }

    let path = relative(&root, &absolute).to_path_buf();
    let name = absolute
        .file_name()
        .map_or_else(|| "/".to_owned(), |n| n.to_string_lossy().into_owned());
    let mut problems = Vec::new();

    // A folder with broken markers is still described, with the problem.
    let id = match store::folder_id(&absolute) {
        Ok(id) => id,
        Err(e @ (korgy::Error::MultipleMarkers { .. } | korgy::Error::InvalidMarker { .. })) => {
            problems.push(e.to_string());
            None
        }
        Err(e) => return Err(e.into()),
    };
    let markers = store::read_markers(&absolute)?;
    for f in &markers.ignored {
        problems.push(format!(
            "invalid alias or tag marker: {}",
            f.to_string_lossy()
        ));
    }
    if markers.parents.len() > 1 {
        problems.push("several ..= parent markers".to_owned());
    }
    // A managed folder's ..= should name its nearest managed ancestor
    // (the root names itself).
    if let (Some(_), Some(named)) = (&id, markers.parent()) {
        let expected = if absolute == root.path() {
            id.clone()
        } else {
            store::nearest_managed_ancestor(&root, &absolute)?
        };
        if let Some(expected) = expected
            && &expected != named
        {
            problems.push(format!(
                "its ..= names {named}, but its nearest managed ancestor is {expected} \
                 (moved outside gy; `gy scan` corrects it)"
            ));
        }
    }

    let conflicts = conflicts(&root, &absolute, &markers.aliases)?;
    let (folders, files) = count(&absolute, path.as_os_str().is_empty(), args.all);

    Ok((
        Described {
            name,
            path,
            absolute,
            id,
            aliases: markers.aliases.iter().map(ToString::to_string).collect(),
            tags: markers
                .tags
                .iter()
                .map(|t| t.as_str().to_lowercase())
                .collect(),
            folders,
            files,
            modified: meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .and_then(|d| i64::try_from(d.as_secs()).ok())
                .unwrap_or(0),
            conflicts,
            problems,
            format: args.output,
        },
        warnings,
    ))
}

/// The folder's aliases that other folders also have, read from the tree
/// itself (aliases live in the folders), in one walk.
fn conflicts(root: &Root, folder: &Path, aliases: &[Name]) -> Result<Vec<Conflict>, CliError> {
    if aliases.is_empty() {
        return Ok(Vec::new());
    }
    let snap = korgy::index::walk(root)?;
    let mut found = Vec::new();
    for alias in aliases {
        let wanted = slug(alias.as_str());
        let others: Vec<(Option<Id>, PathBuf)> = snap
            .folders
            .iter()
            .filter(|f| root.path().join(&f.path) != folder)
            .filter(|f| f.markers.aliases.iter().any(|a| slug(a.as_str()) == wanted))
            .map(|f| (f.markers.id().cloned(), f.path.clone()))
            .collect();
        if !others.is_empty() {
            found.push(Conflict {
                alias: alias.to_string(),
                others,
            });
        }
    }
    Ok(found)
}

/// Direct sub-folders and other entries of `dir`. As `ls` does, names
/// starting with `.` are hidden unless `all`. Identity markers and the
/// root's `.korgy/` are never content. Symbolic links count as entries,
/// not folders, like `gy scan` (which never follows them).
fn count(dir: &Path, is_root: bool, all: bool) -> (usize, usize) {
    let Ok(entries) = fs::read_dir(dir) else {
        return (0, 0);
    };
    let (mut folders, mut files) = (0, 0);
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name();
        let is_marker = entry.file_type().is_ok_and(|t| t.is_file())
            && store::parse_marker_name(&name).is_some();
        if is_marker || (is_root && name == KORGY_DIR) {
            continue;
        }
        if !all && name.as_encoded_bytes().starts_with(b".") {
            continue;
        }
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            folders += 1;
        } else {
            files += 1;
        }
    }
    (folders, files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::FolderResource;
    use crate::cmd::STALE_AFTER;
    use korgy::ErrorKind;
    use korgy::name::Name;
    use korgy::store::Attr;
    use tempfile::TempDir;

    struct Fixture {
        _tmp: TempDir,
        _cache: TempDir,
        ctx: Context,
        root: Root,
    }

    fn fixture(dirs: &[&str]) -> Fixture {
        let tmp = TempDir::new().unwrap();
        let cache = TempDir::new().unwrap();
        let base = fs::canonicalize(tmp.path()).unwrap();
        let root = Root::init(&base).unwrap();
        for d in dirs {
            fs::create_dir_all(base.join(d)).unwrap();
        }
        let ctx = Context {
            cwd: base.clone(),
            home: Some(base),
            root: None,
            cache_home: Some(cache.path().to_path_buf()),
            stale_after: STALE_AFTER,
            prompt: None,
            named_root: None,
            config_path: None,
        };
        Fixture {
            _tmp: tmp,
            _cache: cache,
            ctx,
            root,
        }
    }

    impl Fixture {
        fn tag(&self, folder: &str, attrs: &[Attr]) -> Id {
            let plan = store::plan(&self.root, &self.root.path().join(folder), attrs, &[]).unwrap();
            store::apply(&self.root, &plan).unwrap();
            plan.id.unwrap()
        }

        fn describe(&self, reference: &str) -> Result<Described, CliError> {
            self.describe_with(reference, false)
        }

        fn describe_with(&self, reference: &str, all: bool) -> Result<Described, CliError> {
            let args = DescribeArgs {
                resource: FolderResource::Folder,
                reference: PathBuf::from(reference),
                all,
                output: OutputFormat::Text,
            };
            run(&self.ctx, &args).map(|(d, _)| d)
        }
    }

    fn attr(kind: fn(Name) -> Attr, s: &str) -> Attr {
        kind(Name::new(s).unwrap())
    }

    #[test]
    fn describes_a_tagged_folder() {
        let fx = fixture(&["Clients/ACME/2025", "Clients/ACME/2026"]);
        let id = fx.tag(
            "Clients/ACME",
            &[
                attr(Attr::alias, "acme"),
                attr(Attr::tag, "Client"),
                attr(Attr::tag, "active"),
            ],
        );
        let dir = fx.root.path().join("Clients/ACME");
        fs::write(dir.join("notes.txt"), "").unwrap();

        let d = fx.describe("Clients/ACME").unwrap();
        assert_eq!(d.name, "ACME");
        assert_eq!(d.path, PathBuf::from("Clients/ACME"));
        assert_eq!(d.absolute, dir);
        assert_eq!(d.id, Some(id));
        assert_eq!(d.aliases, ["acme"]);
        assert_eq!(d.tags, ["active", "client"]);
        // The .= marker is not counted.
        assert_eq!((d.folders, d.files), (2, 1));
        assert!(d.modified > 0);
        assert!(d.conflicts.is_empty() && d.problems.is_empty());
    }

    #[test]
    fn hidden_entries_count_only_with_all() {
        let fx = fixture(&["a/visible", "a/.git"]);
        let dir = fx.root.path().join("a");
        fs::write(dir.join(".DS_Store"), "").unwrap();
        fs::write(dir.join("notes.txt"), "").unwrap();
        let d = fx.describe("a").unwrap();
        assert_eq!((d.folders, d.files), (1, 1));
        let d = fx.describe_with("a", true).unwrap();
        assert_eq!((d.folders, d.files), (2, 2));
    }

    #[test]
    fn untagged_folder_and_root() {
        let fx = fixture(&["plain/sub"]);
        let d = fx.describe("plain").unwrap();
        assert_eq!(d.id, None);
        assert!(d.aliases.is_empty() && d.tags.is_empty());
        assert_eq!((d.folders, d.files), (1, 0));

        // The root: its .korgy/ is not content.
        let d = fx.describe(".").unwrap();
        assert_eq!(d.path, PathBuf::new());
        assert_eq!((d.folders, d.files), (1, 0));
    }

    #[test]
    fn alias_reference() {
        let fx = fixture(&["Clients/ACME"]);
        fx.tag("Clients/ACME", &[attr(Attr::alias, "acme")]);
        let d = fx.describe("@ACME").unwrap();
        assert_eq!(d.path, PathBuf::from("Clients/ACME"));
    }

    #[test]
    fn alias_conflicts_name_the_other_folder() {
        let fx = fixture(&["a", "b"]);
        fx.tag("a", &[attr(Attr::alias, "acme")]);
        let b = fx.tag("b", &[attr(Attr::tag, "t")]);
        fs::write(fx.root.path().join("b/.@ACME"), "").unwrap();
        // Read from the folders: no cache needed.
        let d = fx.describe("a").unwrap();
        assert_eq!(
            d.conflicts,
            [Conflict {
                alias: "acme".into(),
                others: vec![(Some(b), PathBuf::from("b"))],
            }]
        );
    }

    #[test]
    fn broken_markers_are_described_not_refused() {
        let fx = fixture(&["two"]);
        fs::write(fx.root.path().join("two/.=k3f9x2m7q8ab"), "").unwrap();
        fs::write(fx.root.path().join("two/.=000000000000"), "").unwrap();
        let d = fx.describe("two").unwrap();
        assert_eq!(d.id, None);
        assert_eq!(d.problems.len(), 1);
        assert!(
            d.problems[0].contains("several .= identity markers"),
            "{:?}",
            d.problems
        );
    }

    #[test]
    fn marker_problems_are_described() {
        let fx = fixture(&["a", "b"]);
        fx.tag("a", &[attr(Attr::tag, "x")]);
        fs::write(fx.root.path().join("a/.#"), "").unwrap();
        let d = fx.describe("a").unwrap();
        assert_eq!(d.problems.len(), 1, "{:?}", d.problems);
        // A stale ..=: b becomes managed, then a moves into it by hand.
        let b = fx.tag("b", &[attr(Attr::tag, "y")]);
        fs::rename(fx.root.path().join("a"), fx.root.path().join("b/a")).unwrap();
        let d = fx.describe("b/a").unwrap();
        assert!(
            d.problems.iter().any(|p| p.contains(b.as_str())),
            "{:?}",
            d.problems
        );
    }

    #[test]
    fn errors() {
        let fx = fixture(&[]);
        fs::write(fx.root.path().join("file"), "").unwrap();
        let err = fx.describe("file").unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Usage);
        let err = fx.describe("@nope").unwrap_err();
        assert_eq!(err.kind(), ErrorKind::NotFound);
        let err = fx.describe("missing").unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Failure);
    }
}
