use super::*;
use crate::fsops::transfer::BackupControl;
use crate::name::Name;
use crate::store::Attr;
use std::path::PathBuf;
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

    fn mv(&self, src: &str, dst: &str, opts: &MoveOptions) -> Result<Vec<Action>> {
        move_entry(&self.p(src), &self.p(dst), opts, &mut |_| false)
    }
}

fn plain() -> MoveOptions {
    MoveOptions::default()
}

#[test]
fn renames_files_and_folders() {
    let fx = Fixture::new();
    fx.write("a.txt", "A");
    fx.write("d/f", "F");
    fx.write("d/.=k3f9x2m7q8ab", "");
    let a = fx.mv("a.txt", "b.txt", &plain()).unwrap();
    assert!(matches!(&a[0], Action::Renamed { to, .. } if to.ends_with("b.txt")));
    assert_eq!(fx.read("b.txt"), "A");
    assert!(!fx.p("a.txt").exists());
    fx.mv("d", "e", &plain()).unwrap();
    // The marker travels with the folder.
    assert_eq!(fx.read("e/f"), "F");
    assert!(fx.p("e/.=k3f9x2m7q8ab").exists());
}

#[test]
fn replaces_files_and_empty_directories_only() {
    let fx = Fixture::new();
    fx.write("src", "new");
    fx.write("dst", "old");
    fx.mv("src", "dst", &plain()).unwrap();
    assert_eq!(fx.read("dst"), "new");

    fx.write("d/f", "x");
    fs::create_dir(fx.p("empty")).unwrap();
    fx.mv("d", "empty", &plain()).unwrap();
    assert_eq!(fx.read("empty/f"), "x");

    fx.write("d2/f", "x");
    fx.write("full/g", "y");
    let err = fx.mv("d2", "full", &plain()).unwrap_err();
    assert!(err.to_string().starts_with("cannot move '"), "{err}");
    assert!(fx.p("d2/f").exists() && fx.p("full/g").exists());
}

#[test]
fn refuses_impossible_moves() {
    let fx = Fixture::new();
    fx.write("d/sub/f", "x");
    fx.write("file", "x");
    let msg = |r: Result<Vec<Action>>| r.unwrap_err().to_string();
    assert!(msg(fx.mv("d", "d/sub/inner", &plain())).contains("to a subdirectory of itself"));
    assert!(msg(fx.mv("file", "file", &plain())).contains("are the same file"));
    assert!(msg(fx.mv("d", "file", &plain())).contains("cannot overwrite non-directory"));
    assert!(msg(fx.mv("file", "d", &plain())).contains("cannot overwrite directory"));
    assert!(fx.mv("missing", "x", &plain()).is_err());
}

#[test]
fn case_only_renames_on_case_insensitive_filesystems() {
    let fx = Fixture::new();
    fx.write("name", "x");
    if !fx.p("NAME").exists() {
        return; // A case-sensitive filesystem: nothing special to test.
    }
    fx.mv("name", "NAME", &plain()).unwrap();
    let names: Vec<_> = fs::read_dir(&fx.base)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, ["NAME"]);
}

#[test]
fn overwrite_update_and_backups() {
    let fx = Fixture::new();
    fx.write("src", "new");
    fx.write("dst", "old");
    let never = MoveOptions {
        overwrite: Overwrite::Never,
        ..plain()
    };
    let a = fx.mv("src", "dst", &never).unwrap();
    assert!(matches!(
        a[0],
        Action::Skipped {
            reason: Skip::Exists,
            ..
        }
    ));
    assert!(fx.p("src").exists());

    let older = SystemTime::now() - Duration::from_secs(3600);
    fs::File::options()
        .write(true)
        .open(fx.p("src"))
        .unwrap()
        .set_modified(older)
        .unwrap();
    let update = MoveOptions {
        update: true,
        ..plain()
    };
    let a = fx.mv("src", "dst", &update).unwrap();
    assert!(matches!(
        a[0],
        Action::Skipped {
            reason: Skip::NotNewer,
            ..
        }
    ));

    let backup = MoveOptions {
        backup: Some(Backup {
            control: BackupControl::Simple,
            suffix: ".bak".into(),
        }),
        ..plain()
    };
    let a = fx.mv("src", "dst", &backup).unwrap();
    assert!(matches!(&a[0], Action::Renamed { backup: Some(b), .. } if b.ends_with("dst.bak")));
    assert_eq!(fx.read("dst"), "new");
    assert_eq!(fx.read("dst.bak"), "old");
}

