//! `gy describe folder <REF>` (SPEC §5.2).
//!
//! Reads the folder and its metadata from the filesystem, so the answer is
//! always current; the cache is only used to resolve `@alias` and to name
//! the folders an alias conflicts with.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use korgy::id::{self, Id};
use korgy::root::{KORGY_DIR, Root};
use korgy::store::{self, Metadata};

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
    /// The other folders: identifier, and root-relative path if the cache
    /// knows it.
    pub others: Vec<(Id, Option<PathBuf>)>,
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
    let metadata = match &id {
        Some(id) => store::read_metadata(&root, id)?,
        None => Metadata::default(),
    };
    for f in &metadata.ignored {
        problems.push(format!(
            "unexpected entry in its metadata directory: {}",
            f.to_string_lossy()
        ));
    }

    let conflicts = match &id {
        Some(id) => conflicts(ctx, &root, id, &metadata)?,
        None => Vec::new(),
    };
    let (folders, files) = count(&absolute, path.as_os_str().is_empty(), args.all);

    Ok((
        Described {
            name,
            path,
            absolute,
            id,
            aliases: metadata.aliases.iter().map(ToString::to_string).collect(),
            tags: metadata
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

/// The folder's aliases that other identifiers also have, read from
/// `.korgy/byid/`. Paths come from the cache when it has been filled.
fn conflicts(
    ctx: &Context,
    root: &Root,
    id: &Id,
    metadata: &Metadata,
) -> Result<Vec<Conflict>, CliError> {
    let mut found = Vec::new();
    for alias in &metadata.aliases {
        let mut owners = store::alias_owners(root, alias)?;
        owners.retain(|o| o != id);
        if !owners.is_empty() {
            found.push((alias.to_string(), owners));
        }
    }
    if found.is_empty() {
        return Ok(Vec::new());
    }
    // Paths are a convenience: without a usable cache, identifiers only.
    let index = ctx
        .index(root)
        .ok()
        .filter(|i| i.last_scan().ok().flatten().is_some());
    Ok(found
        .into_iter()
        .map(|(alias, owners)| Conflict {
            alias,
            others: owners
                .into_iter()
                .map(|o| {
                    let path = index
                        .as_ref()
                        .and_then(|i| i.paths_of(&o).ok())
                        .and_then(|p| p.into_iter().next());
                    (o, path)
                })
                .collect(),
        })
        .collect())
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
        if id::parse_marker(&name).is_some() || (is_root && name == KORGY_DIR) {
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
        fs::write(fx.root.meta_dir(&b).join("@ACME"), "").unwrap();

        // Without a filled cache: identifiers only.
        let d = fx.describe("a").unwrap();
        assert_eq!(
            d.conflicts,
            [Conflict {
                alias: "acme".into(),
                others: vec![(b.clone(), None)],
            }]
        );
        // With one: paths too.
        fx.ctx
            .index(&fx.root)
            .unwrap()
            .scan(&fx.root, true)
            .unwrap();
        let d = fx.describe("a").unwrap();
        assert_eq!(d.conflicts[0].others, [(b, Some(PathBuf::from("b")))]);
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
    fn unknown_metadata_entries_are_problems() {
        let fx = fixture(&["a"]);
        let id = fx.tag("a", &[attr(Attr::tag, "x")]);
        fs::write(fx.root.meta_dir(&id).join("README"), "").unwrap();
        let d = fx.describe("a").unwrap();
        assert_eq!(
            d.problems,
            ["unexpected entry in its metadata directory: README"]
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
