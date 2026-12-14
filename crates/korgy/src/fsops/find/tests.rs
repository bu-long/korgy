use super::*;
use crate::store::{self, Attr};
use crate::time::now_secs;
use std::time::{Duration, SystemTime};
use tempfile::TempDir;

/// A root holding:
///
/// ```text
/// a/          alias acme, tag client
/// a/.hidden   (empty)
/// a/x.txt     5 bytes
/// b/
/// b/empty/
/// b/y.md      2000 bytes, modified a day ago
/// link -> a
/// ```
struct Fixture {
    _tmp: TempDir,
    root: Root,
    a: Id,
}

fn fixture() -> Fixture {
    let tmp = TempDir::new().unwrap();
    let root = Root::init(tmp.path()).unwrap();
    let p = |rel: &str| root.path().join(rel);
    fs::create_dir_all(p("a")).unwrap();
    fs::create_dir_all(p("b/empty")).unwrap();
    fs::write(p("a/.hidden"), "").unwrap();
    fs::write(p("a/x.txt"), "hello").unwrap();
    fs::write(p("b/y.md"), "y".repeat(2000)).unwrap();
    let day_ago = SystemTime::now() - Duration::from_secs(86_400 + 60);
    fs::File::options()
        .write(true)
        .open(p("b/y.md"))
        .unwrap()
        .set_modified(day_ago)
        .unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("a", p("link")).unwrap();
    let add = [
        Attr::alias(Name::new("acme").unwrap()),
        Attr::tag(Name::new("client").unwrap()),
    ];
    let plan = store::plan(&root, &p("a"), &add, &[]).unwrap();
    store::apply(&root, &plan).unwrap();
    Fixture {
        a: plan.id.unwrap(),
        _tmp: tmp,
        root,
    }
}

impl Fixture {
    fn run(&self, args: &[&str]) -> Result<Walk> {
        let args: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
        let expression = parse(&args, self.root.path())?;
        let starts = [(PathBuf::from("."), self.root.path().to_path_buf())];
        walk(&starts, &expression, Some(&self.root), now_secs())
    }

    fn find(&self, args: &[&str]) -> Vec<String> {
        self.run(args)
            .unwrap()
            .found
            .iter()
            .map(|f| f.path.to_string_lossy().into_owned())
            .collect()
    }
}

fn err(fx: &Fixture, args: &[&str]) -> String {
    fx.run(args).unwrap_err().to_string()
}

#[test]
fn everything_by_default_but_korgy_files() {
    let fx = fixture();
    let all = fx.find(&[]);
    assert_eq!(
        all,
        [
            ".",
            "./a",
            "./a/.hidden",
            "./a/x.txt",
            "./b",
            "./b/empty",
            "./b/y.md",
            "./link"
        ]
    );
}

#[test]
fn names_and_paths() {
    let fx = fixture();
    assert_eq!(fx.find(&["-name", "*.txt"]), ["./a/x.txt"]);
    assert_eq!(fx.find(&["-iname", "*.TXT"]), ["./a/x.txt"]);
    assert!(fx.find(&["-name", "*.TXT"]).is_empty());
    assert_eq!(fx.find(&["-path", "*/a/*"]), ["./a/.hidden", "./a/x.txt"]);
    assert_eq!(fx.find(&["-regex", r".*\.md"]), ["./b/y.md"]);
    // -regex is anchored on the whole path.
    assert!(fx.find(&["-regex", "md"]).is_empty());
    assert_eq!(fx.find(&["-iregex", r".*/Y\.MD"]), ["./b/y.md"]);
}

#[test]
fn types() {
    let fx = fixture();
    assert_eq!(fx.find(&["-type", "d"]), [".", "./a", "./b", "./b/empty"]);
    assert_eq!(
        fx.find(&["-type", "f"]),
        ["./a/.hidden", "./a/x.txt", "./b/y.md"]
    );
    #[cfg(unix)]
    assert_eq!(fx.find(&["-type", "l"]), ["./link"]);
}

#[test]
fn operators_and_precedence() {
    let fx = fixture();
    assert_eq!(fx.find(&["-name", "a", "-o", "-name", "b"]), ["./a", "./b"]);
    // -a binds tighter than -o: (-type f -a -name *.md) -o -name a
    assert_eq!(
        fx.find(&["-type", "f", "-name", "*.md", "-o", "-name", "a"]),
        ["./a", "./b/y.md"]
    );
    assert_eq!(
        fx.find(&["(", "-name", "a", "-o", "-name", "*.md", ")", "-type", "f"]),
        ["./b/y.md"]
    );
    assert_eq!(
        fx.find(&["!", "-type", "d", "-not", "-name", ".*", "-a", "-type", "f"]),
        ["./a/x.txt", "./b/y.md"]
    );
}

