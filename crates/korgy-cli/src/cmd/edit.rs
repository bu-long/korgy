//! `gy tag folder` and `gy alias folder` (SPEC §5.3–5.4).

use std::path::{Path, PathBuf};

use korgy::id::Id;
use korgy::name::Name;
use korgy::root::Root;
use korgy::store::{self, Attr, AttrKind};

use super::{Context, Warning, relative};
use crate::cli::EditArgs;
use crate::error::CliError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum What {
    Tag,
    Alias,
}

impl What {
    fn kind(self) -> AttrKind {
        match self {
            Self::Tag => AttrKind::Tag,
            Self::Alias => AttrKind::Alias,
        }
    }

    fn noun(self) -> &'static str {
        match self {
            Self::Tag => "tag",
            Self::Alias => "alias",
        }
    }
}

/// The result of a tag or alias command. Paths are relative to the root.
#[derive(Debug, PartialEq, Eq)]
pub struct Edited {
    pub what: What,
    pub folder: PathBuf,
    pub id: Option<Id>,
    pub dry_run: bool,
    /// Marker and attribute files created (or that would be).
    pub created: Vec<PathBuf>,
    /// Attribute files removed (or that would be).
    pub removed: Vec<PathBuf>,
}

impl Edited {
    pub fn is_unchanged(&self) -> bool {
        self.created.is_empty() && self.removed.is_empty()
    }
}

pub fn run(
    ctx: &Context,
    what: What,
    args: &EditArgs,
    force: bool,
) -> Result<(Edited, Vec<Warning>), CliError> {
    let (add, remove) = parse_names(what, &args.names)?;
    let root = ctx.root()?;
    let mut warnings = Vec::new();
    let folder = resolve(ctx, &root, &args.reference, &mut warnings)?;
    let plan = store::plan(&root, &folder, &add, &remove)?;

    if what == What::Alias && !force && !plan.create.is_empty() {
        // Aliases live in the folders: the tree itself is the authority,
        // walked once for every alias added (correctness over speed).
        let snap = korgy::index::walk(&root)?;
        for a in &add {
            let wanted = korgy::slug::slug(a.name.as_str());
            let paths: Vec<PathBuf> = snap
                .folders
                .iter()
                .filter(|f| root.path().join(&f.path) != plan.folder)
                .filter(|f| {
                    f.markers
                        .aliases
                        .iter()
                        .any(|x| korgy::slug::slug(x.as_str()) == wanted)
                })
                .map(|f| f.path.clone())
                .collect();
            if !paths.is_empty() {
                return Err(korgy::Error::AliasInUse {
                    name: a.name.to_string(),
                    paths,
                }
                .into());
            }
        }
    }

    if !args.dry_run {
        store::apply(&root, &plan)?;
        // The filesystem is changed; a cache failure only means the next
        // `gy scan` will report this change too.
        if let Some(warning) = ctx.record_change(&root, &plan, &add, &remove) {
            warnings.push(warning);
        }
    }

    let rel = |p: &PathBuf| relative(&root, p).to_path_buf();
    let edited = Edited {
        what,
        folder: rel(&plan.folder),
        id: plan.id.clone(),
        dry_run: args.dry_run,
        created: plan
            .new_marker
            .iter()
            .chain(&plan.new_parent)
            .chain(&plan.create)
            .map(rel)
            .collect(),
        removed: plan.remove.iter().map(rel).collect(),
    };
    Ok((edited, warnings))
}

/// Splits command-line names into additions and removals: a trailing `-`
/// removes (`archived-`), as `kubectl label` does.
fn parse_names(what: What, args: &[String]) -> Result<(Vec<Attr>, Vec<Attr>), CliError> {
    let (mut add, mut remove) = (Vec::new(), Vec::new());
    for arg in args {
        let (list, raw) = match arg.strip_suffix('-') {
            Some(base) if !base.is_empty() => (&mut remove, base),
            _ => (&mut add, arg.as_str()),
        };
        let name = Name::new(raw).map_err(|reason| CliError::InvalidName {
            what: what.noun(),
            arg: arg.clone(),
            reason,
        })?;
        list.push(Attr {
            kind: what.kind(),
            name,
        });
    }
    Ok((add, remove))
}