#[test]
fn across_filesystems_copies_verifies_then_removes() {
    let fx = Fixture::new();
    fx.write("d/sub/f", "data");
    fx.write("d/.=k3f9x2m7q8ab", "");
    fx.write("d/.korgy/root", "id");
    #[cfg(unix)]
    std::os::unix::fs::symlink("sub/f", fx.p("d/link")).unwrap();
    let meta = fs::symlink_metadata(fx.p("d")).unwrap();
    let actions = move_across(&fx.p("d"), &fx.p("e"), &meta).unwrap();
    assert!(!fx.p("d").exists());
    // An exact copy: Korgy files included.
    assert_eq!(fx.read("e/sub/f"), "data");
    assert!(fx.p("e/.=k3f9x2m7q8ab").exists());
    assert!(fx.p("e/.korgy/root").exists());
    assert!(matches!(actions.last(), Some(Action::Removed { path }) if path.ends_with("d")));
}

#[test]
fn tree_comparison() {
    let fx = Fixture::new();
    fx.write("a/f", "123");
    fx.write("b/f", "123");
    assert!(same_tree(&fx.p("a"), &fx.p("b")));
    fx.write("b/f", "1234");
    assert!(!same_tree(&fx.p("a"), &fx.p("b")));
    fx.write("b/f", "123");
    fx.write("b/extra", "");
    assert!(!same_tree(&fx.p("a"), &fx.p("b")));
}

mod metadata {
    use super::*;

    /// Two roots side by side, `one` holding `ACME` (alias acme, tag client).
    fn two_roots() -> (Fixture, Root, Root, Id) {
        let fx = Fixture::new();
        fs::create_dir_all(fx.p("one/ACME/sub")).unwrap();
        fs::create_dir_all(fx.p("two")).unwrap();
        let one = Root::init(&fx.p("one")).unwrap();
        let two = Root::init(&fx.p("two")).unwrap();
        let add = [
            Attr::alias(Name::new("acme").unwrap()),
            Attr::tag(Name::new("client").unwrap()),
        ];
        let plan = store::plan(&one, &fx.p("one/ACME"), &add, &[]).unwrap();
        store::apply(&one, &plan).unwrap();
        let id = plan.id.unwrap();
        (fx, one, two, id)
    }

    fn mv_with_meta(fx: &Fixture, src: &str, dst: &str) -> Result<Option<MetaMove>> {
        let plan = plan_meta_move(&fx.p(src), &fx.p(dst))?;
        fx.mv(src, dst, &plain())?;
        if let Some(mm) = &plan {
            apply_meta_move(mm)?;
        }
        Ok(plan)
    }

    #[test]
    fn within_a_root_nothing_to_do() {
        let (fx, one, _two, id) = two_roots();
        assert!(
            mv_with_meta(&fx, "one/ACME", "one/Renamed")
                .unwrap()
                .is_none()
        );
        assert_eq!(
            store::folder_id(&fx.p("one/Renamed")).unwrap(),
            Some(id.clone())
        );
        assert!(one.meta_dir(&id).is_dir());
    }

    #[test]
    fn across_roots_metadata_follows() {
        let (fx, one, two, id) = two_roots();
        let mm = mv_with_meta(&fx, "one/ACME", "two/ACME").unwrap().unwrap();
        assert_eq!(mm.ids, std::slice::from_ref(&id));
        assert!(!one.meta_dir(&id).exists());
        let meta = store::read_metadata(&two, &id).unwrap();
        assert_eq!(meta.aliases[0].as_str(), "acme");
        assert_eq!(store::folder_id(&fx.p("two/ACME")).unwrap(), Some(id));
    }

    #[test]
    fn alias_conflict_in_destination_moves_nothing() {
        let (fx, one, two, id) = two_roots();
        fs::create_dir_all(fx.p("two/Other")).unwrap();
        let p = store::plan(
            &two,
            &fx.p("two/Other"),
            &[Attr::alias(Name::new("ACME").unwrap())],
            &[],
        )
        .unwrap();
        store::apply(&two, &p).unwrap();
        let err = mv_with_meta(&fx, "one/ACME", "two/ACME").unwrap_err();
        assert!(
            err.to_string().contains("alias '@acme' is already used"),
            "{err}"
        );
        assert!(fx.p("one/ACME").is_dir() && one.meta_dir(&id).is_dir());
        assert!(!fx.p("two/ACME").exists());
    }

    #[test]
    fn leaving_every_root_leaves_metadata_behind() {
        let (fx, one, _two, id) = two_roots();
        let mm = mv_with_meta(&fx, "one/ACME", "ACME").unwrap().unwrap();
        assert!(mm.to.is_none());
        assert!(one.meta_dir(&id).is_dir(), "metadata stays, orphaned");
        assert!(fx.p("ACME/sub").is_dir());
    }

    #[test]
    fn moving_a_whole_root_carries_its_metadata() {
        let (fx, _one, _two, _id) = two_roots();
        assert!(
            plan_meta_move(&fx.p("one"), &fx.p("two/one"))
                .unwrap()
                .is_none()
        );
    }
}
