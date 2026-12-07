//! `gy mv [OPTION]... SOURCE... DEST` (SPEC §5.7).

use std::fs;
use std::path::{Path, PathBuf};

use korgy::fsops::copy::Action;
use korgy::fsops::mv::{self, MoveOptions};
use korgy::id::Id;
use korgy::index::Index;
use korgy::root::Root;

use super::cp::{self, Transferred};
use super::{Context, Warning};
use crate::cli::MvArgs;
use crate::error::CliError;

pub fn run(ctx: &Context, args: &MvArgs) -> Result<(Transferred, Vec<Warning>), CliError> {
    let common = &args.common;
    let mut warnings = Vec::new();
    let pairs = cp::pairs(ctx, common, &mut warnings)?;
    let opts = MoveOptions {
        overwrite: cp::overwrite(ctx, common)?,
        update: common.update,
        backup: cp::backup(common)?,
    };
    let mut ask = cp::asker(ctx);
    let mut out = Transferred {
        verbose: common.verbose,
        moving: true,
        cwd: ctx.cwd.clone(),
        actions: Vec::new(),
        assigned: Vec::new(),
    };

    for (source, target) in pairs {
        // Where things are before the move: the source's parent remains.
        let is_dir = fs::symlink_metadata(&source).is_ok_and(|m| m.is_dir());
        let old = physical(&source);
        let from = source.parent().and_then(|p| Root::discover(p, None).ok());
        let to = target
            .parent()
            .and_then(|p| p.ancestors().find(|a| a.exists()))
            .and_then(|a| Root::discover(a, None).ok());

        // Metadata conflicts stop before anything moves.
        let meta_move = mv::plan_meta_move(&source, &target)?;
        let actions = mv::move_entry(&source, &target, &opts, &mut ask)?;
        let moved = actions
            .iter()
            .any(|a| matches!(a, Action::Renamed { .. } | Action::Removed { .. }));
        out.actions.extend(actions);
        if !moved {
            continue;
        }

        let mut carried: Vec<Id> = Vec::new();
        if let Some(mm) = &meta_move {
            mv::apply_meta_move(mm)?;
            match mm.to {
                Some(_) => carried.clone_from(&mm.ids),
                None => warnings.push(Warning::MetadataLeftBehind {
                    path: target.clone(),
                    count: mm.ids.len(),
                }),
            }
        }

        // Keep the caches in step (SPEC §6), folders only.
        if !is_dir {
            continue;
        }
        let new = physical(&target);
        let rel = |root: &Root, p: &Path| p.strip_prefix(root.path()).ok().map(Path::to_path_buf);
        match (&from, &to) {
            (Some(f), Some(t)) if f.path() == t.path() => {
                if let (Some(o), Some(n)) = (rel(f, &old), rel(f, &new)) {
                    warnings.extend(update_cache(ctx, f, |i| i.record_move(&o, &n)));
                }
            }
            _ => {
                if let (Some(f), Some(o)) = (&from, from.as_ref().and_then(|f| rel(f, &old))) {
                    warnings.extend(update_cache(ctx, f, |i| i.record_removal(&o, &carried)));
                }
                if let (Some(t), Some(n)) = (&to, to.as_ref().and_then(|t| rel(t, &new))) {
                    warnings.extend(update_cache(ctx, t, |i| i.record_import(t, &n)));
                }
            }
        }
    }
    Ok((out, warnings))
}

/// The path with its parent resolved (the entry itself is not followed,
/// so a link stays a link).
fn physical(path: &Path) -> PathBuf {
    match (path.parent().map(fs::canonicalize), path.file_name()) {
        (Some(Ok(parent)), Some(name)) => parent.join(name),
        _ => path.to_path_buf(),
    }
}

/// Applies `f` to the root's cache. No cache to update (none yet, or a
/// root without identifier) is fine; a failure is a warning, since the
/// move itself is done.
fn update_cache(
    ctx: &Context,
    root: &Root,
    f: impl FnOnce(&mut Index) -> korgy::Result<()>,
) -> Option<Warning> {
    // No cache directory: nothing to update.
    ctx.cache_home.as_ref()?;
    let result = ctx.index(root).and_then(|mut i| Ok(f(&mut i)?));
    match result {
        Ok(()) | Err(CliError::Korgy(korgy::Error::NoRootId { .. })) => None,
        Err(e) => Some(Warning::CacheNotUpdated {
            reason: e.to_string(),
        }),
    }
}
