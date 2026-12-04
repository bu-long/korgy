//! `gy get folder [QUERY]` (SPEC §5.1), `gy get tags` and
//! `gy get aliases` (SPEC §5.5).

use std::fs;

use korgy::id;
use korgy::index::{AliasEntry, Hit, Index, Search, TagCount};
use korgy::name::Name;
use korgy::query::{Comparison, Fields, Matcher, Position};
use korgy::root::Root;
use korgy::slug::slug;

use super::{Context, Warning, edit, relative};
use crate::cli::{GetArgs, ListArgs, MatchField, OutputFormat, SortBy};
use crate::error::CliError;

/// The folders found, and how to show them.
#[derive(Debug)]
pub struct FolderList {
    pub rows: Vec<Row>,
    pub format: OutputFormat,
    pub no_headers: bool,
}

#[derive(Debug)]
pub struct Row {
    pub hit: Hit,
    /// Direct children (files and folders, markers excluded); only
    /// computed for `-o wide`.
    pub items: Option<usize>,
}

pub fn run(ctx: &Context, args: &GetArgs) -> Result<(FolderList, Vec<Warning>), CliError> {
    let root = ctx.root()?;
    let mut warnings = Vec::new();
    let search = Search {
        matcher: args
            .query
            .as_deref()
            .map(|q| matcher(args, q))
            .transpose()?,
        fields: fields(&args.match_on),
        tags: args
            .tags
            .iter()
            .map(|t| {
                Name::new(t).map_err(|reason| CliError::InvalidName {
                    what: "tag",
                    arg: t.clone(),
                    reason,
                })
            })
            .collect::<Result<_, _>>()?,
        under: match &args.under {
            Some(reference) => {
                let abs = edit::resolve(ctx, &root, reference, &mut warnings)?;
                let abs = fs::canonicalize(&abs).map_err(|source| korgy::Error::Io {
                    path: abs.clone(),
                    source,
                })?;
                if !abs.starts_with(root.path()) {
                    return Err(korgy::Error::NotInRoot { path: abs }.into());
                }
                Some(relative(&root, &abs).to_path_buf())
            }
            None => None,
        },
        max_depth: args.max_depth,
    };

    let index = cached_index(ctx, &root, &mut warnings)?;
    let mut hits = index.search(&search)?;

    match args.sort_by {
        SortBy::Path => {} // The cache returns them by path.
        SortBy::Name => {
            hits.sort_by_cached_key(|h| (slug(&h.name), h.name.clone(), h.path.clone()))
        }
        SortBy::Modified => hits.sort_by_key(|h| h.mtime),
    }

    let rows = hits
        .into_iter()
        .map(|hit| {
            let items = (args.list.output == OutputFormat::Wide)
                .then(|| count_items(&root.path().join(&hit.path)));
            Row { hit, items }
        })
        .collect();
    Ok((
        FolderList {
            rows,
            format: args.list.output,
            no_headers: args.list.no_headers,
        },
        warnings,
    ))
}

/// Every tag with its folder count (SPEC §5.5).
#[derive(Debug)]
pub struct TagList {
    pub rows: Vec<TagCount>,
    pub format: OutputFormat,
    pub no_headers: bool,
}

/// Every alias with its folder (SPEC §5.5).
#[derive(Debug)]
pub struct AliasList {
    pub rows: Vec<AliasEntry>,
    pub format: OutputFormat,
    pub no_headers: bool,
}

pub fn tags(ctx: &Context, args: &ListArgs) -> Result<(TagList, Vec<Warning>), CliError> {
    let root = ctx.root()?;
    let mut warnings = Vec::new();
    let rows = cached_index(ctx, &root, &mut warnings)?.tags()?;
    Ok((
        TagList {
            rows,
            format: args.output,
            no_headers: args.no_headers,
        },
        warnings,
    ))
}

pub fn aliases(ctx: &Context, args: &ListArgs) -> Result<(AliasList, Vec<Warning>), CliError> {
    let root = ctx.root()?;
    let mut warnings = Vec::new();
    let rows = cached_index(ctx, &root, &mut warnings)?.aliases()?;
    Ok((
        AliasList {
            rows,
            format: args.output,
            no_headers: args.no_headers,
        },
        warnings,
    ))
}

/// The cache, ready to answer: scanned first if never filled (SPEC §6),
/// otherwise with a warning if stale.
fn cached_index(
    ctx: &Context,
    root: &Root,
    warnings: &mut Vec<Warning>,
) -> Result<Index, CliError> {
    let mut index = ctx.index(root)?;
    if index.last_scan()?.is_none() {
        index.scan(root, true)?;
    } else {
        warnings.extend(ctx.stale_warning(&index)?);
    }
    Ok(index)
}

fn matcher(args: &GetArgs, query: &str) -> korgy::Result<Matcher> {
    if args.glob {
        return Ok(Matcher::glob(query, args.case_sensitive));
    }
    if args.regex {
        return Matcher::regex(query, args.case_sensitive);
    }
    let position = if args.exact {
        Position::Exact
    } else if args.prefix {
        Position::Prefix
    } else if args.suffix {
        Position::Suffix
    } else {
        Position::Substring
    };
    let comparison = if args.case_sensitive {
        Comparison::NfcCaseSensitive
    } else if args.no_slug {
        Comparison::Nfc
    } else {
        Comparison::Slug
    };
    Ok(Matcher::literal(query, position, comparison))
}

fn fields(match_on: &[MatchField]) -> Fields {
    if match_on.is_empty() {
        return Fields::default();
    }
    Fields {
        name: match_on.contains(&MatchField::Name),
        alias: match_on.contains(&MatchField::Alias),
        tag: match_on.contains(&MatchField::Tag),
    }
}

/// Direct children of a folder, identity markers excluded. An unreadable
/// folder counts as 0.
fn count_items(dir: &std::path::Path) -> usize {
    fs::read_dir(dir).map_or(0, |entries| {
        entries
            .filter_map(Result::ok)
            .filter(|e| id::parse_marker(&e.file_name()).is_none())
            .count()
    })
}
