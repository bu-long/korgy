//! `gy cp [OPTION]... SOURCE... DEST` (SPEC §5.7).

use std::path::{Path, PathBuf};

use korgy::fsops::copy::{self, Action, CopyOptions, Preserve};
use korgy::fsops::transfer::{self, Backup, BackupControl, Overwrite};
use korgy::id::Id;

use super::{Context, Warning, edit};
use crate::cli::{CpArgs, TransferArgs};
use crate::error::CliError;

/// What `cp` (or `mv`) did, for `-v`.
#[derive(Debug)]
pub struct Transferred {
    pub verbose: bool,
    /// `gy mv`: copies across filesystems print as `copied`.
    pub moving: bool,
    /// To show paths relative to it.
    pub cwd: PathBuf,
    pub actions: Vec<Action>,
    /// Copied folders that got a new identifier.
    pub assigned: Vec<(PathBuf, Id)>,
}

pub fn run(ctx: &Context, args: &CpArgs) -> Result<(Transferred, Vec<Warning>), CliError> {
    let common = &args.common;
    let mut warnings = Vec::new();
    let pairs = pairs(ctx, common, &mut warnings)?;
    let recursive = args.recursive || args.archive;
    let opts = CopyOptions {
        recursive,
        // GNU: without -R (or with -L), a source that is a link is followed.
        dereference: !recursive,
        preserve: preserve(args)?,
        overwrite: overwrite(ctx, common)?,
        force: common.force,
        update: common.update,
        backup: backup(common)?,
        // A copy never carries a root's .korgy/ (it would clone the root).
        exact: false,
        // Decided per destination below.
        keep_markers: false,
    };

    let mut ask = asker(ctx);
    let mut out = Transferred {
        verbose: common.verbose,
        moving: false,
        cwd: ctx.cwd.clone(),
        actions: Vec::new(),
        assigned: Vec::new(),
    };
    for (source, target) in pairs {
        // SPEC §5.7: inside a root, copies get new identifiers (planned
        // first, so conflicts stop before any copy); outside every root,
        // the markers are copied untouched; --no-meta copies none.
        let dest = copy::destination_root(&target);
        let plan = match (&dest, args.no_meta) {
            (Some(dest), false) => {
                copy::plan_metadata(&source, &target, dest, &opts, args.copy_aliases)?
            }
            _ => copy::MetaPlan::default(),
        };
        let opts = CopyOptions {
            keep_markers: dest.is_none() && !args.no_meta,
            ..opts.clone()
        };
        out.actions
            .extend(copy::copy(&source, &target, &opts, &mut ask)?);
        for a in copy::apply_metadata(plan)? {
            if let Some(w) = ctx.record_change(&a.root, &a.plan, &a.added, &[]) {
                warnings.push(w);
            }
            if let Some(id) = a.plan.id {
                out.assigned.push((a.plan.folder, id));
            }
        }
    }
    Ok((out, warnings))
}

/// Resolves the paths (`@alias` through the cache; others relative to the
/// current directory, as GNU) and pairs sources with targets.
pub fn pairs(
    ctx: &Context,
    args: &TransferArgs,
    warnings: &mut Vec<Warning>,
) -> Result<Vec<(PathBuf, PathBuf)>, CliError> {
    let mut resolve = |p: &Path| -> Result<PathBuf, CliError> {
        if p.to_str().is_some_and(|s| s.starts_with('@')) {
            edit::resolve(ctx, &ctx.root()?, p, warnings)
        } else {
            Ok(ctx.cwd.join(p))
        }
    };
    let paths = args
        .paths
        .iter()
        .map(|p| resolve(p))
        .collect::<Result<Vec<_>, _>>()?;
    let target_dir = args
        .target_directory
        .as_deref()
        .map(&mut resolve)
        .transpose()?;
    Ok(transfer::targets(
        &paths,
        target_dir.as_deref(),
        args.no_target_directory,
    )?)
}

pub fn overwrite(ctx: &Context, args: &TransferArgs) -> Result<Overwrite, CliError> {
    Ok(if args.interactive {
        if ctx.prompt.is_none() {
            return Err(CliError::CannotAsk);
        }
        Overwrite::Ask
    } else if args.no_clobber {
        Overwrite::Never
    } else {
        Overwrite::Replace
    })
}

pub fn backup(args: &TransferArgs) -> Result<Option<Backup>, CliError> {
    let control = match (&args.backup, args.backup_default) {
        (Some(c), _) => BackupControl::parse(c)?,
        (None, true) => Some(BackupControl::Existing),
        (None, false) => None,
    };
    Ok(control.map(|control| Backup {
        control,
        suffix: args.suffix.clone(),
    }))
}

/// `-i`: asks on the terminal (checked by [`overwrite`]).
pub fn asker(ctx: &Context) -> impl FnMut(&Path) -> bool + '_ {
    move |target: &Path| {
        let shown = target.strip_prefix(&ctx.cwd).unwrap_or(target);
        ctx.prompt
            .is_some_and(|ask| ask(&format!("overwrite '{}'?", shown.display())).unwrap_or(false))
    }
}

fn preserve(args: &CpArgs) -> Result<Preserve, CliError> {
    if args.archive {
        return Ok(Preserve::ALL);
    }
    let mut p = if args.preserve_default {
        Preserve::ALL
    } else {
        Preserve::default()
    };
    for attr in args.preserve.iter().flatten() {
        match attr.as_str() {
            "mode" => p.mode = true,
            "ownership" => p.ownership = true,
            "timestamps" => p.timestamps = true,
            "all" => p = Preserve::ALL,
            other => {
                return Err(korgy::Error::BadTarget {
                    message: format!(
                        "invalid --preserve attribute '{other}': use mode, ownership, timestamps or all"
                    ),
                }
                .into());
            }
        }
    }
    Ok(p)
}
