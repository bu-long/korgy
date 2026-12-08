//! Command-line definitions (DESIGN §8): `gy <verb> <resource> [ARGS]`.

use std::path::PathBuf;

use clap::{ArgGroup, Args, Parser, Subcommand, ValueEnum};
use clap_complete::engine::ArgValueCompleter;

/// Search and organize folders with stable IDs, aliases and tags.
#[derive(Debug, Parser)]
#[command(name = "gy", version)]
pub struct Cli {
    /// Use this root instead of finding it from the current directory.
    #[arg(long, global = true, value_name = "PATH")]
    pub root: Option<PathBuf>,

    /// When to use colors; `auto` follows NO_COLOR, CLICOLOR_FORCE and
    /// whether the output is a terminal [default: KORGY_COLOR, the
    /// configuration, else auto].
    #[arg(long, global = true, value_enum, value_name = "WHEN")]
    pub color: Option<ColorChoice>,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Make a directory a Korgy root (creates .korgy/ in it).
    Init {
        /// The directory; defaults to the current one.
        path: Option<PathBuf>,
    },
    /// Add or remove tags on a folder.
    Tag(EditArgs),
    /// Add or remove aliases on a folder.
    Alias {
        #[command(flatten)]
        edit: EditArgs,
        /// Add an alias even if another folder already uses it.
        #[arg(long)]
        force: bool,
    },
    /// Move or rename files and folders (GNU mv options); metadata follows.
    #[command(disable_help_flag = true)]
    Mv(MvArgs),
    /// Copy files and folders (GNU cp options); copies get new identifiers.
    #[command(disable_help_flag = true)]
    Cp(CpArgs),
    /// Search the tree with GNU find expressions and Korgy tests.
    #[command(disable_help_flag = true)]
    Find(FindArgs),
    /// List directory contents, with aliases and tags (GNU ls options).
    #[command(disable_help_flag = true)]
    Ls(LsArgs),
    /// Show everything about one folder.
    Describe(DescribeArgs),
    /// Search folders, or list tags or aliases.
    Get {
        #[command(subcommand)]
        resource: GetResource,
    },
    /// Update the cache from the filesystem and report changes made
    /// outside Korgy.
    Scan {
        /// Rebuild the cache from scratch, without a change report.
        #[arg(long)]
        full: bool,
        /// Delete the metadata of identifiers no folder carries, after
        /// confirmation, and record it in .korgy/log/.
        #[arg(long)]
        prune: bool,
        /// Do not ask for confirmation (required without a terminal).
        #[arg(long, requires = "prune")]
        yes: bool,
    },
    /// Print the shell code that enables completion:
    /// `source <(gy completion zsh)`, `gy completion fish | source`.
    Completion { shell: Shell },
    /// View and change the user configuration; named roots.
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Print the version.
    Version,
}

/// `gy config` (SPEC §5.8), kubectl-style.
#[derive(Debug, Subcommand)]
pub enum ConfigAction {
    /// Print the configuration file.
    View,
    /// Set color, stale-after, current-root or roots.NAME (a root's path).
    Set { key: String, value: String },
    /// Remove a setting or a named root.
    Unset { key: String },
    /// List the named roots.
    GetRoots(ListArgs),
    /// Use this named root when no --root is given.
    UseRoot {
        #[arg(add = ArgValueCompleter::new(crate::complete::root_name))]
        name: String,
    },
}

/// The resource a command acts on (SPEC §4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum FolderResource {
    #[value(name = "folder", alias = "folders", alias = "fo")]
    Folder,
}

