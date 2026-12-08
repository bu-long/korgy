//! Commands: one module per command. They return data and never print.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use korgy::index::Index;
use korgy::root::Root;
use korgy::store::{Attr, Plan};

use crate::cli::{Command, GetResource};
use crate::config::Config;
use crate::error::CliError;

pub mod completion;
pub mod config;
pub mod cp;
pub mod describe;
pub mod edit;
pub mod find;
pub mod get;
pub mod init;
pub mod ls;
pub mod mv;
pub mod scan;

/// Where a command runs: everything it would otherwise read from the
/// process environment, so commands can be tested.
#[derive(Debug, Clone)]
pub struct Context {
    pub cwd: PathBuf,
    pub home: Option<PathBuf>,
    /// `--root`, else `KORGY_ROOT`, if given.
    pub root: Option<PathBuf>,
    /// The configuration's current named root (`gy config use-root`).
    pub named_root: Option<PathBuf>,
    /// Where the user configuration lives (`gy config`).
    pub config_path: Option<PathBuf>,
    /// The user's cache directory (DESIGN §6), if known.
    pub cache_home: Option<PathBuf>,
    /// Age after which answers from the cache come with a warning
    /// (SPEC §6).
    pub stale_after: Duration,
    /// Asks the user a yes/no question; `None` when stdin or stderr is
    /// not a terminal, so destructive commands need `--yes`.
    pub prompt: Option<fn(&str) -> std::io::Result<bool>>,
}

/// Default for [`Context::stale_after`]: `KORGY_STALE_AFTER` and the
/// configuration's `stale-after` override it.
pub const STALE_AFTER: Duration = Duration::from_secs(24 * 60 * 60);

/// Something the user should know, printed on stderr; the command still
/// succeeds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Warning {
    /// The cache answered, but its last scan is old.
    StaleCache { age: Duration },
    /// The filesystem changed but the cache could not be updated.
    CacheNotUpdated { reason: String },
    /// Metadata was pruned but the log entry could not be written.
    NotLogged { id: korgy::id::Id, reason: String },
    /// A directory could not be read; the rest was searched.
    Unreadable { path: PathBuf, reason: String },
    /// A copy has metadata but lands outside every root.
    MetadataNotCopied { path: PathBuf },
    /// Folders moved out of every root; their metadata stays, orphaned.
    MetadataLeftBehind { path: PathBuf, count: usize },
}

/// A command's result and its warnings.
#[derive(Debug)]
pub struct Response {
    pub output: Output,
    pub warnings: Vec<Warning>,
}

impl Context {
    /// The context from the process environment and the user
    /// configuration (DESIGN §3: flag, then `KORGY_*`, then configuration,
    /// then default).
    pub fn from_env(
        root: Option<PathBuf>,
        config: &Config,
        config_path: Option<PathBuf>,
    ) -> Result<Self, CliError> {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let stale_after = match std::env::var("KORGY_STALE_AFTER") {
            Ok(s) => crate::config::parse_duration(&s).map_err(|message| CliError::Env {
                name: "KORGY_STALE_AFTER",
                message,
            })?,
            Err(_) => config.stale_after().unwrap_or(STALE_AFTER),
        };
        Ok(Self {
            cwd: std::env::current_dir().map_err(CliError::CurrentDir)?,
            home: home.clone(),
            root: root.or_else(|| std::env::var_os("KORGY_ROOT").map(PathBuf::from)),
            named_root: config.current_root_path().map(Path::to_path_buf),
            config_path,
            cache_home: cache_home(home.as_deref()),
            stale_after,
            prompt: None,
        })
    }

    /// The cache of `root`, opened.
    pub fn index(&self, root: &Root) -> Result<Index, CliError> {
        let cache_home = self.cache_home.as_deref().ok_or(CliError::NoCacheDir)?;
        let path = Index::path_for(cache_home, &root.read_id()?);
        Ok(Index::open(&path)?)
    }

    /// A warning if the cache's last scan is older than `stale_after`.
    pub fn stale_warning(&self, index: &Index) -> Result<Option<Warning>, CliError> {
        let Some(last) = index.last_scan()? else {
            return Ok(None);
        };
        let age = SystemTime::now()
            .duration_since(last)
            .unwrap_or(Duration::ZERO);
        Ok((age > self.stale_after).then_some(Warning::StaleCache { age }))
    }

