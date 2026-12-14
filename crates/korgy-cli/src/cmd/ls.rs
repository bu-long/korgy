//! `gy ls [OPTION]... [REF]...` (SPEC §5.7).
//!
//! Lists like GNU `ls`: file arguments first, then each directory, with a
//! `dir:` header when there are several or with `-R`. Folders inside a
//! root show their aliases and tags. Works outside a root too, without
//! metadata.

use std::fs;
use std::path::{Path, PathBuf};

use korgy::fsops::ls::{self, Entry, Hidden, Kind, SortKey};
use korgy::name::Name;
use korgy::root::Root;

use super::{Context, Warning, edit};
use crate::cli::{LsArgs, OutputFormat, TimeStyle};
use crate::error::CliError;

/// What `gy ls` lists, and how to show it.
#[derive(Debug)]
pub struct Listing {
    pub groups: Vec<Group>,
    pub view: View,
}

/// One block of the listing: the file arguments, or one directory.
#[derive(Debug)]
pub struct Group {
    /// `dir:` header, if shown.
    pub header: Option<String>,
    /// Path prefix of the entries, for `-o name`/json: empty for file
    /// arguments, the directory as given otherwise.
    pub prefix: PathBuf,
    pub entries: Vec<Entry>,
    /// Whether this is a directory's contents (`-l` shows a `total`).
    pub is_dir: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct View {
    pub format: OutputFormat,
    pub long: bool,
    pub meta: bool,
    pub id: bool,
    pub human: Human,
    pub classify: bool,
    pub one_per_line: bool,
    pub time_style: TimeStyle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Human {
    No,
    /// Powers of 1024 (`-h`).
    Binary,
    /// Powers of 1000 (`--si`).
    Si,
}

pub fn run(ctx: &Context, args: &LsArgs) -> Result<(Listing, Vec<Warning>), CliError> {
    let mut warnings = Vec::new();
    // Outside a root, gy ls still lists; metadata needs a root.
    let root = ctx.root().ok();
    let long = args.long || args.output == OutputFormat::Wide;
    let structured = matches!(args.output, OutputFormat::Json | OutputFormat::Yaml);
    let tags: Vec<Name> = args
        .tags
        .iter()
        .map(|t| {
            Name::new(t).map_err(|reason| CliError::InvalidName {
                what: "tag",
                arg: t.clone(),
                reason,
            })
        })
        .collect::<Result<_, _>>()?;
    let options = Options {
        hidden: if args.all {
            Hidden::All
        } else if args.almost_all {
            Hidden::AlmostAll
        } else {
            Hidden::Skip
        },
        key: if args.sort_time {
            SortKey::Time
        } else if args.sort_size {
            SortKey::Size
        } else if args.sort_extension {
            SortKey::Extension
        } else if args.sort_version {
            SortKey::Version
        } else {
            SortKey::Name
        },
        reverse: args.reverse,
        dirs_first: args.group_directories_first,
        load_meta: long || args.show_meta || args.id || structured || !tags.is_empty(),
        tags,
    };

    let refs: Vec<PathBuf> = if args.refs.is_empty() {
        vec![PathBuf::from(".")]
    } else {
        args.refs.clone()
    };

    // Arguments: directories are listed, other entries shown as given.
    let mut files = Vec::new();
    let mut dirs = Vec::new();
    for r in &refs {
        let path = resolve(ctx, root.as_ref(), r, &mut warnings)?;
        let shown = r.as_os_str().to_owned();
        let mut entry = Entry::read(&path, shown)?;
        // Like GNU ls, a symbolic link given as argument is followed to
        // decide whether to list its contents (unless -d or -l).
        let is_dir = entry.kind == Kind::Dir
            || (entry.kind == Kind::Symlink
                && !long
                && fs::metadata(&path).is_ok_and(|m| m.is_dir()));
        if is_dir && !args.directory {
            dirs.push((r.clone(), path));
        } else {
            options.meta(&mut entry, root.as_ref());
            files.push(entry);
        }
    }

    let mut groups = Vec::new();
    if !files.is_empty() {
        let mut entries: Vec<Entry> = files.into_iter().filter(|e| options.keep(e)).collect();
        ls::sort(
            &mut entries,
            options.key,
            options.reverse,
            options.dirs_first,
        );
        groups.push(Group {
            header: None,
            prefix: PathBuf::new(),
            entries,
            is_dir: false,
        });
    }
    let headers = refs.len() > 1 || args.recursive;
    dirs.sort_by(|a, b| a.0.cmp(&b.0));
    for (shown, path) in dirs {
        list_dir(
            &options,
            root.as_ref(),
            &shown,
            &path,
            headers,
            args.recursive,
            &mut groups,
        )?;
    }

    // Owner and group names, for -l and structured output only: they
    // are looked up in the system's user database.
    if long || structured {
        let mut names = ls::Names::default();
        for g in &mut groups {
            names.fill(&mut g.entries);
        }
    }

    Ok((
        Listing {
            groups,
            view: View {
                format: args.output,
                long,
                meta: long || args.show_meta,
                id: args.id,
                human: if args.si {
                    Human::Si
                } else if args.human {
                    Human::Binary
                } else {
                    Human::No
                },
                classify: args.classify,
                one_per_line: args.one_per_line,
                time_style: args.time_style,
            },
        },
        warnings,
    ))
}

struct Options {
    hidden: Hidden,
    key: SortKey,
    reverse: bool,
    dirs_first: bool,
    load_meta: bool,
    tags: Vec<Name>,
}

impl Options {
    /// Markers travel with folders, so metadata shows even outside a root.
    fn meta(&self, entry: &mut Entry, _root: Option<&Root>) {
        if self.load_meta {
            entry.load_meta();
        }
    }

    /// `--tag` keeps only folders carrying the tags; without it, all.
    fn keep(&self, entry: &Entry) -> bool {
        self.tags.is_empty() || entry.has_tags(&self.tags)
    }
}

/// Lists one directory as a group, then its subdirectories with `-R`.
fn list_dir(
    options: &Options,
    root: Option<&Root>,
    shown: &Path,
    path: &Path,
    header: bool,
    recursive: bool,
    groups: &mut Vec<Group>,
) -> Result<(), CliError> {
    let mut entries = ls::read_dir(path, options.hidden)?;
    for e in &mut entries {
        options.meta(e, root);
    }
    // -R descends into every subdirectory, even ones --tag hides.
    let subdirs: Vec<(PathBuf, PathBuf)> = if recursive {
        let mut subdirs: Vec<&Entry> = entries
            .iter()
            .filter(|e| e.kind == Kind::Dir && e.name != "." && e.name != "..")
            .collect();
        subdirs.sort_by(|a, b| a.name.cmp(&b.name));
        subdirs
            .into_iter()
            .map(|e| (shown.join(&e.name), e.path.clone()))
            .collect()
    } else {
        Vec::new()
    };
    entries.retain(|e| options.keep(e));
    ls::sort(
        &mut entries,
        options.key,
        options.reverse,
        options.dirs_first,
    );
    groups.push(Group {
        header: header.then(|| shown.display().to_string()),
        prefix: shown.to_path_buf(),
        entries,
        is_dir: true,
    });
    for (sub_shown, sub_path) in subdirs {
        list_dir(options, root, &sub_shown, &sub_path, true, true, groups)?;
    }
    Ok(())
}

/// A reference: `@alias` (needs a root) or a path, relative to the current
/// directory, else to the root (DESIGN §8).
pub(crate) fn resolve(
    ctx: &Context,
    root: Option<&Root>,
    reference: &Path,
    warnings: &mut Vec<Warning>,
) -> Result<PathBuf, CliError> {
    match root {
        Some(root) => edit::resolve(ctx, root, reference, warnings),
        None if reference.to_str().is_some_and(|s| s.starts_with('@')) => {
            // Report why: there is no root to look the alias up in.
            Err(ctx.root().err().unwrap_or(CliError::NoCacheDir))
        }
        None => Ok(ctx.cwd.join(reference)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::Cli;
    use crate::cmd::STALE_AFTER;
    use clap::Parser;
    use korgy::store::{self, Attr};
    use tempfile::TempDir;

    struct Fixture {
        _tmp: TempDir,
        _cache: TempDir,
        ctx: Context,
    }

    /// A root with `Clients/ACME` (alias acme, tag client), `Clients/Other`,
    /// `Clients/notes.txt` and `Clients/.hidden`.
    fn fixture() -> Fixture {
        let tmp = TempDir::new().unwrap();
        let cache = TempDir::new().unwrap();
        let base = fs::canonicalize(tmp.path()).unwrap();
        let root = Root::init(&base).unwrap();
        for d in ["Clients/ACME/2026", "Clients/Other"] {
            fs::create_dir_all(base.join(d)).unwrap();
        }
        fs::write(base.join("Clients/notes.txt"), "hello").unwrap();
        fs::write(base.join("Clients/.hidden"), "").unwrap();
        let add = [
            Attr::alias(Name::new("acme").unwrap()),
            Attr::tag(Name::new("client").unwrap()),
        ];
        let plan = store::plan(&root, &base.join("Clients/ACME"), &add, &[]).unwrap();
        store::apply(&root, &plan).unwrap();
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
        }
    }

    fn ls(ctx: &Context, args: &[&str]) -> Listing {
        let argv = ["gy", "ls"].iter().chain(args).copied();
        let crate::cli::Command::Ls(args) = Cli::try_parse_from(argv).unwrap().command else {
            unreachable!("parsed `gy ls`")
        };
        run(ctx, &args).unwrap().0
    }

    fn names(group: &Group) -> Vec<String> {
        group
            .entries
            .iter()
            .map(|e| e.name.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn lists_a_directory() {
        let fx = fixture();
        let l = ls(&fx.ctx, &["Clients"]);
        assert_eq!(l.groups.len(), 1);
        assert_eq!(l.groups[0].header, None);
        assert_eq!(names(&l.groups[0]), ["ACME", "notes.txt", "Other"]);
        assert_eq!(
            names(&ls(&fx.ctx, &["-A", "Clients"]).groups[0]),
            ["ACME", ".hidden", "notes.txt", "Other"]
        );
    }

    #[test]
    fn metadata_only_when_asked() {
        let fx = fixture();
        let plain = ls(&fx.ctx, &["Clients"]);
        assert!(plain.groups[0].entries[0].aliases.is_empty());
        for opt in ["-l", "--show-meta", "--id"] {
            let l = ls(&fx.ctx, &[opt, "Clients"]);
            let acme = &l.groups[0].entries[0];
            assert_eq!(acme.aliases, ["acme"], "{opt}");
            assert_eq!(acme.tags, ["client"], "{opt}");
        }
    }

    #[test]
    fn alias_reference_and_tag_filter() {
        let fx = fixture();
        let l = ls(&fx.ctx, &["@acme"]);
        assert_eq!(names(&l.groups[0]), ["2026"]);
        let l = ls(&fx.ctx, &["--tag", "CLIENT", "Clients"]);
        assert_eq!(names(&l.groups[0]), ["ACME"]);
    }

    #[test]
    fn files_first_then_directories_with_headers() {
        let fx = fixture();
        let l = ls(
            &fx.ctx,
            &["Clients/Other", "Clients/notes.txt", "Clients/ACME"],
        );
        assert_eq!(l.groups.len(), 3);
        assert_eq!(names(&l.groups[0]), ["Clients/notes.txt"]);
        assert_eq!(l.groups[1].header.as_deref(), Some("Clients/ACME"));
        assert_eq!(l.groups[2].header.as_deref(), Some("Clients/Other"));
    }

    #[test]
    fn directory_flag_and_recursion() {
        let fx = fixture();
        let l = ls(&fx.ctx, &["-d", "Clients"]);
        assert_eq!(names(&l.groups[0]), ["Clients"]);
        let l = ls(&fx.ctx, &["-R", "Clients"]);
        let headers: Vec<_> = l.groups.iter().map(|g| g.header.clone().unwrap()).collect();
        assert_eq!(
            headers,
            [
                "Clients",
                "Clients/ACME",
                "Clients/ACME/2026",
                "Clients/Other"
            ]
        );
    }

    #[test]
    fn gnu_short_options() {
        let fx = fixture();
        let l = ls(&fx.ctx, &["-lhrt", "--group-directories-first", "Clients"]);
        assert!(l.view.long && l.view.meta);
        assert_eq!(l.view.human, Human::Binary);
        // Directories first, even reversed.
        assert_eq!(l.groups[0].entries[0].kind, Kind::Dir);
        // The last of -t/-S wins, as in GNU.
        let fx_args = Cli::try_parse_from(["gy", "ls", "-t", "-S"]).unwrap();
        let crate::cli::Command::Ls(a) = fx_args.command else {
            unreachable!()
        };
        assert!(a.sort_size && !a.sort_time);
        // -h is not help.
        assert!(Cli::try_parse_from(["gy", "ls", "-h"]).is_ok());
    }

    #[test]
    fn outside_a_root() {
        let tmp = TempDir::new().unwrap();
        fs::create_dir(tmp.path().join("d")).unwrap();
        let ctx = Context {
            cwd: tmp.path().to_path_buf(),
            home: Some(tmp.path().to_path_buf()),
            root: None,
            cache_home: None,
            stale_after: STALE_AFTER,
            prompt: None,
            named_root: None,
            config_path: None,
        };
        let l = ls(&ctx, &["-l"]);
        assert_eq!(names(&l.groups[0]), ["d"]);
        let crate::cli::Command::Ls(a) = Cli::try_parse_from(["gy", "ls", "@x"]).unwrap().command
        else {
            unreachable!()
        };
        assert!(matches!(
            run(&ctx, &a).unwrap_err(),
            CliError::Korgy(korgy::Error::RootNotFound { .. })
        ));
    }
}
