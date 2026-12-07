use super::*;
use crate::name::Name;
use crate::store::{self, Attr};
use tempfile::TempDir;

/// A root and a cache, in separate temporary directories.
struct Fixture {
    _root_dir: TempDir,
    _cache_dir: TempDir,
    root: Root,
    db: PathBuf,
}

impl Fixture {
    fn new(dirs: &[&str]) -> Self {
        let root_dir = TempDir::new().unwrap();
        let cache_dir = TempDir::new().unwrap();
        let root = Root::init(root_dir.path()).unwrap();
        for d in dirs {
            fs::create_dir_all(root.path().join(d)).unwrap();
        }
        let db = Index::path_for(cache_dir.path(), &root.read_id().unwrap());
        Self {
            _root_dir: root_dir,
            _cache_dir: cache_dir,
            root,
            db,
        }
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.root.path().join(rel)
    }

    fn scan(&self) -> Report {
        Index::open(&self.db)
            .unwrap()
            .scan(&self.root, false)
            .unwrap()
    }

    fn tag(&self, folder: &str, attrs: &[Attr]) -> Id {
        let plan = store::plan(&self.root, &self.path(folder), attrs, &[]).unwrap();
        store::apply(&self.root, &plan).unwrap();
        plan.id.unwrap()
    }

    fn rows(&self, sql: &str) -> Vec<String> {
        let conn = Connection::open(&self.db).unwrap();
        let mut stmt = conn.prepare(sql).unwrap();
        stmt.query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    }
}

fn tag(s: &str) -> Attr {
    Attr::tag(Name::new(s).unwrap())
}

fn alias(s: &str) -> Attr {
    Attr::alias(Name::new(s).unwrap())
}

fn p(s: &str) -> PathBuf {
    PathBuf::from(s)
}

#[test]
fn first_scan_records_folders_and_metadata() {
    let fx = Fixture::new(&["Clients/ACME/2026", "Équipe Rouge"]);
    let id = fx.tag("Clients/ACME", &[tag("client"), alias("acme")]);

    let report = fx.scan();
    assert_eq!(report.folders, 5); // root, Clients, ACME, 2026, Équipe Rouge
    assert!(!report.compared);
    assert!(report.is_clean(), "{report:?}");

    assert_eq!(
        fx.rows("SELECT CAST(path AS TEXT) FROM folder ORDER BY rowid"),
        [
            "",
            "Clients",
            "Clients/ACME",
            "Clients/ACME/2026",
            "Équipe Rouge"
        ]
    );
    assert_eq!(
        fx.rows("SELECT name_slug FROM folder WHERE path = CAST('Équipe Rouge' AS BLOB)"),
        ["equipe-rouge"]
    );
    assert_eq!(
        fx.rows("SELECT id FROM folder WHERE id IS NOT NULL"),
        [id.to_string()]
    );
    assert_eq!(
        fx.rows("SELECT kind || ':' || value FROM attr ORDER BY kind"),
        ["alias:acme", "tag:client"]
    );
    // Parents point to their parent's row.
    assert_eq!(
        fx.rows(
            "SELECT CAST(p.path AS TEXT) FROM folder f JOIN folder p ON f.parent = p.rowid
             WHERE f.path = CAST('Clients/ACME/2026' AS BLOB)"
        ),
        ["Clients/ACME"]
    );
}

#[test]
fn skips_korgy_dir_symlinks_and_nested_roots() {
    let fx = Fixture::new(&["a", "nested/.korgy", "nested/inner"]);
    #[cfg(unix)]
    std::os::unix::fs::symlink(fx.path("a"), fx.path("link")).unwrap();
    let report = fx.scan();
    assert_eq!(report.nested_roots, [p("nested")]);
    assert_eq!(
        fx.rows("SELECT CAST(path AS TEXT) FROM folder ORDER BY rowid"),
        ["", "a", "nested"]
    );
    // Every folder but the root has its parent.
    assert_eq!(
        fx.rows("SELECT CAST(path AS TEXT) FROM folder WHERE parent IS NULL"),
        [""]
    );
}