    /// Records a change made through `gy` in the cache. Returns a warning
    /// if that fails; nothing if there is no cache to update (no cache
    /// directory, or a root without identifier).
    pub fn record_change(
        &self,
        root: &Root,
        plan: &Plan,
        add: &[Attr],
        remove: &[Attr],
    ) -> Option<Warning> {
        if self.cache_home.is_none() || plan.is_empty() {
            return None;
        }
        let result = self
            .index(root)
            .and_then(|mut index| Ok(index.record_change(root, plan, add, remove)?));
        match result {
            Ok(()) | Err(CliError::Korgy(korgy::Error::NoRootId { .. })) => None,
            Err(e) => Some(Warning::CacheNotUpdated {
                reason: e.to_string(),
            }),
        }
    }

    /// The root: `--root` if given, otherwise found from the current
    /// directory.
    pub fn root(&self) -> Result<Root, CliError> {
        // SPEC §1.1: --root and named roots override discovery.
        Ok(match (&self.root, &self.named_root) {
            (Some(path), _) => Root::open(&self.cwd.join(path))?,
            (None, Some(path)) => Root::open(path)?,
            (None, None) => Root::discover(&self.cwd, self.home.as_deref())?,
        })
    }
}

/// What a command returns, for the render layer.
#[derive(Debug)]
pub enum Output {
    Init(init::Initialized),
    Edit(edit::Edited),
    Describe(describe::Described),
    Ls(ls::Listing),
    Found(find::FindResult),
    Transferred(cp::Transferred),
    Config(config::ConfigOutput),
    /// Shell code, printed as is.
    Completion(String),
    Folders(get::FolderList),
    Tags(get::TagList),
    Aliases(get::AliasList),
    // Boxed: a scan report is much larger than the other outputs.
    Scan(Box<scan::Scanned>),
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

pub fn run(command: Command, ctx: &Context) -> Result<Response, CliError> {
    let edit = |what, args, force| {
        edit::run(ctx, what, args, force).map(|(edited, warnings)| Response {
            output: Output::Edit(edited),
            warnings,
        })
    };
    let plain = |output| Response {
        output,
        warnings: Vec::new(),
    };
    match command {
        Command::Init { path } => init::run(ctx, path.as_deref()).map(|i| plain(Output::Init(i))),
        Command::Tag(args) => edit(edit::What::Tag, &args, false),
        Command::Alias { edit: args, force } => edit(edit::What::Alias, &args, force),
        Command::Mv(args) => mv::run(ctx, &args).map(|(t, warnings)| Response {
            output: Output::Transferred(t),
            warnings,
        }),
        Command::Cp(args) => cp::run(ctx, &args).map(|(t, warnings)| Response {
            output: Output::Transferred(t),
            warnings,
        }),
        Command::Find(args) => find::run(ctx, &args).map(|(f, warnings)| Response {
            output: Output::Found(f),
            warnings,
        }),
        Command::Ls(args) => ls::run(ctx, &args).map(|(l, warnings)| Response {
            output: Output::Ls(l),
            warnings,
        }),
        Command::Describe(args) => describe::run(ctx, &args).map(|(d, warnings)| Response {
            output: Output::Describe(d),
            warnings,
        }),
        Command::Get { resource } => {
            let (output, warnings) = match resource {
                GetResource::Folder(args) => {
                    get::run(ctx, &args).map(|(l, w)| (Output::Folders(l), w))
                }
                GetResource::Tags(args) => get::tags(ctx, &args).map(|(l, w)| (Output::Tags(l), w)),
                GetResource::Aliases(args) => {
                    get::aliases(ctx, &args).map(|(l, w)| (Output::Aliases(l), w))
                }
            }?;
            Ok(Response { output, warnings })
        }
        Command::Scan { full, prune, yes } => {
            scan::run(ctx, full, prune, yes).map(|(s, warnings)| Response {
                output: Output::Scan(Box::new(s)),
                warnings,
            })
        }
        Command::Completion { shell } => {
            completion::run(shell).map(|s| plain(Output::Completion(s)))
        }
        Command::Config { action } => config::run(ctx, action).map(plain),
        Command::Version => Ok(plain(Output::Version(env!("CARGO_PKG_VERSION")))),
    }
}

/// `path` relative to the root, for display.
pub fn relative<'a>(root: &Root, path: &'a Path) -> &'a Path {
    path.strip_prefix(root.path()).unwrap_or(path)
}
