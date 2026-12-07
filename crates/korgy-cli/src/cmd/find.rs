//! `gy find [STARTING-POINT]... [EXPRESSION]` (SPEC §5.7).

use std::path::PathBuf;

use korgy::fsops::find::{self, Walk};
use korgy::time::now_secs;

use super::{Context, Warning, ls};
use crate::cli::{FindArgs, OutputFormat};
use crate::error::CliError;

/// What `gy find` printed, and how.
#[derive(Debug)]
pub struct FindResult {
    pub walk: Walk,
    /// `--output`; `None` prints paths as GNU find does.
    pub format: Option<OutputFormat>,
}

pub fn run(ctx: &Context, args: &FindArgs) -> Result<(FindResult, Vec<Warning>), CliError> {
    // As GNU find: starting points end at the first argument that starts
    // an expression.
    let split = args
        .args
        .iter()
        .position(|a| a.starts_with('-') || a == "(" || a == "!")
        .unwrap_or(args.args.len());
    let (start_args, expression_args) = args.args.split_at(split);

    let root = ctx.root().ok();
    let mut warnings = Vec::new();
    let defaults = [".".to_owned()];
    let start_args = if start_args.is_empty() {
        &defaults[..]
    } else {
        start_args
    };
    let mut starts = Vec::new();
    for s in start_args {
        let shown = PathBuf::from(s);
        let path = ls::resolve(ctx, root.as_ref(), &shown, &mut warnings)?;
        starts.push((shown, path));
    }

    let expression = find::parse(expression_args, &ctx.cwd)?;
    let mut walk = find::walk(&starts, &expression, root.as_ref(), now_secs())?;

    // Structured output carries the metadata of the folders found.
    if let (Some(OutputFormat::Json | OutputFormat::Yaml), Some(root)) = (args.output, &root) {
        for f in &mut walk.found {
            f.entry.load_meta(root);
        }
    }
    for (path, reason) in &walk.errors {
        warnings.push(Warning::Unreadable {
            path: path.clone(),
            reason: reason.clone(),
        });
    }
    Ok((
        FindResult {
            walk,
            format: args.output,
        },
        warnings,
    ))
}