#[test]
fn prune_and_depth() {
    let fx = fixture();
    // The classic idiom: skip a directory entirely.
    assert_eq!(
        fx.find(&["-name", "a", "-prune", "-o", "-print"]),
        [".", "./b", "./b/empty", "./b/y.md", "./link"]
    );
    assert_eq!(fx.find(&["-maxdepth", "1"]), [".", "./a", "./b", "./link"]);
    assert_eq!(
        fx.find(&["-mindepth", "2", "-type", "f"]),
        ["./a/.hidden", "./a/x.txt", "./b/y.md"]
    );
    assert_eq!(
        fx.find(&["-mindepth", "1", "-maxdepth", "1", "-type", "d"]),
        ["./a", "./b"]
    );
}

#[test]
fn sizes_times_and_emptiness() {
    let fx = fixture();
    // 2000 bytes = 2 KiB rounded up.
    assert_eq!(fx.find(&["-type", "f", "-size", "+1k"]), ["./b/y.md"]);
    assert_eq!(fx.find(&["-size", "5c"]), ["./a/x.txt"]);
    // GNU's rounding: 5 bytes are 1 block, so -size -1k is empty files only.
    assert_eq!(fx.find(&["-type", "f", "-size", "-1k"]), ["./a/.hidden"]);
    assert_eq!(fx.find(&["-empty"]), ["./a/.hidden", "./b/empty"]);

    assert_eq!(fx.find(&["-type", "f", "-mtime", "+0"]), ["./b/y.md"]);
    assert_eq!(
        fx.find(&["-type", "f", "-mtime", "0"]),
        ["./a/.hidden", "./a/x.txt"]
    );
    assert_eq!(
        fx.find(&["-type", "f", "-mmin", "-60"]),
        ["./a/.hidden", "./a/x.txt"]
    );
    assert_eq!(
        fx.find(&["-type", "f", "-newer", "b/y.md"]),
        ["./a/.hidden", "./a/x.txt"]
    );
}

#[test]
fn korgy_tests() {
    let fx = fixture();
    assert_eq!(fx.find(&["-tag", "CLIENT"]), ["./a"]);
    assert_eq!(fx.find(&["-alias", "Acme"]), ["./a"]);
    assert_eq!(fx.find(&["-id", fx.a.as_str()]), ["./a"]);
    assert_eq!(fx.find(&["-has-meta"]), ["./a"]);
    assert_eq!(fx.find(&["-slug", "X TXT"]), ["./a/x.txt"]);
    // The symbolic link is not the folder (no link is followed).
    assert!(!fx.find(&["-tag", "client"]).contains(&"./link".to_owned()));
}

#[test]
fn print0() {
    let fx = fixture();
    let w = fx.run(&["-name", "x.txt", "-print0"]).unwrap();
    assert_eq!(w.found.len(), 1);
    assert!(w.found[0].nul);
    // An explicit action replaces the implicit -print.
    let w = fx
        .run(&["-name", "x.txt", "-print0", "-o", "-name", "y.md"])
        .unwrap();
    assert_eq!(w.found.len(), 1);
}

#[test]
fn syntax_errors() {
    let fx = fixture();
    for (args, expected) in [
        (&["-foo"][..], "unknown predicate `-foo`"),
        (&["(", "-name", "a"], "missing `)`"),
        (&["-name"], "missing argument to `-name`"),
        (&["-type", "x"], "supported types are d, f and l"),
        (&["-size", "3q"], "unknown unit `q`"),
        (&["-mtime", "soon"], "needs a number"),
        (
            &["-exec", "rm", "{}", ";"],
            "gy never executes other programs",
        ),
        (&["-delete"], "not supported yet"),
        (&["-name", "a", ")"], "unexpected `)`"),
        (&["-tag", "a/b"], "forbidden character"),
    ] {
        let e = err(&fx, args);
        assert!(e.contains(expected), "{args:?}: {e}");
    }
    assert!(matches!(
        fx.run(&["-regex", "("]),
        Err(Error::InvalidPattern { .. })
    ));
}

#[test]
fn korgy_tests_work_outside_a_root() {
    // Markers travel with folders: a folder moved out of every root still
    // answers -tag.
    let tmp = TempDir::new().unwrap();
    fs::create_dir(tmp.path().join("a")).unwrap();
    fs::write(tmp.path().join("a/.=k3f9x2m7q8ab"), "").unwrap();
    fs::write(tmp.path().join("a/.#client"), "").unwrap();
    let args = vec!["-tag".to_owned(), "client".to_owned()];
    let expression = parse(&args, tmp.path()).unwrap();
    let starts = [(PathBuf::from("."), tmp.path().to_path_buf())];
    let w = walk(&starts, &expression, None, now_secs()).unwrap();
    let found: Vec<_> = w.found.iter().map(|f| f.path.clone()).collect();
    assert_eq!(found, [PathBuf::from("./a")]);
}