#[test]
fn detects_moves_and_deletions() {
    let fx = Fixture::new(&["a", "b", "dest"]);
    let moved = fx.tag("a", &[tag("x")]);
    let deleted = fx.tag("b", &[tag("y")]);
    fx.scan();

    fs::rename(fx.path("a"), fx.path("dest/a2")).unwrap();
    fs::remove_dir_all(fx.path("b")).unwrap();
    let report = fx.scan();

    assert!(report.compared);
    assert_eq!(
        report.moved,
        [Moved {
            id: moved,
            from: p("a"),
            to: p("dest/a2")
        }]
    );
    assert_eq!(
        report.deleted,
        [Deleted {
            id: deleted.clone(),
            path: p("b")
        }]
    );
    assert_eq!(report.orphans, [deleted]);

    // The next scan reports no change, only the remaining orphan.
    let report = fx.scan();
    assert!(report.moved.is_empty() && report.deleted.is_empty());
    assert_eq!(report.orphans.len(), 1);
}

#[test]
fn detects_copies_as_duplicates() {
    let fx = Fixture::new(&["a"]);
    let id = fx.tag("a", &[tag("x")]);
    fs::create_dir(fx.path("copy")).unwrap();
    fs::write(fx.path("copy").join(id.marker_name()), "").unwrap();
    let report = fx.scan();
    assert_eq!(
        report.duplicates,
        [Duplicate {
            id,
            paths: vec![p("a"), p("copy")]
        }]
    );
}

#[test]
fn detects_marker_problems() {
    let fx = Fixture::new(&["two", "bad"]);
    fs::write(fx.path("two/.=k3f9x2m7q8ab"), "").unwrap();
    fs::write(fx.path("two/.=000000000000"), "").unwrap();
    fs::write(fx.path("bad/.=NOPE"), "").unwrap();
    let report = fx.scan();
    assert_eq!(report.multiple_markers, [p("two")]);
    assert_eq!(report.invalid_markers, [p("bad/.=NOPE")]);
    // A folder with several markers gets no identifier in the cache.
    assert!(
        fx.rows("SELECT id FROM folder WHERE id IS NOT NULL")
            .is_empty()
    );
}

#[test]
fn detects_attribute_changes_made_by_hand() {
    let fx = Fixture::new(&["a"]);
    let id = fx.tag("a", &[tag("old")]);
    fx.scan();

    let dir = fx.root.meta_dir(&id);
    fs::remove_file(dir.join("#old")).unwrap();
    fs::write(dir.join("#New"), "").unwrap();
    fs::write(dir.join("@a"), "").unwrap();
    let report = fx.scan();

    let change = |kind, name: &str| AttrChange {
        id: id.clone(),
        kind,
        name: name.to_owned(),
    };
    assert_eq!(
        report.attrs_added,
        [change(AttrKind::Alias, "a"), change(AttrKind::Tag, "New")]
    );
    assert_eq!(report.attrs_removed, [change(AttrKind::Tag, "old")]);
}

#[test]
fn detects_alias_conflicts() {
    let fx = Fixture::new(&["a", "b"]);
    let a = fx.tag("a", &[alias("Équipe")]);
    // Made by hand: `gy alias` would have refused it.
    let b = fx.tag("b", &[tag("t")]);
    fs::write(fx.root.meta_dir(&b).join("@equipe"), "").unwrap();
    let report = fx.scan();
    let mut ids = vec![a, b];
    ids.sort();
    assert_eq!(
        report.alias_conflicts,
        [AliasConflict {
            slug: "equipe".to_owned(),
            ids
        }]
    );
}

#[test]
fn full_scan_does_not_compare() {
    let fx = Fixture::new(&["a"]);
    fx.tag("a", &[tag("x")]);
    fx.scan();
    fs::rename(fx.path("a"), fx.path("b")).unwrap();
    let report = Index::open(&fx.db).unwrap().scan(&fx.root, true).unwrap();
    assert!(!report.compared);
    assert!(report.moved.is_empty());
}

