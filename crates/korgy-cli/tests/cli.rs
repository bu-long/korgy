//! End-to-end tests: run the `gy` binary in temporary directories.

// CLAUDE.md: tests may use process::Command, only to run `gy` itself.
#![allow(clippy::disallowed_types)]
// The whole file is test code; clippy's allow-unwrap-in-tests does not
// cover helper functions outside #[test] in integration tests.
#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tempfile::TempDir;

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

/// Runs `gy` in `cwd`, with HOME set to `home` so root discovery never
/// leaves the temporary directory.
fn gy(cwd: &Path, home: &Path, args: &[&str]) -> Run {
    let Output {
        status,
        stdout,
        stderr,
    } = Command::new(env!("CARGO_BIN_EXE_gy"))
        .args(args)
        .current_dir(cwd)
        .env("HOME", home)
        .env_remove("NO_COLOR")
        // The cache then goes under the temporary HOME, never the real one.
        .env_remove("XDG_CACHE_HOME")
        // Never the real configuration: only the temporary HOME's.
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("KORGY_ROOT")
        .env_remove("KORGY_COLOR")
        .env_remove("KORGY_STALE_AFTER")
        .env_remove("COMPLETE")
        .output()
        .unwrap();
    Run {
        code: status.code().unwrap(),
        stdout: String::from_utf8(stdout).unwrap(),
        stderr: String::from_utf8(stderr).unwrap(),
    }
}

/// A temporary directory (physical path) with the given folders.
fn tmp(dirs: &[&str]) -> (TempDir, PathBuf) {
    let tmp = TempDir::new().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    for d in dirs {
        fs::create_dir_all(base.join(d)).unwrap();
    }
    (tmp, base)
}

