//! `gy scan [--full]` (SPEC §5.6).

use korgy::index::Report;

use super::Context;
use crate::error::CliError;

pub fn run(ctx: &Context, full: bool) -> Result<Report, CliError> {
    let root = ctx.root()?;
    let mut index = ctx.index(&root)?;
    Ok(index.scan(&root, full)?)
}