#[test]
fn last_scan_is_recorded() {
    let fx = Fixture::new(&[]);
    assert_eq!(Index::open(&fx.db).unwrap().last_scan().unwrap(), None);
    let before = SystemTime::now() - Duration::from_secs(1);
    fx.scan();
    let last = Index::open(&fx.db).unwrap().last_scan().unwrap().unwrap();
    assert!(last >= before, "{last:?}");
}

#[test]
fn other_schema_version_is_rebuilt() {
    let fx = Fixture::new(&["a"]);
    fx.scan();
    let conn = Connection::open(&fx.db).unwrap();
    conn.execute(
        "UPDATE meta SET value = '0' WHERE key = 'schema_version'",
        [],
    )
    .unwrap();
    drop(conn);
    let index = Index::open(&fx.db).unwrap();
    // Emptied: no last scan, no folders, current version.
    assert_eq!(index.last_scan().unwrap(), None);
    assert!(fx.rows("SELECT path FROM folder").is_empty());
    assert_eq!(
        fx.rows("SELECT value FROM meta WHERE key = 'schema_version'"),
        [SCHEMA_VERSION.to_string()]
    );
}

#[cfg(unix)]
#[test]
fn non_utf8_names_round_trip() {
    use std::os::unix::ffi::OsStrExt;
    let fx = Fixture::new(&[]);
    let name = std::ffi::OsStr::from_bytes(b"caf\xe9");
    let dir = fx.root.path().join(name);
    // macOS (APFS) refuses non-UTF-8 names; Linux accepts them.
    if fs::create_dir(&dir).is_err() {
        return;
    }
    fs::write(dir.join(".=k3f9x2m7q8ab"), "").unwrap();
    fx.scan();
    fs::rename(&dir, fx.path("renamed")).unwrap();
    let report = fx.scan();
    assert_eq!(
        report.moved,
        [Moved {
            id: Id::parse("k3f9x2m7q8ab").unwrap(),
            from: PathBuf::from(name),
            to: p("renamed")
        }]
    );
}

impl Fixture {
    fn index(&self) -> Index {
        Index::open(&self.db).unwrap()
    }

    /// Changes metadata the way `gy tag` does: filesystem, then cache.
    fn tag_recorded(&self, folder: &str, add: &[Attr], remove: &[Attr]) -> Id {
        let plan = store::plan(&self.root, &self.path(folder), add, remove).unwrap();
        store::apply(&self.root, &plan).unwrap();
        self.index()
            .record_change(&self.root, &plan, add, remove)
            .unwrap();
        plan.id.unwrap()
    }

    fn resolve(&self, alias: &str) -> Result<PathBuf> {
        resolve_alias(&mut self.index(), &self.root, &Name::new(alias).unwrap())
    }
}

#[test]
fn resolve_alias_scans_a_new_cache_first() {
    let fx = Fixture::new(&["Clients/ACME"]);
    fx.tag("Clients/ACME", &[alias("acme")]);
    assert_eq!(fx.index().last_scan().unwrap(), None);
    assert_eq!(fx.resolve("ACME").unwrap(), fx.path("Clients/ACME"));
    assert!(fx.index().last_scan().unwrap().is_some());
}

#[test]
fn resolve_alias_rereads_the_store_on_a_miss() {
    let fx = Fixture::new(&["a"]);
    fx.tag("a", &[tag("t")]);
    fx.scan();
    // Added by hand (or on another machine) after the scan.
    let id = store::folder_id(&fx.path("a")).unwrap().unwrap();
    fs::write(fx.root.meta_dir(&id).join("@late"), "").unwrap();
    assert_eq!(fx.resolve("late").unwrap(), fx.path("a"));
}

