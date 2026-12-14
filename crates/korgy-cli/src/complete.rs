//! Shell completion (SPEC §5.8): subcommands and options come from the
//! command definitions; folder references also complete `@alias`es, read
//! from the cache.
//!
//! Completion must be instant and never fail loudly: it never scans, and
//! any problem (no root, no cache) just gives no alias candidates.

use std::ffi::OsStr;

use clap::builder::StyledStr;
use clap_complete::engine::{CompletionCandidate, PathCompleter, ValueCompleter};
use korgy::slug::slug;

use crate::cmd::Context;
use crate::config;

/// A folder reference: `@alias`, else a directory path.
pub fn folder_ref(current: &OsStr) -> Vec<CompletionCandidate> {
    reference(current, PathCompleter::dir())
}

/// A file or folder reference: `@alias`, else any path.
pub fn path_ref(current: &OsStr) -> Vec<CompletionCandidate> {
    reference(current, PathCompleter::any())
}

/// The named roots of the configuration (`gy config use-root`).
pub fn root_name(current: &OsStr) -> Vec<CompletionCandidate> {
    let current = current.to_string_lossy();
    let Some(cfg) = load_config() else {
        return Vec::new();
    };
    cfg.roots
        .iter()
        .filter(|(name, _)| name.starts_with(current.as_ref()))
        .map(|(name, path)| {
            CompletionCandidate::new(name).help(Some(StyledStr::from(path.display().to_string())))
        })
        .collect()
}

fn reference(current: &OsStr, paths: PathCompleter) -> Vec<CompletionCandidate> {
    match current.to_str().and_then(|s| s.strip_prefix('@')) {
        Some(prefix) => {
            let Some(cfg) = load_config() else {
                return Vec::new();
            };
            Context::from_env(None, &cfg, None)
                .ok()
                .map(|ctx| aliases(&ctx, prefix))
                .unwrap_or_default()
        }
        None => paths.complete(current),
    }
}

/// `@alias` candidates starting with `prefix` (compared by slug), each
/// with its folder as help.
pub fn aliases(ctx: &Context, prefix: &str) -> Vec<CompletionCandidate> {
    let Ok(root) = ctx.root() else {
        return Vec::new();
    };
    let Ok(index) = ctx.index(&root) else {
        return Vec::new();
    };
    let Ok(entries) = index.aliases() else {
        return Vec::new();
    };
    let wanted = slug(prefix);
    let mut out: Vec<CompletionCandidate> = entries
        .into_iter()
        .filter(|e| e.slug.starts_with(&wanted))
        .map(|e| {
            let help = e.path.map(|p| StyledStr::from(p.display().to_string()));
            CompletionCandidate::new(format!("@{}", e.name)).help(help)
        })
        .collect();
    out.dedup_by(|a, b| a.get_value() == b.get_value());
    out
}

fn load_config() -> Option<config::Config> {
    let env = |n: &str| std::env::var(n).ok();
    match config::path(&env) {
        Some(p) => config::load(&p).ok(),
        None => Some(config::Config::default()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::STALE_AFTER;
    use korgy::name::Name;
    use korgy::root::Root;
    use korgy::store::{self, Attr};
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn alias_candidates_from_the_cache() {
        let tmp = TempDir::new().unwrap();
        let cache = TempDir::new().unwrap();
        let base = fs::canonicalize(tmp.path()).unwrap();
        let root = Root::init(&base).unwrap();
        for (dir, alias) in [
            ("Clients/ACME", "acme"),
            ("Clients/Équipe", "équipe"),
            ("Old", "archive"),
        ] {
            fs::create_dir_all(base.join(dir)).unwrap();
            let add = [Attr::alias(Name::new(alias).unwrap())];
            let p = store::plan(&root, &base.join(dir), &add, &[]).unwrap();
            store::apply(&root, &p).unwrap();
        }
        let ctx = Context {
            cwd: base.clone(),
            home: Some(base.clone()),
            root: None,
            named_root: None,
            config_path: None,
            cache_home: Some(cache.path().to_path_buf()),
            stale_after: STALE_AFTER,
            prompt: None,
        };
        let names = |prefix: &str| -> Vec<String> {
            aliases(&ctx, prefix)
                .iter()
                .map(|c| c.get_value().to_string_lossy().into_owned())
                .collect()
        };
        // No cache yet: no candidates (completion never scans).
        assert!(names("").is_empty());
        ctx.index(&root).unwrap().scan(&root, true).unwrap();
        assert_eq!(names(""), ["@acme", "@archive", "@équipe"]);
        assert_eq!(names("a"), ["@acme", "@archive"]);
        // By slug: "eq" finds "équipe".
        assert_eq!(names("EQ"), ["@équipe"]);
        let help = aliases(&ctx, "acme")[0].get_help().unwrap().to_string();
        assert_eq!(help, "Clients/ACME");
    }
}
