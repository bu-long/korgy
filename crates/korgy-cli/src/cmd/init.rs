//! `gy init [PATH]` (SPEC §5.8).

use std::path::{Path, PathBuf};

use korgy::root::Root;

use super::Context;
use crate::error::CliError;

#[derive(Debug, PartialEq, Eq)]
pub struct Initialized {
    /// The new root (absolute).
    pub path: PathBuf,
}

pub fn run(ctx: &Context, path: Option<&Path>) -> Result<Initialized, CliError> {
    let dir = path.map_or_else(|| ctx.cwd.clone(), |p| ctx.cwd.join(p));
    let root = Root::init(&dir)?;
    Ok(Initialized {
        path: root.path().to_path_buf(),
    })
}