#[test]
fn resolve_alias_refuses_a_moved_folder() {
    let fx = Fixture::new(&["a"]);
    fx.tag("a", &[alias("x")]);
    fx.scan();
    fs::rename(fx.path("a"), fx.path("b")).unwrap();
    let err = fx.resolve("x").unwrap_err();
    assert!(matches!(err, Error::StaleCache { .. }), "{err:?}");
    assert!(err.to_string().contains("gy scan"));
    // After a scan, the new path is found.
    fx.scan();
    assert_eq!(fx.resolve("x").unwrap(), fx.path("b"));
}

#[test]
fn resolve_alias_not_found_and_ambiguous() {
    let fx = Fixture::new(&["a", "b"]);
    fx.tag("a", &[alias("one")]);
    let b = fx.tag("b", &[tag("t")]);
    fs::write(fx.root.meta_dir(&b).join("@ONE"), "").unwrap();
    fx.scan();

    let err = fx.resolve("nope").unwrap_err();
    assert!(matches!(err, Error::AliasNotFound { .. }));
    assert_eq!(err.kind(), crate::ErrorKind::NotFound);

    let err = fx.resolve("one").unwrap_err();
    assert!(matches!(err, Error::AmbiguousAlias { .. }));
    assert_eq!(err.kind(), crate::ErrorKind::Ambiguous);
}

#[test]
fn recorded_changes_are_not_reported_by_scan() {
    let fx = Fixture::new(&["a"]);
    fx.tag_recorded("a", &[tag("x")], &[]);
    fx.scan();
    fx.tag_recorded("a", &[tag("y"), alias("al")], &[tag("x")]);
    let report = fx.scan();
    assert!(report.is_clean(), "{report:?}");
}

#[test]
fn recording_before_any_scan_does_nothing() {
    let fx = Fixture::new(&["a"]);
    fx.tag_recorded("a", &[tag("x")], &[]);
    assert_eq!(fx.index().last_scan().unwrap(), None);
    assert!(fx.rows("SELECT id FROM attr").is_empty());
}

#[test]
fn recording_a_folder_created_after_the_scan() {
    let fx = Fixture::new(&["a"]);
    fx.scan();
    fs::create_dir_all(fx.path("a/new")).unwrap();
    fx.tag_recorded("a/new", &[alias("fresh")], &[]);
    assert_eq!(fx.resolve("fresh").unwrap(), fx.path("a/new"));
    assert_eq!(
        fx.rows(
            "SELECT CAST(p.path AS TEXT) FROM folder f JOIN folder p ON f.parent = p.rowid
             WHERE f.path = CAST('a/new' AS BLOB)"
        ),
        ["a"]
    );
}

mod search {
    use super::*;
    use crate::query::{Comparison, Fields, Matcher, Position};

    /// Clients/ACME (alias acme, tags client, active), Clients/Équipe Rouge
    /// (tag client), Archive/2025/ACME old (tag archived).
    fn fixture() -> Fixture {
        let fx = Fixture::new(&[
            "Clients/ACME",
            "Clients/Équipe Rouge",
            "Archive/2025/ACME old",
        ]);
        fx.tag(
            "Clients/ACME",
            &[alias("acme"), tag("client"), tag("Active")],
        );
        fx.tag("Clients/Équipe Rouge", &[tag("Client")]);
        fx.tag("Archive/2025/ACME old", &[tag("archived")]);
        fx.scan();
        fx
    }

    fn find(fx: &Fixture, search: Search) -> Vec<String> {
        fx.index()
            .search(&search)
            .unwrap()
            .into_iter()
            .map(|h| h.path.to_string_lossy().into_owned())
            .collect()
    }

    fn query(q: &str) -> Search {
        Search {
            matcher: Some(Matcher::literal(
                q,
                Position::default(),
                Comparison::default(),
            )),
            ..Search::default()
        }
    }

    #[test]
    fn lists_everything_but_the_root() {
        let fx = fixture();
        assert_eq!(
            find(&fx, Search::default()),
            [
                "Archive",
                "Archive/2025",
                "Archive/2025/ACME old",
                "Clients",
                "Clients/ACME",
                "Clients/Équipe Rouge"
            ]
        );
    }