/// Options `gy cp` and `gy mv` share (GNU, SPEC §5.7).
#[derive(Debug, Args)]
pub struct TransferArgs {
    /// SOURCE... DEST, or SOURCE... with -t (paths or @alias).
    #[arg(value_name = "SOURCE... DEST", required = true, add = ArgValueCompleter::new(crate::complete::path_ref))]
    pub paths: Vec<PathBuf>,
    /// Ask before overwriting.
    #[arg(short = 'i', long, overrides_with_all = ["no_clobber", "force"])]
    pub interactive: bool,
    /// Never overwrite an existing file.
    #[arg(short = 'n', long, overrides_with_all = ["interactive", "force"])]
    pub no_clobber: bool,
    /// Do not ask before overwriting (cp: also remove targets that cannot
    /// be opened).
    #[arg(short = 'f', long, overrides_with_all = ["interactive", "no_clobber"])]
    pub force: bool,
    /// Only replace a target older than its source, or missing.
    #[arg(short = 'u', long)]
    pub update: bool,
    /// Explain what is being done.
    #[arg(short = 'v', long)]
    pub verbose: bool,
    /// Copy or move every SOURCE into DIRECTORY.
    #[arg(short = 't', long, value_name = "DIRECTORY", add = ArgValueCompleter::new(crate::complete::path_ref))]
    pub target_directory: Option<PathBuf>,
    /// Treat DEST as a normal file, even if it is a directory.
    #[arg(short = 'T', long, conflicts_with = "target_directory")]
    pub no_target_directory: bool,
    /// Back up each existing target: none/off, numbered/t, existing/nil,
    /// simple/never (default: existing).
    #[arg(long, value_name = "CONTROL", num_args = 0..=1, require_equals = true, default_missing_value = "existing")]
    pub backup: Option<String>,
    /// Like --backup, without a CONTROL.
    #[arg(short = 'b')]
    pub backup_default: bool,
    /// Suffix of simple backups.
    #[arg(short = 'S', long, value_name = "SUFFIX", default_value = "~")]
    pub suffix: String,
    /// Print help.
    #[arg(long, action = clap::ArgAction::Help)]
    pub help: Option<bool>,
}

/// Arguments of `gy mv` (SPEC §5.7).
#[derive(Debug, Args)]
pub struct MvArgs {
    #[command(flatten)]
    pub common: TransferArgs,
}

/// Arguments of `gy cp` (SPEC §5.7).
#[derive(Debug, Args)]
pub struct CpArgs {
    #[command(flatten)]
    pub common: TransferArgs,
    /// Copy directories recursively.
    #[arg(short = 'r', short_alias = 'R', long)]
    pub recursive: bool,
    /// Same as -R --preserve=all, without following links.
    #[arg(short = 'a', long)]
    pub archive: bool,
    /// Same as --preserve=mode,ownership,timestamps.
    #[arg(short = 'p')]
    pub preserve_default: bool,
    /// Preserve these attributes: mode, ownership, timestamps, all.
    #[arg(long, value_name = "ATTR_LIST", num_args = 0..=1, require_equals = true, default_missing_value = "mode,ownership,timestamps", value_delimiter = ',')]
    pub preserve: Option<Vec<String>>,
    /// Copy no Korgy metadata.
    #[arg(long, conflicts_with = "copy_aliases")]
    pub no_meta: bool,
    /// Also copy aliases, with the suffix `-copy`; fails if one is taken.
    #[arg(long)]
    pub copy_aliases: bool,
}

/// Arguments of `gy find` (SPEC §5.7). The expression is parsed by Korgy,
/// not clap (DESIGN §8), so options of `gy find` itself come first.
#[derive(Debug, Args)]
pub struct FindArgs {
    /// Output format of the results (`-o` is OR, as in GNU find).
    #[arg(long, value_enum, value_name = "FORMAT")]
    pub output: Option<OutputFormat>,
    /// Print help.
    #[arg(long, action = clap::ArgAction::Help)]
    pub help: Option<bool>,
    /// Starting points (paths or @alias; default `.`), then the expression:
    /// tests -name -iname -path -ipath -regex -iregex -type d|f|l -mtime
    /// -mmin -newer -size -empty, Korgy tests -tag -alias -id -slug
    /// -has-meta, options -maxdepth -mindepth, actions -print -print0
    /// -prune, operators ( ) ! -not -a -and -o -or.
    #[arg(
        trailing_var_arg = true,
        allow_hyphen_values = true,
        value_name = "STARTING-POINT... EXPRESSION"
    )]
    pub args: Vec<String>,
}

/// `ls --time-style` (in UTC).
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum TimeStyle {
    /// `2026-12-04 10:15:03 +0000`
    FullIso,
    /// `2026-12-04 10:15` (the default)
    LongIso,
    /// `2026-12-04`
    Iso,
}

/// Arguments of `gy ls` (SPEC §5.7). Short options keep their GNU meaning
/// (`-h` is human-readable sizes, `-t` sorts by time); Korgy options are
/// long-only; `-o` is the output format, as everywhere.
#[derive(Debug, Args)]
pub struct LsArgs {
    /// Folders or files to list: paths, or @alias; default `.`.
    #[arg(value_name = "REF", add = ArgValueCompleter::new(crate::complete::path_ref))]
    pub refs: Vec<PathBuf>,

