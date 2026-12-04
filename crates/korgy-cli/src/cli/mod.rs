//! Command-line definitions (DESIGN §8): `gy <verb> <resource> [ARGS]`.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};

/// Search and organize folders with stable IDs, aliases and tags.
#[derive(Debug, Parser)]
#[command(name = "gy", version)]
pub struct Cli {
    /// Use this root instead of finding it from the current directory.
    #[arg(long, global = true, value_name = "PATH")]
    pub root: Option<PathBuf>,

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
    /// Update the cache from the filesystem and report changes made
    /// outside Korgy.
    Scan {
        /// Rebuild the cache from scratch, without a change report.
        #[arg(long)]
        full: bool,
    },
    /// Print the version.
    Version,
}

/// The resource a command acts on (SPEC §4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum FolderResource {
    #[value(name = "folder", alias = "folders", alias = "fo")]
    Folder,
}

/// Arguments of `gy tag folder` and `gy alias folder` (SPEC §5.3–5.4).
#[derive(Debug, Args)]
pub struct EditArgs {
    /// Resource type: folder (also folders, fo).
    pub resource: FolderResource,

    /// The folder: a path, relative to the current directory or the root.
    #[arg(value_name = "REF")]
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