#[test]
fn init_tag_alias_round_trip() {
    let (_t, base) = tmp(&["Clients/ACME"]);

    let r = gy(&base, &base, &["init"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert_eq!(
        r.stdout,
        format!("Initialized Korgy root in {}\n", base.display())
    );

    let r = gy(
        &base,
        &base,
        &["tag", "folder", "Clients/ACME", "client", "--dry-run"],
    );
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(
        r.stdout.starts_with("would create Clients/ACME/.="),
        "{}",
        r.stdout
    );
    assert!(r.stdout.contains("/#client\n"), "{}", r.stdout);

    let r = gy(&base, &base, &["tag", "fo", "Clients/ACME", "client"]);
    assert_eq!(
        (r.code, r.stdout.as_str()),
        (0, "folder/Clients/ACME tagged\n")
    );
    let r = gy(&base, &base, &["tag", "fo", "Clients/ACME", "Client"]);
    assert_eq!(
        (r.code, r.stdout.as_str()),
        (0, "folder/Clients/ACME unchanged\n")
    );

    // From a subdirectory, relative to it.
    let r = gy(
        &base.join("Clients"),
        &base,
        &["alias", "folder", "ACME", "acme"],
    );
    assert_eq!(
        (r.code, r.stdout.as_str()),
        (0, "folder/Clients/ACME aliased\n"),
        "{}",
        r.stderr
    );

    let r = gy(&base, &base, &["tag", "fo", "Clients/ACME", "client-"]);
    assert_eq!(
        (r.code, r.stdout.as_str()),
        (0, "folder/Clients/ACME tagged\n")
    );
}

#[test]
fn exit_codes() {
    let (_t, base) = tmp(&["r/a", "r/b", "outside"]);
    let root = base.join("r");
    assert_eq!(gy(&root, &base, &["init"]).code, 0);
    assert_eq!(gy(&root, &base, &["alias", "fo", "a", "acme"]).code, 0);

    let cases: &[(&[&str], &Path, i32, &str)] = &[
        // 1: no root above the current directory.
        (
            &["tag", "fo", ".", "x"],
            &base.join("outside"),
            1,
            "no Korgy root found",
        ),
        // 2: usage errors, from clap and from gy.
        (&["tag", "fo"], &root, 2, "required"),
        (&["tag", "file", "a", "x"], &root, 2, "invalid value 'file'"),
        (&["tag", "fo", "a", "a:b"], &root, 2, "invalid tag 'a:b'"),
        (&["tag", "fo", "@a:b", "x"], &root, 2, "invalid alias 'a:b'"),
        // 3: not found.
        (
            &["tag", "fo", "@nope", "x"],
            &root,
            3,
            "no folder has alias '@nope'",
        ),
        (
            &["tag", "fo", "a", "x", "x-"],
            &root,
            2,
            "both added and removed",
        ),
        // 5: conflicts.
        (
            &["alias", "fo", "b", "ACME"],
            &root,
            5,
            "already used by another folder",
        ),
        (&["init"], &root, 5, "already a Korgy root"),
    ];
    for (args, cwd, code, message) in cases {
        let r = gy(cwd, &base, args);
        assert_eq!(r.code, *code, "gy {args:?}: {}", r.stderr);
        assert!(r.stderr.contains(message), "gy {args:?}: {}", r.stderr);
        assert_eq!(r.stdout, "", "gy {args:?}");
    }

    // --force overrides the alias conflict.
    assert_eq!(
        gy(&root, &base, &["alias", "fo", "b", "ACME", "--force"]).code,
        0
    );
}

#[test]
fn root_option() {
    let (_t, base) = tmp(&["r/a", "elsewhere"]);
    assert_eq!(gy(&base, &base, &["init", "r"]).code, 0);
    let r = gy(
        &base.join("elsewhere"),
        &base,
        &["--root", "../r", "tag", "fo", "a", "x"],
    );
    assert_eq!(
        (r.code, r.stdout.as_str()),
        (0, "folder/a tagged\n"),
        "{}",
        r.stderr
    );
    let r = gy(
        &base,
        &base,
        &["tag", "fo", "a", "x", "--root", "elsewhere"],
    );
    assert_eq!(r.code, 2, "{}", r.stderr);
    assert!(r.stderr.contains("is not a Korgy root"), "{}", r.stderr);
}

#[test]
fn scan_reports_changes_made_outside_gy() {
    let (_t, base) = tmp(&["r/a", "r/b"]);
    let root = base.join("r");
    assert_eq!(gy(&root, &base, &["init"]).code, 0);
    assert_eq!(gy(&root, &base, &["tag", "fo", "a", "x"]).code, 0);

    let r = gy(&root, &base, &["scan"]);
    assert_eq!(
        (r.code, r.stdout.as_str()),
        (0, "scanned 3 folders: cache rebuilt\n"),
        "{}",
        r.stderr
    );
    let r = gy(&root, &base, &["scan"]);
    assert_eq!(r.stdout, "scanned 3 folders: no changes\n");

    fs::rename(root.join("a"), root.join("b/a2")).unwrap();
    let r = gy(&root, &base, &["scan"]);
    assert_eq!(r.stdout, "scanned 3 folders\nmoved            a → b/a2\n");

    fs::rename(root.join("b/a2"), root.join("a")).unwrap();
    let r = gy(&root, &base, &["scan", "--full"]);
    assert_eq!(r.stdout, "scanned 3 folders: cache rebuilt\n");

    // The cache lives under the user's cache directory, outside the root.
    assert!(
        !root
            .join(".korgy")
            .read_dir()
            .unwrap()
            .any(|e| { e.unwrap().file_name().to_string_lossy().contains("index") })
    );
}

#[test]
fn alias_references_follow_the_cache() {
    let (_t, base) = tmp(&["r/Clients/ACME", "r/Archive"]);
    let root = base.join("r");
    assert_eq!(gy(&root, &base, &["init"]).code, 0);
    assert_eq!(
        gy(&root, &base, &["alias", "fo", "Clients/ACME", "acme"]).code,
        0
    );

    // First use: no cache yet, gy scans silently and answers.
    let r = gy(
        &root.join("Archive"),
        &base,
        &["tag", "fo", "@ACME", "client"],
    );
    assert_eq!(
        (r.code, r.stdout.as_str(), r.stderr.as_str()),
        (0, "folder/Clients/ACME tagged\n", "")
    );

    // Changes made through gy are not reported by the next scan.
    let r = gy(&root, &base, &["scan"]);
    assert_eq!(r.stdout, "scanned 4 folders: no changes\n");

    // Moved outside gy: refused until a scan, then found again.
    fs::rename(root.join("Clients/ACME"), root.join("Archive/ACME")).unwrap();
    let r = gy(&root, &base, &["tag", "fo", "@acme", "old"]);
    assert_eq!(r.code, 1);
    assert!(
        r.stderr.contains("has moved since the last scan"),
        "{}",
        r.stderr
    );
    assert!(
        gy(&root, &base, &["scan"])
            .stdout
            .contains("moved            Clients/ACME → Archive/ACME")
    );
    let r = gy(&root, &base, &["tag", "fo", "@acme", "old"]);
    assert_eq!(
        (r.code, r.stdout.as_str()),
        (0, "folder/Archive/ACME tagged\n")
    );
}

#[test]
fn get_folder() {
    let (_t, base) = tmp(&[
        "r/Clients/ACME",
        "r/Clients/Équipe_Rouge",
        "r/Archive/ACME 2019",
    ]);
    let root = base.join("r");
    assert_eq!(gy(&root, &base, &["init"]).code, 0);
    assert_eq!(
        gy(&root, &base, &["alias", "fo", "Clients/ACME", "acme"]).code,
        0
    );
    assert_eq!(
        gy(&root, &base, &["tag", "fo", "Clients/ACME", "client"]).code,
        0
    );
    assert_eq!(
        gy(
            &root,
            &base,
            &["tag", "fo", "Clients/Équipe_Rouge", "client"]
        )
        .code,
        0
    );

    // First use scans; slugged substring by default.
    let r = gy(
        &root,
        &base,
        &["get", "folder", "equipe rouge", "-o", "name"],
    );
    assert_eq!(
        (r.code, r.stdout.as_str(), r.stderr.as_str()),
        (0, "Clients/Équipe_Rouge\n", "")
    );

    let r = gy(&root, &base, &["get", "fo", "acme"]);
    assert_eq!(
        r.stdout,
        "NAME        PATH                ALIASES   TAGS\n\
         ACME 2019   Archive/ACME 2019   -         -\n\
         ACME        Clients/ACME        acme      client\n"
    );

    let names = |args: &[&str]| gy(&root, &base, args).stdout;
    assert_eq!(
        names(&["get", "fo", "-t", "CLIENT", "-o", "name"]),
        "Clients/ACME\nClients/Équipe_Rouge\n"
    );
    assert_eq!(
        names(&["get", "fo", "acme", "--exact", "-o", "name"]),
        "Clients/ACME\n"
    );
    assert_eq!(
        names(&["get", "fo", "acme*", "--glob", "-o", "name"]),
        "Archive/ACME 2019\nClients/ACME\n"
    );
    assert_eq!(
        names(&["get", "fo", r"acme \d+$", "--regex", "-o", "name"]),
        "Archive/ACME 2019\n"
    );
    assert_eq!(names(&["get", "fo", "--under", "@acme", "-o", "name"]), "");
    assert_eq!(
        names(&["get", "fo", "--max-depth", "1", "-o", "name"]),
        "Archive\nClients\n"
    );
    assert_eq!(
        names(&["get", "fo", "acme", "--match-on", "alias", "-o", "name"]),
        "Clients/ACME\n"
    );

    let r = gy(
        &root,
        &base,
        &["get", "fo", "acme", "--exact", "-o", "json"],
    );
    assert!(r.stdout.starts_with(r#"{"apiVersion":"korgy/v1alpha1","kind":"FolderList","items":[{"name":"ACME","path":"Clients/ACME","#), "{}", r.stdout);
    let r = gy(
        &root,
        &base,
        &["get", "fo", "acme", "--exact", "-o", "yaml"],
    );
    assert!(
        r.stdout.contains("- name: ACME\n  path: Clients/ACME\n"),
        "{}",
        r.stdout
    );

    // Usage errors.
    let r = gy(&root, &base, &["get", "fo", "x", "--exact", "--prefix"]);
    assert_eq!(r.code, 2, "{}", r.stderr);
    let r = gy(&root, &base, &["get", "fo", "--glob"]);
    assert_eq!(r.code, 2, "{}", r.stderr);
    let r = gy(&root, &base, &["get", "fo", "(", "--regex"]);
    assert_eq!(r.code, 2, "{}", r.stderr);
    assert!(
        r.stderr.contains("invalid regular expression '('"),
        "{}",
        r.stderr
    );
}

#[test]
fn get_tags_and_aliases() {
    let (_t, base) = tmp(&["r/a", "r/b"]);
    let root = base.join("r");
    let ok = |args: &[&str]| assert_eq!(gy(&root, &base, args).code, 0, "gy {args:?}");
    ok(&["init"]);
    ok(&["tag", "fo", "a", "client", "active"]);
    ok(&["tag", "fo", "b", "Client"]);
    // Stored in lower case, whatever was typed.
    let r = gy(&root, &base, &["tag", "fo", "b", "CLIENT", "--dry-run"]);
    assert_eq!(r.stdout, "folder/b unchanged (dry run)\n");
    let r = gy(&root, &base, &["tag", "fo", "b", "Archived", "--dry-run"]);
    assert!(r.stdout.ends_with("/#archived\n"), "{}", r.stdout);
    ok(&["alias", "fo", "a", "acme"]);
    ok(&["alias", "fo", "b", "ACME", "--force"]);

    let r = gy(&root, &base, &["get", "tags"]);
    assert_eq!(
        (r.code, r.stdout.as_str()),
        (0, "TAG      FOLDERS\nactive   1\nclient   2\n"),
        "{}",
        r.stderr
    );
    assert_eq!(
        gy(&root, &base, &["get", "tag", "-o", "name"]).stdout,
        "active\nclient\n"
    );

    let r = gy(&root, &base, &["get", "aliases"]);
    assert_eq!(
        r.stdout,
        "ALIAS   PATH   STATUS\nacme    a      duplicate\nACME    b      duplicate\n"
    );
    let r = gy(&root, &base, &["get", "alias", "-o", "json"]);
    assert!(
        r.stdout.starts_with(
            r#"{"apiVersion":"korgy/v1alpha1","kind":"AliasList","items":[{"name":"acme","#
        ),
        "{}",
        r.stdout
    );
}

#[test]
fn scan_prune_deletes_orphans_and_logs() {
    let (_t, base) = tmp(&["r/a"]);
    let root = base.join("r");
    assert_eq!(gy(&root, &base, &["init"]).code, 0);
    assert_eq!(gy(&root, &base, &["alias", "fo", "a", "acme"]).code, 0);
    // The folder disappears; its metadata stays behind, orphaned.
    fs::remove_dir_all(root.join("a")).unwrap();

    let r = gy(&root, &base, &["scan"]);
    assert!(
        r.stdout.contains("`gy scan --prune` deletes it"),
        "{}",
        r.stdout
    );

    // Tests run without a terminal: --yes is required.
    let r = gy(&root, &base, &["scan", "--prune"]);
    assert_eq!(r.code, 2, "{}", r.stderr);
    assert!(r.stderr.contains("add --yes"), "{}", r.stderr);
    assert_eq!(fs::read_dir(root.join(".korgy/byid")).unwrap().count(), 1);

    let r = gy(&root, &base, &["scan", "--prune", "--yes"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(
        r.stdout.contains("pruned           .korgy/byid/"),
        "{}",
        r.stdout
    );
    assert!(r.stdout.ends_with("(@acme)\n"), "{}", r.stdout);
    assert_eq!(fs::read_dir(root.join(".korgy/byid")).unwrap().count(), 0);

    let logs: Vec<_> = fs::read_dir(root.join(".korgy/log")).unwrap().collect();
    assert_eq!(logs.len(), 1);
    let entry = fs::read_to_string(logs[0].as_ref().unwrap().path()).unwrap();
    assert!(
        entry.contains(r#""action":"prune""#) && entry.contains(r#""removed":["@acme"]"#),
        "{entry}"
    );

    assert_eq!(
        gy(&root, &base, &["get", "aliases", "-o", "name"]).stdout,
        ""
    );
    // --yes alone makes no sense.
    assert_eq!(gy(&root, &base, &["scan", "--yes"]).code, 2);
}

#[test]
fn colors() {
    let (_t, base) = tmp(&["r/ACME"]);
    let root = base.join("r");
    assert_eq!(gy(&root, &base, &["init"]).code, 0);
    assert_eq!(gy(&root, &base, &["tag", "fo", "ACME", "client"]).code, 0);
    let esc = |s: &str| s.contains('\x1b');

    // Tests run without a terminal: no colors by default.
    assert!(!esc(&gy(&root, &base, &["get", "fo"]).stdout));
    let r = gy(&root, &base, &["get", "fo", "--color", "always"]);
    assert!(r.stdout.contains("\x1b[1;34mACME\x1b[0m"), "{:?}", r.stdout);
    assert!(r.stdout.contains("\x1b[32mclient\x1b[0m"), "{:?}", r.stdout);
    // Structured output is never colored.
    assert!(!esc(&gy(
        &root,
        &base,
        &["get", "fo", "-o", "json", "--color", "always"]
    )
    .stdout));
    assert!(!esc(&gy(
        &root,
        &base,
        &["get", "fo", "-o", "name", "--color", "always"]
    )
    .stdout));
    // Errors too.
    let r = gy(
        &root,
        &base,
        &["tag", "fo", "@nope", "x", "--color", "always"],
    );
    assert!(
        r.stderr.starts_with("gy: \x1b[1;31merror:\x1b[0m"),
        "{:?}",
        r.stderr
    );

    // CLICOLOR_FORCE turns colors on without a terminal; NO_COLOR wins.
    let with_env = |vars: &[(&str, &str)]| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_gy"));
        cmd.args(["get", "fo"])
            .current_dir(&root)
            .env("HOME", &base)
            .env_remove("XDG_CACHE_HOME")
            // Never the real configuration: only the temporary HOME's.
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("KORGY_ROOT")
            .env_remove("KORGY_COLOR")
            .env_remove("KORGY_STALE_AFTER")
            .env_remove("NO_COLOR")
            .env_remove("CLICOLOR_FORCE");
        for (k, v) in vars {
            cmd.env(k, v);
        }
        String::from_utf8(cmd.output().unwrap().stdout).unwrap()
    };
    assert!(esc(&with_env(&[("CLICOLOR_FORCE", "1")])));
    assert!(!esc(&with_env(&[
        ("CLICOLOR_FORCE", "1"),
        ("NO_COLOR", "1")
    ])));
}

#[test]
fn describe_folder() {
    let (_t, base) = tmp(&["r/Clients/ACME/2026"]);
    let root = base.join("r");
    assert_eq!(gy(&root, &base, &["init"]).code, 0);
    assert_eq!(
        gy(&root, &base, &["alias", "fo", "Clients/ACME", "acme"]).code,
        0
    );
    assert_eq!(
        gy(&root, &base, &["tag", "fo", "Clients/ACME", "Client"]).code,
        0
    );
    fs::write(root.join("Clients/ACME/notes.txt"), "").unwrap();

    let r = gy(&root, &base, &["describe", "folder", "@acme"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    let lines: Vec<&str> = r.stdout.lines().collect();
    assert_eq!(lines[0], "Name:        ACME");
    assert_eq!(lines[1], "Path:        Clients/ACME");
    assert_eq!(
        lines[2],
        format!("Absolute:    {}", root.join("Clients/ACME").display())
    );
    assert!(
        lines[3].starts_with("Identifier:  ") && lines[3].len() == 13 + 12,
        "{}",
        lines[3]
    );
    assert_eq!(
        &lines[4..7],
        [
            "Aliases:     acme",
            "Tags:        client",
            "Contents:    1 folder, 1 file"
        ]
    );
    assert!(lines[7].starts_with("Modified:    ") && lines[7].ends_with(" UTC"));
    assert_eq!(lines.len(), 8);

    let r = gy(
        &root,
        &base,
        &["describe", "fo", "Clients/ACME", "-o", "json"],
    );
    assert!(
        r.stdout.starts_with(
            r#"{"apiVersion":"korgy/v1alpha1","kind":"Folder","name":"ACME","path":"Clients/ACME","#
        ),
        "{}",
        r.stdout
    );
    assert_eq!(
        gy(&root, &base, &["describe", "fo", "@acme", "-o", "name"]).stdout,
        "Clients/ACME\n"
    );
    assert_eq!(gy(&root, &base, &["describe", "fo", "@nope"]).code, 3);
}

#[test]
fn ls() {
    let (_t, base) = tmp(&["r/Clients/ACME", "r/Clients/Other", "outside/x"]);
    let root = base.join("r");
    assert_eq!(gy(&root, &base, &["init"]).code, 0);
    assert_eq!(
        gy(&root, &base, &["alias", "fo", "Clients/ACME", "acme"]).code,
        0
    );
    assert_eq!(
        gy(&root, &base, &["tag", "fo", "Clients/ACME", "client"]).code,
        0
    );
    fs::write(root.join("Clients/notes.txt"), "hello").unwrap();
    fs::write(root.join("Clients/.hidden"), "").unwrap();

    let out = |args: &[&str]| {
        let r = gy(&root, &base, args);
        assert_eq!(r.code, 0, "gy {args:?}: {}", r.stderr);
        r.stdout
    };
    // Piped: one per line, dot files hidden, markers never content.
    assert_eq!(out(&["ls", "Clients"]), "ACME\nnotes.txt\nOther\n");
    assert_eq!(
        out(&["ls", "-A", "Clients"]),
        "ACME\n.hidden\nnotes.txt\nOther\n"
    );
    assert_eq!(
        out(&["ls", "--show-meta", "Clients"]),
        "ACME  @acme #client\nnotes.txt\nOther\n"
    );
    assert_eq!(out(&["ls", "--tag", "client", "Clients"]), "ACME\n");
    assert_eq!(
        out(&["ls", "-F", "@acme", "Clients/notes.txt"]),
        "Clients/notes.txt\n\n@acme:\n"
    );

    let long = out(&["ls", "-l", "Clients"]);
    let lines: Vec<&str> = long.lines().collect();
    assert!(lines[0].starts_with("total "), "{long}");
    assert!(
        lines[1].starts_with("drwx") && lines[1].ends_with(" ACME  @acme #client"),
        "{long}"
    );
    assert!(
        lines[2].starts_with("-rw") && lines[2].contains(" 5 ") && lines[2].ends_with(" notes.txt"),
        "{long}"
    );

    assert_eq!(
        out(&["ls", "-o", "name", "Clients"]),
        "Clients/ACME\nClients/notes.txt\nClients/Other\n"
    );
    assert!(
        out(&["ls", "-o", "json", "Clients"])
            .contains(r#""path":"Clients/ACME","type":"directory""#)
    );

    // -h is human-readable sizes, not help; --help still works.
    assert!(out(&["ls", "-lh", "Clients"]).contains(" 5 "));
    assert!(out(&["ls", "--help"]).contains("Usage: gy ls"));

    // Outside a root: lists, without metadata.
    let r = gy(&base.join("outside"), &base, &["ls", "-l"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(r.stdout.ends_with(" x\n"), "{}", r.stdout);
}

#[test]
fn find() {
    let (_t, base) = tmp(&["r/Clients/ACME", "r/Clients/Other", "r/Archive"]);
    let root = base.join("r");
    assert_eq!(gy(&root, &base, &["init"]).code, 0);
    assert_eq!(
        gy(&root, &base, &["alias", "fo", "Clients/ACME", "acme"]).code,
        0
    );
    assert_eq!(
        gy(&root, &base, &["tag", "fo", "Clients/ACME", "client"]).code,
        0
    );
    fs::write(root.join("Clients/ACME/notes.txt"), "hello").unwrap();

    let out = |args: &[&str]| {
        let r = gy(&root, &base, args);
        assert_eq!(r.code, 0, "gy {args:?}: {}", r.stderr);
        r.stdout
    };
    // Default: everything below ., markers and .korgy/ excluded.
    assert_eq!(
        out(&["find"]),
        ".\n./Archive\n./Clients\n./Clients/ACME\n./Clients/ACME/notes.txt\n./Clients/Other\n"
    );
    assert_eq!(
        out(&["find", "Clients", "-tag", "client"]),
        "Clients/ACME\n"
    );
    assert_eq!(out(&["find", "@acme", "-type", "f"]), "@acme/notes.txt\n");
    assert_eq!(
        out(&[
            "find", ".", "-name", "Clients", "-prune", "-o", "-type", "d", "-print"
        ]),
        ".\n./Archive\n"
    );
    assert_eq!(
        out(&["find", "-name", "*.txt", "-print0"]),
        "./Clients/ACME/notes.txt\0"
    );
    let json = out(&["find", "--output", "json", ".", "-has-meta"]);
    assert!(
        json.contains(r#""path":"./Clients/ACME","type":"directory""#),
        "{json}"
    );
    assert!(
        json.contains(r#""aliases":["acme"],"tags":["client"]"#),
        "{json}"
    );

    let r = gy(&root, &base, &["find", ".", "-exec", "rm", "{}", ";"]);
    assert_eq!(r.code, 2);
    assert!(
        r.stderr.contains("gy never executes other programs"),
        "{}",
        r.stderr
    );
    assert_eq!(gy(&root, &base, &["find", ".", "-bogus"]).code, 2);
    // Outside a root, Korgy tests cannot work.
    let r = gy(&base, &base, &["find", "-tag", "x"]);
    assert_eq!(r.code, 2, "{}", r.stderr);
    assert!(r.stderr.contains("needs a Korgy root"), "{}", r.stderr);
}

#[test]
fn cp() {
    let (_t, base) = tmp(&["r/Clients/ACME/2026", "r/Archive", "outside"]);
    let root = base.join("r");
    let ok = |args: &[&str]| {
        let r = gy(&root, &base, args);
        assert_eq!(r.code, 0, "gy {args:?}: {}", r.stderr);
        r
    };
    ok(&["init"]);
    ok(&["alias", "fo", "Clients/ACME", "acme"]);
    ok(&["tag", "fo", "Clients/ACME", "client"]);
    fs::write(root.join("Clients/ACME/notes.txt"), "hello").unwrap();
    ok(&["scan"]);

    // A directory needs -r.
    let r = gy(&root, &base, &["cp", "@acme", "Archive"]);
    assert_eq!(r.code, 1);
    assert!(
        r.stderr.contains("-r not specified; omitting directory '"),
        "{}",
        r.stderr
    );

    // Copy into a directory, by alias: new identifier, tags, no aliases.
    let r = ok(&["cp", "-rv", "@acme", "Archive"]);
    assert!(
        r.stdout
            .contains("'Clients/ACME/notes.txt' -> 'Archive/ACME/notes.txt'\n"),
        "{}",
        r.stdout
    );
    assert!(
        r.stdout.contains("folder 'Archive/ACME': new identifier "),
        "{}",
        r.stdout
    );
    assert_eq!(
        fs::read_to_string(root.join("Archive/ACME/notes.txt")).unwrap(),
        "hello"
    );
    let d = ok(&["describe", "fo", "Archive/ACME"]).stdout;
    assert!(d.contains("Aliases:     -\nTags:        client\n"), "{d}");
    assert_eq!(
        ok(&["get", "fo", "-t", "client", "-o", "name"]).stdout,
        "Archive/ACME\nClients/ACME\n"
    );
    // The cache was updated with the copy, and no identifier is duplicated.
    let scan = ok(&["scan"]).stdout;
    assert!(!scan.contains("duplicate"), "{scan}");

    // --copy-aliases, then a conflict refuses before copying.
    ok(&["cp", "-r", "--copy-aliases", "Clients/ACME", "Copy"]);
    assert!(
        ok(&["describe", "fo", "Copy"])
            .stdout
            .contains("Aliases:     acme-copy\n")
    );
    let r = gy(
        &root,
        &base,
        &["cp", "-r", "--copy-aliases", "Clients/ACME", "Copy2"],
    );
    assert_eq!(r.code, 1, "{}", r.stderr);
    assert!(r.stderr.contains("'@acme-copy'"), "{}", r.stderr);
    assert!(!root.join("Copy2").exists());

    // Outside every root: data only, with a warning.
    let r = ok(&["cp", "-r", "@acme", "../outside"]);
    assert!(
        r.stderr.contains("its aliases and tags were not copied"),
        "{}",
        r.stderr
    );
    assert!(base.join("outside/ACME/notes.txt").exists());

    // Files: -n, backups, -t, -T.
    fs::write(root.join("a.txt"), "A").unwrap();
    fs::write(root.join("b.txt"), "B").unwrap();
    ok(&["cp", "-n", "a.txt", "b.txt"]);
    assert_eq!(fs::read_to_string(root.join("b.txt")).unwrap(), "B");
    let r = ok(&["cp", "-v", "-b", "a.txt", "b.txt"]);
    assert_eq!(r.stdout, "'a.txt' -> 'b.txt' (backup: 'b.txt~')\n");
    assert_eq!(fs::read_to_string(root.join("b.txt~")).unwrap(), "B");
    ok(&["cp", "-t", "Archive", "a.txt", "b.txt"]);
    assert!(root.join("Archive/a.txt").exists() && root.join("Archive/b.txt").exists());
    let r = gy(&root, &base, &["cp", "-T", "a.txt", "b.txt", "Archive"]);
    assert_eq!(r.code, 2, "{}", r.stderr);
    // -i without a terminal cannot ask.
    assert_eq!(gy(&root, &base, &["cp", "-i", "a.txt", "b.txt"]).code, 2);
}

#[test]
fn mv() {
    let (_t, base) = tmp(&["one/Clients/ACME/2026", "one/Archive", "two/In"]);
    let (one, two) = (base.join("one"), base.join("two"));
    let ok = |cwd: &Path, args: &[&str]| {
        let r = gy(cwd, &base, args);
        assert_eq!(r.code, 0, "gy {args:?}: {}", r.stderr);
        r
    };
    ok(&one, &["init"]);
    ok(&two, &["init"]);
    ok(&one, &["alias", "fo", "Clients/ACME", "acme"]);
    ok(&one, &["tag", "fo", "Clients/ACME", "client"]);
    ok(&one, &["scan"]);
    ok(&two, &["scan"]);

    // Within a root, by alias: a rename; the cache follows.
    let r = ok(&one, &["mv", "-v", "@acme", "Archive"]);
    assert_eq!(r.stdout, "renamed 'Clients/ACME' -> 'Archive/ACME'\n");
    assert_eq!(
        ok(&one, &["describe", "fo", "@acme", "-o", "name"]).stdout,
        "Archive/ACME\n"
    );
    assert_eq!(
        ok(&one, &["scan"]).stdout,
        "scanned 5 folders: no changes\n"
    );

    // To another root: the metadata follows; both caches stay in step.
    ok(&one, &["mv", "@acme", "../two/In"]);
    assert_eq!(
        ok(&two, &["get", "fo", "-t", "client", "-o", "name"]).stdout,
        "In/ACME\n"
    );
    assert_eq!(
        ok(&two, &["describe", "fo", "@acme", "-o", "name"]).stdout,
        "In/ACME\n"
    );
    assert_eq!(gy(&one, &base, &["describe", "fo", "@acme"]).code, 3);
    assert!(ok(&one, &["scan"]).stdout.ends_with(": no changes\n"));
    assert!(ok(&two, &["scan"]).stdout.ends_with(": no changes\n"));

    // Out of every root: a warning; the metadata stays, orphaned.
    let r = ok(&two, &["mv", "In/ACME", ".."]);
    assert!(
        r.stderr.contains("outside every Korgy root"),
        "{}",
        r.stderr
    );
    assert!(base.join("ACME/2026").is_dir());
    assert!(ok(&two, &["scan"]).stdout.contains("orphaned"));

    // Files: -n, backups, -T, errors.
    fs::write(one.join("a.txt"), "A").unwrap();
    fs::write(one.join("b.txt"), "B").unwrap();
    ok(&one, &["mv", "-n", "a.txt", "b.txt"]);
    assert_eq!(fs::read_to_string(one.join("b.txt")).unwrap(), "B");
    let r = ok(&one, &["mv", "-v", "-b", "a.txt", "b.txt"]);
    assert_eq!(r.stdout, "renamed 'a.txt' -> 'b.txt' (backup: 'b.txt~')\n");
    assert!(!one.join("a.txt").exists());
    let r = gy(&one, &base, &["mv", "Archive", "Archive/inside"]);
    assert_eq!(r.code, 1);
    assert!(
        r.stderr.contains("to a subdirectory of itself"),
        "{}",
        r.stderr
    );
}

#[test]
fn config_and_named_roots() {
    let (_t, base) = tmp(&["work/Clients/ACME", "home", "elsewhere"]);
    let work = base.join("work");
    let elsewhere = base.join("elsewhere");
    let ok = |cwd: &Path, args: &[&str]| {
        let r = gy(cwd, &base, args);
        assert_eq!(r.code, 0, "gy {args:?}: {}", r.stderr);
        r.stdout
    };
    ok(&work, &["init"]);
    ok(&base.join("home"), &["init"]);
    ok(&work, &["alias", "fo", "Clients/ACME", "acme"]);

    assert!(ok(&base, &["config", "view"]).contains("(empty"));
    // Outside every root, nothing to work on...
    assert_eq!(gy(&elsewhere, &base, &["get", "fo"]).code, 1);
    // ...until a named root is current.
    ok(&base, &["config", "set", "roots.work", "work"]);
    ok(&base, &["config", "set", "roots.home", "home"]);
    ok(&base, &["config", "use-root", "work"]);
    assert_eq!(
        ok(&elsewhere, &["get", "fo", "acme", "-o", "name"]),
        "Clients/ACME\n"
    );
    assert_eq!(
        ok(&base, &["config", "get-roots"]),
        format!(
            "CURRENT   NAME   PATH\n          home   {}\n*         work   {}\n",
            base.join("home").display(),
            work.display()
        )
    );
    // --root still wins.
    assert_eq!(
        ok(
            &elsewhere,
            &["--root", "../home", "get", "fo", "-o", "name"]
        ),
        ""
    );

    // The file, as written.
    let view = ok(&base, &["config", "view"]);
    assert!(
        view.contains("current-root = \"work\"\n\n[roots]\n"),
        "{view}"
    );
    assert!(base.join(".config/korgy/config.toml").is_file());

    // Colors from the configuration; the flag overrides it.
    ok(&base, &["config", "set", "color", "always"]);
    assert!(ok(&elsewhere, &["get", "fo"]).contains('\x1b'));
    assert!(!ok(&elsewhere, &["get", "fo", "--color", "never"]).contains('\x1b'));

    // Errors are usage errors, with the valid choices.
    let r = gy(&base, &base, &["config", "set", "editor", "vi"]);
    assert_eq!(r.code, 2);
    assert!(
        r.stderr
            .contains("use color, stale-after, current-root, roots.NAME"),
        "{}",
        r.stderr
    );
    assert_eq!(
        gy(&base, &base, &["config", "set", "roots.x", "elsewhere"]).code,
        2
    );
    // A broken file is reported, whatever the command.
    fs::write(base.join(".config/korgy/config.toml"), "color = 3").unwrap();
    let r = gy(&base, &base, &["version"]);
    assert_eq!(r.code, 1);
    assert!(r.stderr.contains("invalid configuration"), "{}", r.stderr);
}

#[test]
fn completion() {
    let (_t, base) = tmp(&["r/Clients/ACME", "r/Clients/Équipe"]);
    let root = base.join("r");
    for args in [
        &["init"][..],
        &["alias", "fo", "Clients/ACME", "acme"],
        &["alias", "fo", "Clients/Équipe", "équipe"],
        &["scan"],
    ] {
        assert_eq!(gy(&root, &base, args).code, 0, "{args:?}");
    }
    // What the shell does on TAB (fish protocol: one candidate per line,
    // help after a tab).
    let complete = |words: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_gy"))
            .env("COMPLETE", "fish")
            .env("HOME", &base)
            .env_remove("XDG_CACHE_HOME")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("KORGY_ROOT")
            .current_dir(&root)
            .arg("--")
            .args(words)
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    };
    assert!(complete(&["gy", "des"]).starts_with("describe\t"));
    assert_eq!(
        complete(&["gy", "tag", "fo", "@"]),
        "@acme\tClients/ACME\n@équipe\tClients/Équipe\n"
    );
    assert_eq!(
        complete(&["gy", "describe", "fo", "@EQ"]),
        "@équipe\tClients/Équipe\n"
    );
    assert!(complete(&["gy", "ls", "Cl"]).starts_with("Clients/"));

    // The scripts the user sources.
    for shell in ["bash", "zsh", "fish"] {
        let r = gy(&root, &base, &["completion", shell]);
        assert_eq!(r.code, 0);
        assert!(r.stdout.contains("COMPLETE="), "{shell}: {}", r.stdout);
    }
}

#[test]
fn scan_needs_a_root_id() {
    let (_t, base) = tmp(&["r/.korgy"]);
    let r = gy(&base.join("r"), &base, &["scan"]);
    assert_eq!(r.code, 1);
    assert!(r.stderr.contains("run `gy init`"), "{}", r.stderr);
}

#[test]
fn version() {
    let (_t, base) = tmp(&[]);
    let expected = format!("gy {}\n", env!("CARGO_PKG_VERSION"));
    assert_eq!(gy(&base, &base, &["version"]).stdout, expected);
    assert_eq!(gy(&base, &base, &["--version"]).stdout, expected);
}