    /// Do not ignore entries starting with `.`.
    #[arg(short = 'a', long = "all", overrides_with = "almost_all")]
    pub all: bool,
    /// Like -a, but without `.` and `..`.
    #[arg(short = 'A', long = "almost-all", overrides_with = "all")]
    pub almost_all: bool,
    /// List directories themselves, not their contents.
    #[arg(short = 'd', long = "directory")]
    pub directory: bool,
    /// Long listing format (implies --show-meta).
    #[arg(short = 'l')]
    pub long: bool,
    /// With -l, print sizes like 1K 234M 2G (powers of 1024).
    #[arg(short = 'h', long = "human-readable", overrides_with = "si")]
    pub human: bool,
    /// Like -h, with powers of 1000.
    #[arg(long, overrides_with = "human")]
    pub si: bool,
    /// List subdirectories recursively.
    #[arg(short = 'R', long)]
    pub recursive: bool,
    /// Reverse the sort order.
    #[arg(short = 'r', long)]
    pub reverse: bool,
    /// Sort by modification time, newest first.
    #[arg(short = 't', overrides_with_all = ["sort_size", "sort_extension", "sort_version"])]
    pub sort_time: bool,
    /// Sort by size, largest first.
    #[arg(short = 'S', overrides_with_all = ["sort_time", "sort_extension", "sort_version"])]
    pub sort_size: bool,
    /// Sort by extension.
    #[arg(short = 'X', overrides_with_all = ["sort_time", "sort_size", "sort_version"])]
    pub sort_extension: bool,
    /// Natural sort of numbers within names.
    #[arg(short = 'v', overrides_with_all = ["sort_time", "sort_size", "sort_extension"])]
    pub sort_version: bool,
    /// One entry per line.
    #[arg(short = '1')]
    pub one_per_line: bool,
    /// Append an indicator (one of */=@|) to entries.
    #[arg(short = 'F', long = "classify")]
    pub classify: bool,
    /// Group directories before files.
    #[arg(long)]
    pub group_directories_first: bool,
    /// Time format for -l.
    #[arg(long, value_enum, default_value_t = TimeStyle::LongIso, value_name = "STYLE")]
    pub time_style: TimeStyle,

    /// Only folders carrying this tag themselves (repeatable).
    #[arg(long = "tag", value_name = "TAG")]
    pub tags: Vec<String>,
    /// Show aliases and tags after names.
    #[arg(long)]
    pub show_meta: bool,
    /// Show each folder's identifier.
    #[arg(long)]
    pub id: bool,

    /// Output format (`wide` is the same as -l).
    #[arg(short = 'o', long, value_enum, default_value_t = OutputFormat::Text)]
    pub output: OutputFormat,
    /// Print help.
    #[arg(long, action = clap::ArgAction::Help)]
    pub help: Option<bool>,
}

/// Arguments of `gy describe folder` (SPEC §5.2).
#[derive(Debug, Args)]
pub struct DescribeArgs {
    /// Resource type: folder (also folders, fo).
    pub resource: FolderResource,
    /// The folder: a path, or @alias.
    #[arg(value_name = "REF", add = ArgValueCompleter::new(crate::complete::folder_ref))]
    pub reference: PathBuf,
    /// Count entries whose name starts with `.` too, as `ls -a`.
    #[arg(short = 'a', long)]
    pub all: bool,
    /// Output format (`wide` is the same as `text`).
    #[arg(short = 'o', long, value_enum, default_value_t = OutputFormat::Text)]
    pub output: OutputFormat,
}

/// Resources of `gy get` (SPEC §4, §5.1, §5.5).
#[derive(Debug, Subcommand)]
pub enum GetResource {
    /// Search folders by name, alias or tag.
    #[command(visible_aliases = ["folders", "fo"])]
    Folder(GetArgs),
    /// List every tag, with how many folders carry it.
    #[command(visible_alias = "tag")]
    Tags(ListArgs),
    /// List every alias with its folder; duplicates are flagged.
    #[command(visible_alias = "alias")]
    Aliases(ListArgs),
}

