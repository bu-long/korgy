//! `gy scan [--full] [--prune [--yes]]` (SPEC §5.6).

use korgy::id::Id;
use korgy::index::Report;
use korgy::log::{self, Action, Entry};
use korgy::store;
use korgy::time::now_secs;

use super::{Context, Warning};
use crate::error::CliError;

/// What `gy scan` did.
#[derive(Debug)]
pub struct Scanned {
    pub report: Report,
    /// Orphaned metadata removed by `--prune`.
    pub pruned: Vec<Pruned>,
    /// `--prune` was asked but the user declined.
    pub prune_declined: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pruned {
    pub id: Id,
    /// Entries of `.korgy/byid/<id>/` that were removed.
    pub removed: Vec<String>,
}

pub fn run(
    ctx: &Context,
    full: bool,
    prune: bool,
    yes: bool,
) -> Result<(Scanned, Vec<Warning>), CliError> {
    let root = ctx.root()?;
    let mut index = ctx.index(&root)?;
    let report = index.scan(&root, full)?;
    let mut scanned = Scanned {
        report,
        pruned: Vec::new(),
        prune_declined: false,
    };
    let mut warnings = Vec::new();
    let orphans = scanned.report.orphans.clone();
    if !prune || orphans.is_empty() {
        return Ok((scanned, warnings));
    }

    // Destructive: confirm on a terminal, require --yes otherwise (SPEC §7).
    if !yes {
        let question = format!(
            "Delete the metadata of {} identifier{} that no folder carries?",
            orphans.len(),
            if orphans.len() == 1 { "" } else { "s" }
        );
        let Some(prompt) = ctx.prompt else {
            return Err(CliError::NeedsConfirmation);
        };
        if !prompt(&question).map_err(CliError::Prompt)? {
            scanned.prune_declined = true;
            return Ok((scanned, warnings));
        }
    }

    for id in orphans {
        let removed = store::prune(&root, &id)?;
        let secs = now_secs();
        // The deletion is done; failing to log it must not hide that.
        if let Err(e) = log::record(
            &root,
            &Entry::new(Action::Prune, &id, removed.clone(), secs),
            secs,
        ) {
            warnings.push(Warning::NotLogged {
                id: id.clone(),
                reason: e.to_string(),
            });
        }
        index.forget(&id)?;
        scanned.pruned.push(Pruned { id, removed });
    }
    Ok((scanned, warnings))
}

#[cfg(test)]
mod tests {
    use super::*;
    use korgy::ErrorKind;
    use korgy::root::Root;
    use std::fs;
    use tempfile::TempDir;

    /// A root with one tagged folder `a` and one orphaned identifier whose
    /// metadata holds `@gone` and `#old`.
    struct Fixture {
        _tmp: TempDir,
        _cache: TempDir,
        ctx: Context,
        root: Root,
        orphan: Id,
    }

    fn fixture() -> Fixture {
        let tmp = TempDir::new().unwrap();
        let cache = TempDir::new().unwrap();
        let base = fs::canonicalize(tmp.path()).unwrap();
        let root = Root::init(&base).unwrap();
        fs::create_dir(base.join("a")).unwrap();
        fs::write(base.join("a/.=k3f9x2m7q8ab"), "").unwrap();
        let kept = root.meta_dir(&Id::parse("k3f9x2m7q8ab").unwrap());
        fs::create_dir_all(&kept).unwrap();
        fs::write(kept.join("#kept"), "").unwrap();
        let orphan = Id::parse("000000000000").unwrap();
        let dir = root.meta_dir(&orphan);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("@gone"), "").unwrap();
        fs::write(dir.join("#old"), "").unwrap();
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
        Fixture {
            _tmp: tmp,
            _cache: cache,
            ctx,
            root,
            orphan,
        }
    }

    #[test]
    fn scan_without_prune_only_reports() {
        let fx = fixture();
        let (s, _) = run(&fx.ctx, false, false, false).unwrap();
        assert_eq!(s.report.orphans, std::slice::from_ref(&fx.orphan));
        assert!(s.pruned.is_empty());
        assert!(fx.root.meta_dir(&fx.orphan).exists());
    }

    #[test]
    fn prune_with_yes_deletes_and_logs() {
        let fx = fixture();
        let (s, warnings) = run(&fx.ctx, false, true, true).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(
            s.pruned,
            [Pruned {
                id: fx.orphan.clone(),
                removed: vec!["#old".into(), "@gone".into()],
            }]
        );
        assert!(!fx.root.meta_dir(&fx.orphan).exists());
        // The folder's own metadata is untouched.
        assert!(fx.root.byid_dir().join("k3f9x2m7q8ab/#kept").exists());

        let entries = log::read_all(&fx.root).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].action, Action::Prune);
        assert_eq!(entries[0].id, "000000000000");
        assert_eq!(entries[0].removed, ["#old", "@gone"]);

        // Nothing left to prune, and the cache forgot the alias.
        let (s, _) = run(&fx.ctx, false, true, true).unwrap();
        assert!(s.report.orphans.is_empty() && s.pruned.is_empty());
        let mut index = fx.ctx.index(&fx.root).unwrap();
        assert!(index.aliases().unwrap().is_empty());
        index.scan(&fx.root, false).unwrap();
    }

    #[test]
    fn prune_without_terminal_needs_yes() {
        let fx = fixture();
        let err = run(&fx.ctx, false, true, false).unwrap_err();
        assert!(matches!(err, CliError::NeedsConfirmation));
        assert_eq!(err.kind(), ErrorKind::Usage);
        assert!(fx.root.meta_dir(&fx.orphan).exists());
    }

    #[test]
    fn prune_asks_and_respects_the_answer() {
        let mut fx = fixture();
        fx.ctx.prompt = Some(|_| Ok(false));
        let (s, _) = run(&fx.ctx, false, true, false).unwrap();
        assert!(s.prune_declined && s.pruned.is_empty());
        assert!(fx.root.meta_dir(&fx.orphan).exists());
        assert!(log::read_all(&fx.root).unwrap().is_empty());

        fx.ctx.prompt = Some(|q| {
            assert_eq!(
                q,
                "Delete the metadata of 1 identifier that no folder carries?"
            );
            Ok(true)
        });
        let (s, _) = run(&fx.ctx, false, true, false).unwrap();
        assert_eq!(s.pruned.len(), 1);
        assert!(!fx.root.meta_dir(&fx.orphan).exists());
    }
}