    #[test]
    fn matches_names_aliases_and_tags() {
        let fx = fixture();
        assert_eq!(
            find(&fx, query("acme")),
            ["Archive/2025/ACME old", "Clients/ACME"]
        );
        assert_eq!(find(&fx, query("equipe rouge")), ["Clients/Équipe Rouge"]);
        // By tag: "client" is the slug of both spellings; "Clients" also
        // contains it as a name.
        assert_eq!(
            find(&fx, query("client")),
            ["Clients", "Clients/ACME", "Clients/Équipe Rouge"]
        );
    }

    #[test]
    fn reports_what_matched() {
        let fx = fixture();
        let hits = fx.index().search(&query("activ")).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(
            hits[0].matched,
            Some(Matched {
                field: AttrField::Tag,
                value: "active".to_owned()
            })
        );
        assert_eq!(hits[0].aliases, ["acme"]);
        assert_eq!(hits[0].tags, ["active", "client"]);
        assert!(hits[0].id.is_some());
    }

    #[test]
    fn match_on_restricts_fields() {
        let fx = fixture();
        let names_only = Search {
            fields: Fields {
                name: true,
                alias: false,
                tag: false,
            },
            ..query("client")
        };
        assert_eq!(find(&fx, names_only), ["Clients"]);
        let tags_only = Search {
            fields: Fields {
                name: false,
                alias: false,
                tag: true,
            },
            ..query("client")
        };
        assert_eq!(
            find(&fx, tags_only),
            ["Clients/ACME", "Clients/Équipe Rouge"]
        );
    }

    #[test]
    fn tag_filter_is_exact_slug_and_all_must_match() {
        let fx = fixture();
        let t = |tags: &[&str]| Search {
            tags: tags.iter().map(|t| Name::new(t).unwrap()).collect(),
            ..Search::default()
        };
        assert_eq!(
            find(&fx, t(&["CLIENT"])),
            ["Clients/ACME", "Clients/Équipe Rouge"]
        );
        assert_eq!(find(&fx, t(&["client", "active"])), ["Clients/ACME"]);
        // Not a substring match.
        assert!(find(&fx, t(&["clien"])).is_empty());
        // Not inherited: Clients has no tag itself.
        assert!(!find(&fx, t(&["client"])).contains(&"Clients".to_owned()));
    }

    #[test]
    fn under_and_max_depth() {
        let fx = fixture();
        let s = Search {
            under: Some(PathBuf::from("Archive")),
            ..Search::default()
        };
        assert_eq!(find(&fx, s), ["Archive/2025", "Archive/2025/ACME old"]);
        let s = Search {
            under: Some(PathBuf::from("Archive")),
            max_depth: Some(1),
            ..Search::default()
        };
        assert_eq!(find(&fx, s), ["Archive/2025"]);
        let s = Search {
            max_depth: Some(1),
            ..Search::default()
        };
        assert_eq!(find(&fx, s), ["Archive", "Clients"]);
        // A sibling whose name starts the same is not "under".
        let s = Search {
            under: Some(PathBuf::from("Client")),
            ..Search::default()
        };
        assert!(find(&fx, s).is_empty());
    }

    #[test]
    fn glob_and_case_sensitive() {
        let fx = fixture();
        let glob = Search {
            matcher: Some(Matcher::glob("acme*", false)),
            ..Search::default()
        };
        assert_eq!(find(&fx, glob), ["Archive/2025/ACME old", "Clients/ACME"]);
        let exact_case = Search {
            matcher: Some(Matcher::literal(
                "ACME",
                Position::Exact,
                Comparison::NfcCaseSensitive,
            )),
            ..Search::default()
        };
        // Matches the name "ACME", not the alias "acme" (different case).
        assert_eq!(find(&fx, exact_case), ["Clients/ACME"]);
    }
}

mod listings {
    use super::*;

