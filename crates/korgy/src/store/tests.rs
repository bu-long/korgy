use super::*;
use crate::error::ErrorKind;
use tempfile::TempDir;

struct Fixture {
    _tmp: TempDir,
    root: Root,
}

impl Fixture {
    /// A root (managed, its own parent) with the given folders.
    fn new(dirs: &[&str]) -> Self {
        let tmp = TempDir::new().unwrap();
        for d in dirs {
            fs::create_dir_all(tmp.path().join(d)).unwrap();
        }
        let root = Root::init(tmp.path()).unwrap();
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

    fn markers(&self, folder: &str) -> Markers {
        read_markers(&self.path(folder)).unwrap()
    }

    /// Marks `folder` by hand with identifier `id`, parent the root.
    fn mark(&self, folder: &str, id: &str) {
        let id = Id::parse(id).unwrap();
        fs::write(self.path(folder).join(id.marker_name()), "").unwrap();
        let root_id = self.root.read_id().unwrap();
        fs::write(self.path(folder).join(root_id.parent_marker_name()), "").unwrap();
    }

    fn touch(&self, rel: &str) {
        fs::write(self.path(rel), "").unwrap();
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

fn listing(dir: &Path) -> Vec<String> {
    let mut n: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    n.sort();
    n
}

#[test]
fn first_tag_makes_the_folder_managed() {
    let fx = Fixture::new(&["Clients/ACME"]);
    let plan = fx.change("Clients/ACME", &[tag("client"), alias("acme")], &[]);
    let id = plan.id.clone().unwrap();
    let root_id = fx.root.read_id().unwrap();

    // Everything is in the folder; its parent is the root (Clients is not
    // managed, so it does not count).
    assert_eq!(
        listing(&fx.path("Clients/ACME")),
        [
            ".#client",
            &root_id.parent_marker_name(),
            &id.marker_name(),
            ".@acme"
        ]
    );
    let m = fx.markers("Clients/ACME");
    assert_eq!(m.id(), Some(&id));
    assert_eq!(m.parent(), Some(&root_id));
    assert_eq!(names(&m.tags), ["client"]);
    assert_eq!(names(&m.aliases), ["acme"]);
    assert_eq!(
        listing(&fx.path("Clients")),
        ["ACME"],
        "no marker in Clients"
    );
}

#[test]
fn parent_is_the_nearest_managed_ancestor() {
    let fx = Fixture::new(&["a/b/c"]);
    let a = fx.change("a", &[tag("x")], &[]).id.unwrap();
    fx.change("a/b/c", &[tag("y")], &[]);
    // b is not managed: c's parent is a.
    assert_eq!(fx.markers("a/b/c").parent(), Some(&a));
    assert_eq!(
        nearest_managed_ancestor(&fx.root, &fx.path("a/b/c")).unwrap(),
        Some(a)
    );
    assert_eq!(
        nearest_managed_ancestor(&fx.root, fx.root.path()).unwrap(),
        None
    );
}

#[test]
fn markers_are_empty_files() {
    let fx = Fixture::new(&["a"]);
    let plan = fx.change("a", &[tag("x")], &[]);
    for f in plan
        .new_marker
        .iter()
        .chain(&plan.new_parent)
        .chain(&plan.create)
    {
        assert_eq!(fs::read(f).unwrap(), b"", "{}", f.display());
    }
}

#[test]
fn later_tags_reuse_the_identifier() {
    let fx = Fixture::new(&["a"]);
    let first = fx.change("a", &[tag("one")], &[]);
    let second = fx.change("a", &[tag("two")], &[]);
    assert_eq!(first.id, second.id);
    assert_eq!(second.new_marker, None);
    assert_eq!(second.new_parent, None);
    assert_eq!(names(&fx.markers("a").tags), ["one", "two"]);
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
    assert_eq!(names(&fx.markers("a").tags), ["client"]);
}

#[test]
fn duplicates_in_one_command_count_once() {
    let fx = Fixture::new(&["a"]);
    let plan = fx.change("a", &[tag("Équipe"), tag("equipe")], &[]);
    assert_eq!(plan.create.len(), 1);
    assert_eq!(names(&fx.markers("a").tags), ["équipe"]);
}

#[test]
fn aliases_and_tags_are_separate() {
    let fx = Fixture::new(&["a"]);
    fx.change("a", &[tag("acme"), alias("acme")], &[]);
    let plan = fx.change("a", &[], &[tag("ACME")]);
    assert_eq!(plan.remove.len(), 1);
    let m = fx.markers("a");
    assert!(m.tags.is_empty());
    assert_eq!(names(&m.aliases), ["acme"]);
}

#[test]
fn removing_matches_every_spelling() {
    let fx = Fixture::new(&["a"]);
    fx.mark("a", "k3f9x2m7q8ab");
    // Spellings that differ beyond case (macOS is case-insensitive).
    for f in [
        ".#Équipe Rouge",
        ".#equipe-rouge",
        ".#other",
        ".@equipe rouge",
    ] {
        fx.touch(&format!("a/{f}"));
    }
    let plan = fx.change("a", &[], &[tag("EQUIPE_ROUGE")]);
    assert_eq!(plan.remove.len(), 2);
    let m = fx.markers("a");
    assert_eq!(names(&m.tags), ["other"]);
    assert_eq!(names(&m.aliases), ["equipe rouge"]);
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
    // No folder becomes managed just to remove nothing.
    let plan = plan(&fx.root, &fx.path("b"), &[], &[tag("y")]).unwrap();
    assert!(plan.is_empty());
    assert_eq!(plan.id, None);
    assert!(listing(&fx.path("b")).is_empty());
}

#[test]
fn add_and_remove_in_one_plan() {
    let fx = Fixture::new(&["a"]);
    fx.change("a", &[tag("draft")], &[]);
    fx.change("a", &[tag("final")], &[tag("draft")]);
    assert_eq!(names(&fx.markers("a").tags), ["final"]);
}

#[test]
fn refusals() {
    let fx = Fixture::new(&["a"]);
    let err = plan(&fx.root, &fx.path("a"), &[tag("x")], &[tag("X")]).unwrap_err();
    assert!(matches!(&err, Error::AddAndRemove { name } if name == "x"));
    assert_eq!(err.kind(), ErrorKind::Usage);
    let err = plan(&fx.root, &fx.path("a"), &[tag("!!!")], &[]).unwrap_err();
    assert!(matches!(&err, Error::EmptySlug { name } if name == "!!!"));
}

#[test]
fn empty_slug_markers_made_by_hand_can_be_removed() {
    let fx = Fixture::new(&["a"]);
    fx.mark("a", "k3f9x2m7q8ab");
    fx.touch("a/.#!!!");
    fx.touch("a/.#???");
    // Only the exact name matches: different empty slugs are not equal.
    fx.change("a", &[], &[tag("!!!")]);
    assert!(!fx.path("a/.#!!!").exists());
    assert!(fx.path("a/.#???").exists());
}

#[test]
fn content_and_user_files_are_preserved() {
    let fx = Fixture::new(&["a"]);
    fx.mark("a", "k3f9x2m7q8ab");
    fs::write(fx.path("a/.#client"), "future data").unwrap();
    fs::write(fx.path("a/.=k3f9x2m7q8ab"), "something").unwrap();
    fs::write(fx.path("a/notes.txt"), "keep me").unwrap();
    fx.change("a", &[tag("client"), tag("new")], &[]);
    assert_eq!(
        fs::read_to_string(fx.path("a/.#client")).unwrap(),
        "future data"
    );
    assert_eq!(
        fs::read_to_string(fx.path("a/.=k3f9x2m7q8ab")).unwrap(),
        "something"
    );
    assert_eq!(
        fs::read_to_string(fx.path("a/notes.txt")).unwrap(),
        "keep me"
    );
}

#[cfg(unix)]
#[test]
fn only_regular_files_are_markers() {
    let fx = Fixture::new(&["a/.#dir"]);
    fx.mark("a", "k3f9x2m7q8ab");
    // Emacs locks the file it edits with a symbolic link named `.#<file>`.
    std::os::unix::fs::symlink("me@host.123", fx.path("a/.#notes.txt")).unwrap();
    let m = fx.markers("a");
    assert!(m.tags.is_empty(), "{m:?}");
    // Removing a tag never touches them.
    fx.change("a", &[], &[tag("notes.txt"), tag("dir")]);
    assert!(fs::symlink_metadata(fx.path("a/.#notes.txt")).is_ok());
    assert!(fx.path("a/.#dir").is_dir());
}

#[test]
fn markers_sort_and_report_invalid_names() {
    let fx = Fixture::new(&["a"]);
    fx.mark("a", "k3f9x2m7q8ab");
    for f in [
        ".#zeta",
        ".#Alpha",
        ".#élan",
        ".# padded",
        ".@b",
        ".@A",
        ".=NOPE",
        "README",
    ] {
        fx.touch(&format!("a/{f}"));
    }
    let m = fx.markers("a");
    assert_eq!(names(&m.tags), ["Alpha", "élan", "zeta"]);
    assert_eq!(names(&m.aliases), ["A", "b"]);
    assert_eq!(m.ignored, [OsString::from(".# padded")]);
    assert_eq!(m.invalid, [OsString::from(".=NOPE")]);
}

#[test]
fn dry_run_plan_writes_nothing() {
    let fx = Fixture::new(&["a"]);
    let plan = plan(&fx.root, &fx.path("a"), &[tag("x")], &[]).unwrap();
    assert!(plan.new_marker.is_some() && plan.new_parent.is_some());
    assert_eq!(plan.create.len(), 1);
    assert!(listing(&fx.path("a")).is_empty());
}

#[test]
fn several_or_invalid_markers_are_a_conflict() {
    let fx = Fixture::new(&["two", "bad"]);
    fx.mark("two", "k3f9x2m7q8ab");
    fx.mark("two", "000000000000");
    let err = plan(&fx.root, &fx.path("two"), &[tag("x")], &[]).unwrap_err();
    assert!(matches!(err, Error::MultipleMarkers { .. }));
    assert_eq!(err.kind(), ErrorKind::Conflict);

    fx.touch("bad/.=NOT-AN-ID");
    let err = plan(&fx.root, &fx.path("bad"), &[tag("x")], &[]).unwrap_err();
    assert!(matches!(&err, Error::InvalidMarker { path, .. } if path.ends_with(".=NOT-AN-ID")));
    assert_eq!(err.kind(), ErrorKind::Conflict);
}

#[test]
fn folder_checks() {
    let fx = Fixture::new(&["a"]);
    fx.touch("file");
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
            "{}: {err:?}",
            path.display()
        );
    }
}

#[test]
fn the_root_itself_can_be_tagged() {
    let fx = Fixture::new(&[]);
    let plan = fx.change("", &[tag("top")], &[]);
    // Already managed by gy init: no new identifier.
    assert_eq!(plan.new_marker, None);
    assert_eq!(names(&fx.markers("").tags), ["top"]);
}

#[test]
fn an_unmanaged_root_cannot_take_metadata() {
    let tmp = TempDir::new().unwrap();
    fs::create_dir_all(tmp.path().join(".korgy")).unwrap();
    fs::create_dir_all(tmp.path().join("a")).unwrap();
    let root = Root::open(tmp.path()).unwrap();
    let err = plan(&root, &tmp.path().join("a"), &[tag("x")], &[]).unwrap_err();
    assert!(matches!(err, Error::NoRootId { .. }), "{err:?}");
}

#[test]
fn failed_identity_marker_rolls_back() {
    let fx = Fixture::new(&["a"]);
    fx.touch("a/.#kept");
    let plan = plan(&fx.root, &fx.path("a"), &[tag("x"), tag("kept")], &[]).unwrap();
    // Something already sits where `.=` goes: the commit point fails.
    fs::create_dir(plan.new_marker.as_ref().unwrap()).unwrap();
    assert!(apply(&fx.root, &plan).is_err());
    // What apply created is gone; what was there before stays.
    let left = listing(&fx.path("a"));
    assert!(left.contains(&".#kept".to_owned()), "{left:?}");
    assert!(!left.contains(&".#x".to_owned()), "{left:?}");
    assert!(!left.iter().any(|n| n.starts_with("..=")), "{left:?}");
}

#[test]
fn set_parent_renames_or_creates() {
    let fx = Fixture::new(&["a", "b"]);
    let (p1, p2) = (
        Id::parse("000000000001").unwrap(),
        Id::parse("000000000002").unwrap(),
    );
    fs::write(fx.path("a").join(p1.parent_marker_name()), "content").unwrap();
    assert!(set_parent(&fx.path("a"), &p2).unwrap());
    assert_eq!(listing(&fx.path("a")), [p2.parent_marker_name()]);
    // A rename: the content stays.
    assert_eq!(
        fs::read_to_string(fx.path("a").join(p2.parent_marker_name())).unwrap(),
        "content"
    );
    assert!(!set_parent(&fx.path("a"), &p2).unwrap());
    assert!(set_parent(&fx.path("b"), &p1).unwrap());
    assert_eq!(listing(&fx.path("b")), [p1.parent_marker_name()]);
}