/// Resolves a folder reference (DESIGN §8): `@alias` through the cache;
/// otherwise a path relative to the current directory if it exists there,
/// else relative to the root.
pub(crate) fn resolve(
    ctx: &Context,
    root: &Root,
    reference: &Path,
    warnings: &mut Vec<Warning>,
) -> Result<PathBuf, CliError> {
    if let Some(alias) = reference.to_str().and_then(|s| s.strip_prefix('@')) {
        let name = Name::new(alias).map_err(|reason| CliError::InvalidName {
            what: "alias",
            arg: alias.to_owned(),
            reason,
        })?;
        let mut index = ctx.index(root)?;
        warnings.extend(ctx.stale_warning(&index)?);
        return Ok(korgy::index::resolve_alias(&mut index, root, &name)?);
    }
    let from_cwd = ctx.cwd.join(reference);
    if reference.is_absolute() || from_cwd.exists() {
        Ok(from_cwd)
    } else {
        Ok(root.path().join(reference))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::FolderResource;
    use korgy::ErrorKind;
    use std::fs;
    use tempfile::TempDir;

    struct Fixture {
        _tmp: TempDir,
        _cache: TempDir,
        ctx: Context,
    }

    impl Fixture {
        /// A root with folders, the current directory at the root, and a
        /// cache directory outside it.
        fn new(dirs: &[&str]) -> Self {
            let tmp = TempDir::new().unwrap();
            let cache = TempDir::new().unwrap();
            let base = fs::canonicalize(tmp.path()).unwrap();
            Root::init(&base).unwrap();
            for d in dirs {
                fs::create_dir_all(base.join(d)).unwrap();
            }
            let ctx = Context {
                cwd: base.clone(),
                home: Some(base),
                root: None,
                cache_home: Some(cache.path().to_path_buf()),
                stale_after: crate::cmd::STALE_AFTER,
                prompt: None,
                named_root: None,
                config_path: None,
            };
            Self {
                _tmp: tmp,
                _cache: cache,
                ctx,
            }
        }

        fn run(
            &self,
            what: What,
            folder: &str,
            names: &[&str],
            force: bool,
        ) -> Result<Edited, CliError> {
            let args = EditArgs {
                resource: FolderResource::Folder,
                reference: PathBuf::from(folder),
                names: names.iter().map(|s| s.to_string()).collect(),
                dry_run: false,
            };
            run(&self.ctx, what, &args, force).map(|(edited, _)| edited)
        }
    }

    #[test]
    fn trailing_dash_removes() {
        let (add, remove) = parse_names(
            What::Tag,
            &["client".into(), "archived-".into(), "-".into()],
        )
        .unwrap();
        let names = |v: &[Attr]| v.iter().map(|a| a.name.to_string()).collect::<Vec<_>>();
        assert_eq!(names(&add), ["client", "-"]);
        assert_eq!(names(&remove), ["archived"]);
    }

    #[test]
    fn invalid_name_is_a_usage_error() {
        let err = parse_names(What::Alias, &["a/b".into()]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Usage);
        assert_eq!(
            err.to_string(),
            "invalid alias 'a/b': name contains forbidden character '/'"
        );
    }

    #[test]
    fn tag_then_untag() {
        let fx = Fixture::new(&["Clients/ACME"]);
        let out = fx
            .run(What::Tag, "Clients/ACME", &["client"], false)
            .unwrap();
        assert_eq!(out.folder, PathBuf::from("Clients/ACME"));
        let id = out.id.clone().unwrap();
        let root_id = Root::open(&fx.ctx.cwd).unwrap().read_id().unwrap();
        assert_eq!(
            out.created,
            [
                PathBuf::from(format!("Clients/ACME/.={id}")),
                PathBuf::from(format!("Clients/ACME/..={root_id}")),
                PathBuf::from("Clients/ACME/.#client"),
            ]
        );
        let out = fx
            .run(What::Tag, "Clients/ACME", &["client-"], false)
            .unwrap();
        assert_eq!(out.removed, [PathBuf::from("Clients/ACME/.#client")]);
        assert!(
            fx.run(What::Tag, "Clients/ACME", &["client-"], false)
                .unwrap()
                .is_unchanged()
        );
    }

    #[test]
    fn paths_resolve_from_cwd_then_root() {
        let mut fx = Fixture::new(&["Clients/ACME", "Other"]);
        fx.ctx.cwd = fx.ctx.cwd.join("Clients");
        // Relative to the current directory...
        let out = fx.run(What::Tag, "ACME", &["x"], false).unwrap();
        assert_eq!(out.folder, PathBuf::from("Clients/ACME"));
        // ...or, if absent there, to the root.
        let out = fx.run(What::Tag, "Other", &["x"], false).unwrap();
        assert_eq!(out.folder, PathBuf::from("Other"));
    }

    #[test]
    fn alias_must_be_unique_unless_forced() {
        let fx = Fixture::new(&["a", "b"]);
        fx.run(What::Alias, "a", &["acme"], false).unwrap();
        // Re-adding to the same folder is fine.
        assert!(
            fx.run(What::Alias, "a", &["ACME"], false)
                .unwrap()
                .is_unchanged()
        );
        let err = fx.run(What::Alias, "b", &["Acme"], false).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Conflict);
        assert!(
            err.to_string().starts_with("alias 'Acme' is already used"),
            "{err}"
        );
        let out = fx.run(What::Alias, "b", &["Acme"], true).unwrap();
        assert_eq!(out.created.len(), 3);
    }

    #[test]
    fn alias_references() {
        let fx = Fixture::new(&["Clients/ACME"]);
        fx.run(What::Alias, "Clients/ACME", &["acme"], false)
            .unwrap();
        // The cache is filled on first use, then kept up to date.
        let out = fx.run(What::Tag, "@ACME", &["client"], false).unwrap();
        assert_eq!(out.folder, PathBuf::from("Clients/ACME"));
        fx.run(What::Alias, "@acme", &["acme-", "acme2"], false)
            .unwrap();
        let out = fx.run(What::Tag, "@acme2", &["x"], false).unwrap();
        assert_eq!(out.folder, PathBuf::from("Clients/ACME"));

        let err = fx.run(What::Tag, "@acme", &["x"], false).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::NotFound);
        let err = fx.run(What::Tag, "@a/b", &["x"], false).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Usage);
    }

    #[test]
    fn stale_cache_warns() {
        let fx = Fixture::new(&["a"]);
        fx.run(What::Alias, "a", &["al"], false).unwrap();
        let args = |r: &str| EditArgs {
            resource: FolderResource::Folder,
            reference: PathBuf::from(r),
            names: vec!["x".into()],
            dry_run: true,
        };
        let (_, warnings) = run(&fx.ctx, What::Tag, &args("@al"), false).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        // Any age counts as stale with a zero threshold.
        let mut fx = fx;
        fx.ctx.stale_after = std::time::Duration::ZERO;
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let (_, warnings) = run(&fx.ctx, What::Tag, &args("@al"), false).unwrap();
        assert!(
            matches!(warnings.as_slice(), [Warning::StaleCache { .. }]),
            "{warnings:?}"
        );
        // Paths do not use the cache, so they do not warn.
        let (_, warnings) = run(&fx.ctx, What::Tag, &args("a"), false).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    #[test]
    fn dry_run_changes_nothing() {
        let fx = Fixture::new(&["a"]);
        let args = EditArgs {
            resource: FolderResource::Folder,
            reference: PathBuf::from("a"),
            names: vec!["x".into()],
            dry_run: true,
        };
        let (out, _) = run(&fx.ctx, What::Tag, &args, false).unwrap();
        assert!(out.dry_run);
        assert_eq!(out.created.len(), 3);
        assert_eq!(store::folder_id(&fx.ctx.cwd.join("a")).unwrap(), None);
    }
}
