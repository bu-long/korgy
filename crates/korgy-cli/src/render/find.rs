//! Rendering of `gy find` (SPEC §5.7).

use std::io::{self, Write};

use korgy::fsops::ls::Kind;
use korgy::time::utc_rfc3339;
use serde::Serialize;

use super::Options;
use super::folders::API_VERSION;
use crate::cli::OutputFormat;
use crate::cmd::find::FindResult;

pub fn render(out: &mut impl Write, r: &FindResult, opts: &Options) -> io::Result<()> {
    match r.format {
        Some(OutputFormat::Json | OutputFormat::Yaml) => structured(out, r, opts),
        // As GNU find: raw paths (so non-UTF-8 names survive a pipe),
        // newline-terminated, or NUL-terminated by -print0.
        _ => {
            for f in &r.walk.found {
                out.write_all(f.path.as_os_str().as_encoded_bytes())?;
                out.write_all(if f.nul { b"\0" } else { b"\n" })?;
            }
            Ok(())
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Doc<'a> {
    api_version: &'static str,
    kind: &'static str,
    items: Vec<Item<'a>>,
}

#[derive(Serialize)]
struct Item<'a> {
    path: String,
    #[serde(rename = "type")]
    kind: &'static str,
    size: u64,
    modified: String,
    id: Option<&'a str>,
    aliases: &'a [String],
    tags: &'a [String],
}

fn structured(out: &mut impl Write, r: &FindResult, opts: &Options) -> io::Result<()> {
    let items = r
        .walk
        .found
        .iter()
        .map(|f| Item {
            path: f.path.to_string_lossy().into_owned(),
            kind: match f.entry.kind {
                Kind::Dir => "directory",
                Kind::File => "file",
                Kind::Symlink => "symlink",
                Kind::Fifo => "fifo",
                Kind::Socket => "socket",
                Kind::BlockDevice => "block-device",
                Kind::CharDevice => "char-device",
            },
            size: f.entry.size,
            modified: utc_rfc3339(f.entry.mtime),
            id: f.entry.id.as_ref().map(|id| id.as_str()),
            aliases: &f.entry.aliases,
            tags: &f.entry.tags,
        })
        .collect();
    let doc = Doc {
        api_version: API_VERSION,
        kind: "EntryList",
        items,
    };
    if r.format == Some(OutputFormat::Yaml) {
        let yaml = serde_norway::to_string(&doc).map_err(io::Error::other)?;
        return out.write_all(yaml.as_bytes());
    }
    if opts.tty {
        serde_json::to_writer_pretty(&mut *out, &doc)?;
    } else {
        serde_json::to_writer(&mut *out, &doc)?;
    }
    writeln!(out)
}
