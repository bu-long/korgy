//! Commands: one module per command. They return data and never print.

use std::path::{Path, PathBuf};

use korgy::index::{Index, Report};
use korgy::root::Root;

use crate::cli::Command;
use crate::error::CliError;

pub mod edit;
pub mod init;
pub mod scan;

/// Where a command runs: everything it would otherwise read from the
/// process environment, so commands can be tested.
#[derive(Debug, Clone)]
pub struct Context {
    pub cwd: PathBuf,
    pub home: Option<PathBuf>,
    /// `--root`, if given.
    pub root: Option<PathBuf>,
    /// The user's cache directory (DESIGN §6), if known.
    pub cache_home: Option<PathBuf>,
}

impl Context {
    pub fn from_env(root: Option<PathBuf>) -> Result<Self, CliError> {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        Ok(Self {
            cwd: std::env::current_dir().map_err(CliError::CurrentDir)?,
            home: home.clone(),
            root,
            cache_home: cache_home(home.as_deref()),
        })
    }

    /// The cache of `root`, opened.
    pub fn index(&self, root: &Root) -> Result<Index, CliError> {
        let cache_home = self.cache_home.as_deref().ok_or(CliError::NoCacheDir)?;
        let path = Index::path_for(cache_home, &root.read_id()?);
        Ok(Index::open(&path)?)
    }

    /// The root: `--root` if given, otherwise found from the current
    /// directory.
    pub fn root(&self) -> Result<Root, CliError> {
        Ok(match &self.root {
            Some(path) => Root::open(&self.cwd.join(path))?,
            None => Root::discover(&self.cwd, self.home.as_deref())?,
        })
    }
}

/// What a command returns, for the render layer.
#[derive(Debug)]
pub enum Output {
    Init(init::Initialized),
    Edit(edit::Edited),
    Scan(Report),
    Version(&'static str),
}

/// The user's cache directory (DESIGN §6): `~/Library/Caches` on macOS;
/// `$XDG_CACHE_HOME` (if absolute) or `~/.cache` elsewhere.
fn cache_home(home: Option<&Path>) -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        return home.map(|h| h.join("Library/Caches"));
    }
    std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| home.map(|h| h.join(".cache")))
}

pub fn run(command: Command, ctx: &Context) -> Result<Output, CliError> {
    match command {
        Command::Init { path } => init::run(ctx, path.as_deref()).map(Output::Init),
        Command::Tag(args) => edit::run(ctx, edit::What::Tag, &args, false).map(Output::Edit),
        Command::Alias { edit: args, force } => {
            edit::run(ctx, edit::What::Alias, &args, force).map(Output::Edit)
        }
        Command::Scan { full } => scan::run(ctx, full).map(Output::Scan),
        Command::Version => Ok(Output::Version(env!("CARGO_PKG_VERSION"))),
    }
}

/// `path` relative to the root, for display.
pub fn relative<'a>(root: &Root, path: &'a Path) -> &'a Path {
    path.strip_prefix(root.path()).unwrap_or(path)
}