/// Options shared by listings (SPEC §4.1).
#[derive(Debug, Args)]
pub struct ListArgs {
    /// Output format.
    #[arg(short = 'o', long, value_enum, default_value_t = OutputFormat::Text)]
    pub output: OutputFormat,
    /// Omit the table header.
    #[arg(long)]
    pub no_headers: bool,
}

/// Shells `gy completion` supports (SPEC §5.8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Shell {
    Bash,
    Zsh,
    Fish,
}

/// `--color` (SPEC §4.1, §7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ColorChoice {
    Auto,
    Always,
    Never,
}

/// Output format of listings (SPEC §4.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum OutputFormat {
    /// Table with the essential columns.
    Text,
    /// Table with more columns.
    Wide,
    Json,
    Yaml,
    /// One name per line (for folders, the root-relative path).
    Name,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum SortBy {
    Name,
    Path,
    Modified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum MatchField {
    Name,
    Alias,
    Tag,
}

/// Arguments of `gy get folder` (SPEC §5.1).
#[derive(Debug, Args)]
#[command(group(ArgGroup::new("position").args(["exact", "prefix", "suffix", "glob", "regex"])))]
pub struct GetArgs {
    /// Text to find in names, aliases and tags; without it, every folder.
    pub query: Option<String>,

    /// The whole name must match.
    #[arg(long, requires = "query")]
    pub exact: bool,
    /// The name must start with QUERY.
    #[arg(long, requires = "query")]
    pub prefix: bool,
    /// The name must end with QUERY.
    #[arg(long, requires = "query")]
    pub suffix: bool,
    /// QUERY is a glob (`*`, `?`, `[a-z]`) over the whole name.
    #[arg(long, requires = "query", conflicts_with = "no_slug")]
    pub glob: bool,
    /// QUERY is a regular expression, matched anywhere in the name (anchor
    /// with ^ and $).
    #[arg(long, requires = "query", conflicts_with = "no_slug")]
    pub regex: bool,
    /// Compare names as written (after NFC normalization), ignoring case.
    #[arg(long)]
    pub no_slug: bool,
    /// Compare names as written, case-sensitively (implies --no-slug).
    #[arg(short = 'I', long)]
    pub case_sensitive: bool,
    /// What QUERY is compared with.
    #[arg(long, value_enum, value_delimiter = ',', value_name = "FIELDS")]
    pub match_on: Vec<MatchField>,

    /// Only folders carrying this tag themselves (repeatable; all must
    /// match).
    #[arg(short = 't', long = "tag", value_name = "TAG")]
    pub tags: Vec<String>,
    /// Only folders inside this one (a path or @alias).
    #[arg(long, value_name = "REF", add = ArgValueCompleter::new(crate::complete::folder_ref))]
    pub under: Option<PathBuf>,
    /// Maximum depth below the root, or below --under.
    #[arg(long, value_name = "N")]
    pub max_depth: Option<usize>,

    #[command(flatten)]
    pub list: ListArgs,
    /// Sort the results.
    #[arg(long, value_enum, default_value_t = SortBy::Path, value_name = "COLUMN")]
    pub sort_by: SortBy,
}

/// Arguments of `gy tag folder` and `gy alias folder` (SPEC §5.3–5.4).
#[derive(Debug, Args)]
pub struct EditArgs {
    /// Resource type: folder (also folders, fo).
    pub resource: FolderResource,

    /// The folder: a path, relative to the current directory or the root.
    #[arg(value_name = "REF", add = ArgValueCompleter::new(crate::complete::folder_ref))]
    pub reference: PathBuf,

    /// Names to add; a trailing `-` removes one (`archived-`).
    #[arg(required = true, value_name = "NAME")]
    pub names: Vec<String>,

    /// Show the files that would be created or removed, and change nothing.
    #[arg(long)]
    pub dry_run: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn definitions_are_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn resource_aliases() {
        for r in ["folder", "folders", "fo"] {
            let cli = Cli::try_parse_from(["gy", "tag", r, "x", "y"]).unwrap();
            assert!(matches!(cli.command, Command::Tag(e) if e.resource == FolderResource::Folder));
        }
        assert!(Cli::try_parse_from(["gy", "tag", "file", "x", "y"]).is_err());
    }

    #[test]
    fn root_is_global() {
        let cli = Cli::try_parse_from(["gy", "tag", "fo", "x", "y", "--root", "/r"]).unwrap();
        assert_eq!(cli.root, Some(PathBuf::from("/r")));
    }
}