    #[test]
    fn tags_with_folder_counts() {
        let fx = Fixture::new(&["a", "b", "c"]);
        fx.tag("a", &[tag("Client"), tag("active")]);
        fx.tag("b", &[tag("client")]);
        let c = fx.tag("c", &[tag("orphan-only")]);
        fs::remove_file(fx.path("c").join(c.marker_name())).unwrap();
        fx.scan();
        let tags = fx.index().tags().unwrap();
        let summary: Vec<_> = tags.iter().map(|t| (t.name.as_str(), t.folders)).collect();
        // Spellings merge by slug; tags on orphaned metadata are not listed.
        assert_eq!(summary, [("active", 1), ("client", 2)]);
    }

    #[test]
    fn aliases_with_folders_and_duplicates() {
        let fx = Fixture::new(&["a", "b", "c"]);
        let a = fx.tag("a", &[alias("acme")]);
        let b = fx.tag("b", &[tag("t")]);
        fs::write(fx.root.meta_dir(&b).join("@ACME"), "").unwrap();
        let c = fx.tag("c", &[alias("solo")]);
        fs::remove_file(fx.path("c").join(c.marker_name())).unwrap();
        fx.scan();

        let aliases = fx.index().aliases().unwrap();
        let summary: Vec<_> = aliases
            .iter()
            .map(|e| {
                (
                    e.name.as_str(),
                    e.path.as_ref().map(|p| p.to_string_lossy().into_owned()),
                    e.duplicate,
                )
            })
            .collect();
        assert_eq!(
            summary,
            [
                ("acme", Some("a".to_owned()), true),
                ("ACME", Some("b".to_owned()), true),
                ("solo", None, false),
            ]
        );
        assert_eq!(aliases[0].id, a);
    }
}

mod moves {
    use super::*;

    #[test]
    fn recorded_move_within_a_root_is_not_reported() {
        let fx = Fixture::new(&["a/sub", "dest", "empty"]);
        fx.tag("a", &[alias("acme")]);
        fx.tag("a/sub", &[tag("deep")]);
        fx.scan();

        fs::rename(fx.path("a"), fx.path("dest/a2")).unwrap();
        fx.index()
            .record_move(Path::new("a"), Path::new("dest/a2"))
            .unwrap();
        assert!(fx.scan().is_clean());
        assert_eq!(fx.resolve("acme").unwrap(), fx.path("dest/a2"));
        // Parent links follow.
        assert_eq!(
            fx.rows(
                "SELECT CAST(p.path AS TEXT) FROM folder f JOIN folder p ON f.parent = p.rowid
                 WHERE f.path = CAST('dest/a2/sub' AS BLOB)"
            ),
            ["dest/a2"]
        );

        // Onto an empty directory, which disappears.
        fs::remove_dir(fx.path("empty")).unwrap();
        fs::rename(fx.path("dest/a2"), fx.path("empty")).unwrap();
        fx.index()
            .record_move(Path::new("dest/a2"), Path::new("empty"))
            .unwrap();
        assert!(fx.scan().is_clean());
    }

    #[test]
    fn recorded_moves_between_roots_are_not_reported() {
        let one = Fixture::new(&["a/sub"]);
        let two = Fixture::new(&[]);
        let id = one.tag("a", &[alias("acme"), tag("client")]);
        one.scan();
        two.scan();

        // What gy mv does: data, metadata, then both caches.
        fs::rename(one.path("a"), two.path("a")).unwrap();
        fs::rename(one.root.meta_dir(&id), two.root.meta_dir(&id))
            .or_else(|_| {
                fs::create_dir_all(two.root.byid_dir())?;
                fs::rename(one.root.meta_dir(&id), two.root.meta_dir(&id))
            })
            .unwrap();
        one.index()
            .record_removal(Path::new("a"), std::slice::from_ref(&id))
            .unwrap();
        two.index()
            .record_import(&two.root, Path::new("a"))
            .unwrap();

        assert!(one.scan().is_clean());
        assert!(two.scan().is_clean());
        assert_eq!(two.resolve("acme").unwrap(), two.path("a"));
    }
}
