use super::*;
use crate::fsops::transfer::{Backup, BackupControl};
use crate::index::Index;
use std::time::{Duration, SystemTime};
use tempfile::TempDir;

struct Fixture {
    _tmp: TempDir,
    base: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let tmp = TempDir::new().unwrap();
        let base = fs::canonicalize(tmp.path()).unwrap();
        Self { _tmp: tmp, base }
    }

    fn p(&self, rel: &str) -> PathBuf {
        self.base.join(rel)
    }

    fn write(&self, rel: &str, content: &str) {
        let path = self.p(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn read(&self, rel: &str) -> String {
        fs::read_to_string(self.p(rel)).unwrap()
    }

    fn cp(&self, src: &str, dst: &str, opts: &CopyOptions) -> Result<Vec<Action>> {
        copy(&self.p(src), &self.p(dst), opts, &mut |_| false)
    }
}

fn recursive() -> CopyOptions {
    CopyOptions {
        recursive: true,
        ..CopyOptions::default()
    }
}

fn names(dir: &Path) -> Vec<String> {
    let mut n: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    n.sort();
    n
}

#[test]
fn copies_a_file() {
    let fx = Fixture::new();
    fx.write("a.txt", "hello");
    fx.cp("a.txt", "b.txt", &CopyOptions::default()).unwrap();
    assert_eq!(fx.read("b.txt"), "hello");
    assert_eq!(fx.read("a.txt"), "hello");
}

#[test]
fn directories_need_recursive() {
    let fx = Fixture::new();
    fx.write("d/f", "x");
    let err = fx.cp("d", "e", &CopyOptions::default()).unwrap_err();
    assert!(
        err.to_string()
            .contains("-r not specified; omitting directory"),
        "{err}"
    );
    assert!(!fx.p("e").exists());
}

#[test]
fn copies_a_tree_without_korgy_files() {
    let fx = Fixture::new();
    fx.write("d/sub/f", "x");
    fx.write("d/.hidden", "h");
    fx.write("d/.=k3f9x2m7q8ab", "");
    fx.write("d/.korgy/root", "id");
    #[cfg(unix)]
    std::os::unix::fs::symlink("sub/f", fx.p("d/link")).unwrap();

    let actions = fx.cp("d", "e", &recursive()).unwrap();
    let mut expected = vec![".hidden", "sub"];
    if cfg!(unix) {
        expected.insert(1, "link");
    }
    assert_eq!(names(&fx.p("e")), expected);
    assert_eq!(fx.read("e/sub/f"), "x");
    #[cfg(unix)]
    assert_eq!(
        fs::read_link(fx.p("e/link")).unwrap(),
        PathBuf::from("sub/f")
    );
    assert!(matches!(&actions[0], Action::Copied { to, .. } if *to == fx.p("e")));
}

#[test]
fn merges_into_an_existing_directory() {
    let fx = Fixture::new();
    fx.write("d/new", "n");
    fx.write("e/old", "o");
    fx.cp("d", "e", &recursive()).unwrap();
    assert_eq!(names(&fx.p("e")), ["new", "old"]);
}

#[test]
fn refuses_impossible_copies() {
    let fx = Fixture::new();
    fx.write("d/f", "x");
    fx.write("file", "x");
    let msg = |r: Result<Vec<Action>>| r.unwrap_err().to_string();
    assert!(msg(fx.cp("d", "d/inner", &recursive())).contains("into itself"));
    assert!(msg(fx.cp("file", "file", &CopyOptions::default())).contains("are the same file"));
    assert!(msg(fx.cp("d", "file", &recursive())).contains("cannot overwrite non-directory"));
    fx.write("d2/f/x", "dir named f");
    assert!(
        msg(fx.cp("file", "d2/f", &CopyOptions::default())).contains("cannot overwrite directory")
    );
}

#[test]
fn overwrite_policies() {
    let fx = Fixture::new();
    fx.write("src", "new");
    let reset = || fx.write("dst", "old");
    let with = |overwrite| CopyOptions {
        overwrite,
        ..CopyOptions::default()
    };

    reset();
    let a = fx.cp("src", "dst", &with(Overwrite::Never)).unwrap();
    assert_eq!(fx.read("dst"), "old");
    assert!(matches!(
        a[0],
        Action::Skipped {
            reason: Skip::Exists,
            ..
        }
    ));

    reset();
    let a = copy(
        &fx.p("src"),
        &fx.p("dst"),
        &with(Overwrite::Ask),
        &mut |_| false,
    )
    .unwrap();
    assert_eq!(fx.read("dst"), "old");
    assert!(matches!(
        a[0],
        Action::Skipped {
            reason: Skip::Declined,
            ..
        }
    ));
    copy(
        &fx.p("src"),
        &fx.p("dst"),
        &with(Overwrite::Ask),
        &mut |p| {
            assert!(p.ends_with("dst"));
            true
        },
    )
    .unwrap();
    assert_eq!(fx.read("dst"), "new");

    reset();
    fx.cp("src", "dst", &with(Overwrite::Replace)).unwrap();
    assert_eq!(fx.read("dst"), "new");
}

#[test]
fn update_skips_newer_targets() {
    let fx = Fixture::new();
    fx.write("src", "new");
    fx.write("dst", "old");
    let older = SystemTime::now() - Duration::from_secs(3600);
    let set = |rel: &str, t| {
        fs::File::options()
            .write(true)
            .open(fx.p(rel))
            .unwrap()
            .set_modified(t)
            .unwrap()
    };
    let update = CopyOptions {
        update: true,
        ..CopyOptions::default()
    };
    set("src", older);
    let a = fx.cp("src", "dst", &update).unwrap();
    assert!(matches!(
        a[0],
        Action::Skipped {
            reason: Skip::NotNewer,
            ..
        }
    ));
    assert_eq!(fx.read("dst"), "old");
    set("dst", older - Duration::from_secs(60));
    fx.cp("src", "dst", &update).unwrap();
    assert_eq!(fx.read("dst"), "new");
}

#[test]
fn backups_before_replacing() {
    let fx = Fixture::new();
    fx.write("src", "v3");
    fx.write("dst", "v1");
    let numbered = CopyOptions {
        backup: Some(Backup {
            control: BackupControl::Numbered,
            suffix: "~".into(),
        }),
        ..CopyOptions::default()
    };
    let a = fx.cp("src", "dst", &numbered).unwrap();
    assert!(matches!(&a[0], Action::Copied { backup: Some(b), .. } if b.ends_with("dst.~1~")));
    fx.write("dst", "v2");
    fx.cp("src", "dst", &numbered).unwrap();
    assert_eq!(fx.read("dst.~1~"), "v1");
    assert_eq!(fx.read("dst.~2~"), "v2");
    assert_eq!(fx.read("dst"), "v3");
}

#[cfg(unix)]
#[test]
fn preserves_mode_and_times() {
    use std::os::unix::fs::PermissionsExt;
    let fx = Fixture::new();
    fx.write("d/f", "x");
    fs::set_permissions(fx.p("d/f"), fs::Permissions::from_mode(0o640)).unwrap();
    // Create every entry first: adding one changes the directory's time.
    std::os::unix::fs::symlink("f", fx.p("d/link")).unwrap();
    let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    for rel in ["d/f", "d"] {
        fs::File::open(fx.p(rel))
            .unwrap()
            .set_modified(old)
            .unwrap();
    }
    let archive = CopyOptions {
        recursive: true,
        preserve: Preserve::ALL,
        ..CopyOptions::default()
    };
    fx.cp("d", "e", &archive).unwrap();
    let m = fs::metadata(fx.p("e/f")).unwrap();
    assert_eq!(m.permissions().mode() & 0o777, 0o640);
    assert_eq!(m.modified().unwrap(), old);
    // The directory's time is set after its children are copied.
    assert_eq!(fs::metadata(fx.p("e")).unwrap().modified().unwrap(), old);
    // Without -p, times are new.
    fx.cp("d", "plain", &recursive()).unwrap();
    assert_ne!(
        fs::metadata(fx.p("plain/f")).unwrap().modified().unwrap(),
        old
    );
}

#[cfg(unix)]
#[test]
fn copies_fifos_and_refuses_sockets() {
    let fx = Fixture::new();
    fs::create_dir(fx.p("d")).unwrap();
    nix::unistd::mkfifo(
        &fx.p("d/pipe"),
        nix::sys::stat::Mode::from_bits_truncate(0o600),
    )
    .unwrap();
    fx.cp("d", "e", &recursive()).unwrap();
    use std::os::unix::fs::FileTypeExt;
    assert!(
        fs::symlink_metadata(fx.p("e/pipe"))
            .unwrap()
            .file_type()
            .is_fifo()
    );
}

#[cfg(unix)]
#[test]
fn force_replaces_unwritable_targets() {
    use std::os::unix::fs::PermissionsExt;
    let fx = Fixture::new();
    fx.write("src", "new");
    fx.write("dst", "old");
    fs::set_permissions(fx.p("dst"), fs::Permissions::from_mode(0o444)).unwrap();
    assert!(fx.cp("src", "dst", &CopyOptions::default()).is_err());
    let force = CopyOptions {
        force: true,
        ..CopyOptions::default()
    };
    fx.cp("src", "dst", &force).unwrap();
    assert_eq!(fx.read("dst"), "new");
}

mod metadata {
    use super::*;

    /// A root with `Clients/ACME` (alias acme, tags client and active) and
    /// `Clients/ACME/2026` (tag year).
    fn root_fixture() -> (Fixture, Root) {
        let fx = Fixture::new();
        let root = Root::init(&fx.base).unwrap();
        fs::create_dir_all(fx.p("Clients/ACME/2026")).unwrap();
        let tag = |folder: &str, add: &[Attr]| {
            let p = store::plan(&root, &fx.p(folder), add, &[]).unwrap();
            store::apply(&root, &p).unwrap();
        };
        let n = |s: &str| Name::new(s).unwrap();
        tag(
            "Clients/ACME",
            &[
                Attr::alias(n("acme")),
                Attr::tag(n("client")),
                Attr::tag(n("active")),
            ],
        );
        tag("Clients/ACME/2026", &[Attr::tag(n("year"))]);
        (fx, root)
    }

    fn cp_with_meta(fx: &Fixture, src: &str, dst: &str, aliases: bool) -> Result<Vec<Assigned>> {
        let opts = recursive();
        let dest = destination_root(&fx.p(dst)).unwrap();
        let plan = plan_metadata(&fx.p(src), &fx.p(dst), &dest, &opts, aliases)?;
        copy(&fx.p(src), &fx.p(dst), &opts, &mut |_| false)?;
        apply_metadata(plan)
    }

    fn markers(folder: &Path) -> store::Markers {
        store::read_markers(folder).unwrap()
    }

    fn strs(v: &[Name]) -> Vec<&str> {
        v.iter().map(Name::as_str).collect()
    }

    #[test]
    fn copies_get_new_identifiers_with_tags_not_aliases() {
        let (fx, root) = root_fixture();
        // A managed folder without any attribute is still a managed copy.
        fs::create_dir_all(fx.p("Clients/ACME/plain")).unwrap();
        let p = store::plan_managed(&root, &fx.p("Clients/ACME/plain"), &[]).unwrap();
        store::apply(&root, &p).unwrap();
        let old = markers(&fx.p("Clients/ACME"));

        let assigned = cp_with_meta(&fx, "Clients/ACME", "Copy", false).unwrap();
        assert_eq!(assigned.len(), 3);

        let copy = markers(&fx.p("Copy"));
        let new_id = copy.id().unwrap().clone();
        assert_ne!(Some(&new_id), old.id());
        assert_eq!(strs(&copy.tags), ["active", "client"]);
        assert!(copy.aliases.is_empty());
        // Its parent is its own nearest managed ancestor: the root.
        assert_eq!(copy.parent(), Some(&root.read_id().unwrap()));
        // Inside the copy, each ..= names the new parent.
        let nested = markers(&fx.p("Copy/2026"));
        assert_eq!(strs(&nested.tags), ["year"]);
        assert_eq!(nested.parent(), Some(&new_id));
        let plain = markers(&fx.p("Copy/plain"));
        assert!(plain.id().is_some() && plain.parent() == Some(&new_id));
        // Exactly one marker of each kind: nothing of the original came along.
        assert_eq!((copy.ids.len(), copy.parents.len()), (1, 1));

        // The original is untouched; no identifier is duplicated.
        let still = markers(&fx.p("Clients/ACME"));
        assert_eq!(still.id(), old.id());
        assert_eq!(strs(&still.aliases), ["acme"]);
        let report = Index::open(&fx.p("cache.db"))
            .unwrap()
            .scan(&root, true)
            .unwrap();
        assert!(report.duplicates.is_empty(), "{report:?}");
    }

    #[test]
    fn copy_aliases_adds_a_suffix_and_refuses_conflicts() {
        let (fx, _root) = root_fixture();
        cp_with_meta(&fx, "Clients/ACME", "Copy", true).unwrap();
        assert_eq!(strs(&markers(&fx.p("Copy")).aliases), ["acme-copy"]);

        // A second copy would create @acme-copy again: refused before
        // anything is copied.
        let err = cp_with_meta(&fx, "Clients/ACME", "Copy2", true).unwrap_err();
        assert!(err.to_string().contains("'@acme-copy'"), "{err}");
        assert!(!fx.p("Copy2").exists());
    }

    #[test]
    fn outside_every_root_markers_are_copied_untouched() {
        let (fx, _root) = root_fixture();
        let elsewhere = TempDir::new().unwrap();
        let target = elsewhere.path().join("Copy");
        assert!(destination_root(&target).is_none());
        let opts = CopyOptions {
            keep_markers: true,
            ..recursive()
        };
        copy(&fx.p("Clients/ACME"), &target, &opts, &mut |_| false).unwrap();
        // The same markers: they wait, unchanged, for a root.
        assert_eq!(markers(&target), markers(&fx.p("Clients/ACME")));
        assert_eq!(
            markers(&target.join("2026")),
            markers(&fx.p("Clients/ACME/2026"))
        );
    }
}
