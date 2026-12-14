//! `gy scan [--full]` (SPEC §5.6).
//!
//! Metadata lives in the folders (SPEC §3.1), so it cannot be orphaned:
//! there is nothing to prune.

use korgy::index::Report;

use super::{Context, Warning};
use crate::error::CliError;

/// What `gy scan` found.
#[derive(Debug)]
pub struct Scanned {
    pub report: Report,
}

pub fn run(ctx: &Context, full: bool) -> Result<(Scanned, Vec<Warning>), CliError> {
    let root = ctx.root()?;
    let mut index = ctx.index(&root)?;
    let report = index.scan(&root, full)?;
    Ok((Scanned { report }, Vec::new()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::STALE_AFTER;
    use korgy::root::Root;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn scans_and_compares() {
        let tmp = TempDir::new().unwrap();
        let cache = TempDir::new().unwrap();
        let base = fs::canonicalize(tmp.path()).unwrap();
        Root::init(&base).unwrap();
        fs::create_dir(base.join("a")).unwrap();
        let ctx = Context {
            cwd: base.clone(),
            home: Some(base),
            root: None,
            named_root: None,
            config_path: None,
            cache_home: Some(cache.path().to_path_buf()),
            stale_after: STALE_AFTER,
            prompt: None,
        };
        let (first, _) = run(&ctx, false).unwrap();
        assert!(!first.report.compared);
        assert_eq!(first.report.folders, 2);
        let (second, _) = run(&ctx, false).unwrap();
        assert!(second.report.compared && second.report.is_clean());
    }
}
