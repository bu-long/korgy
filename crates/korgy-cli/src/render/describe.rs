//! Rendering of `gy describe folder` (SPEC §5.2).

use std::io::{self, Write};

use korgy::time::{utc_minutes, utc_rfc3339};
use serde::Serialize;

use super::Options;
use super::folders::API_VERSION;
use super::style::{Style, paint};
use crate::cli::OutputFormat;
use crate::cmd::describe::Described;

pub fn render(out: &mut impl Write, d: &Described, opts: &Options) -> io::Result<()> {
    match d.format {
        OutputFormat::Name => writeln!(out, "{}", d.path.display()),
        OutputFormat::Json | OutputFormat::Yaml => structured(out, d, opts),
        OutputFormat::Text | OutputFormat::Wide => text(out, d, opts.color),
    }
}

fn text(out: &mut impl Write, d: &Described, color: bool) -> io::Result<()> {
    let mut line = |label: &str, value: String| -> io::Result<()> {
        let pad = " ".repeat(12usize.saturating_sub(label.len() + 1));
        writeln!(
            out,
            "{}{pad} {value}",
            paint(&format!("{label}:"), Style::Header, color)
        )
    };
    let list = |v: &[String], style| {
        if v.is_empty() {
            "-".to_owned()
        } else {
            v.iter()
                .map(|s| paint(s, style, color))
                .collect::<Vec<_>>()
                .join(", ")
        }
    };
    let plural = |n: usize, word: &str| format!("{n} {word}{}", if n == 1 { "" } else { "s" });

    line("Name", paint(&d.name, Style::Folder, color))?;
    let path = if d.path.as_os_str().is_empty() {
        ". (the root)".to_owned()
    } else {
        d.path.display().to_string()
    };
    line("Path", path)?;
    line("Absolute", d.absolute.display().to_string())?;
    line(
        "Identifier",
        d.id.as_ref()
            .map_or_else(|| "-".to_owned(), ToString::to_string),
    )?;
    line("Aliases", list(&d.aliases, Style::Alias))?;
    line("Tags", list(&d.tags, Style::Tag))?;
    line(
        "Contents",
        format!(
            "{}, {}",
            plural(d.folders, "folder"),
            plural(d.files, "file")
        ),
    )?;
    line("Modified", format!("{} UTC", utc_minutes(d.modified)))?;
    for c in &d.conflicts {
        let others: Vec<_> = c
            .others
            .iter()
            .map(|(id, path)| match id {
                Some(id) => format!("{} ({id})", path.display()),
                None => path.display().to_string(),
            })
            .collect();
        line(
            "Conflict",
            paint(
                &format!("alias @{} is also on {}", c.alias, others.join(", ")),
                Style::Warning,
                color,
            ),
        )?;
    }
    for p in &d.problems {
        line("Problem", paint(p, Style::Warning, color))?;
    }
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Doc<'a> {
    api_version: &'static str,
    kind: &'static str,
    name: &'a str,
    path: String,
    absolute_path: String,
    id: Option<&'a str>,
    aliases: &'a [String],
    tags: &'a [String],
    folders: usize,
    files: usize,
    modified: String,
    conflicts: Vec<ConflictDoc<'a>>,
    problems: &'a [String],
}

#[derive(Serialize)]
struct ConflictDoc<'a> {
    alias: &'a str,
    folders: Vec<OtherDoc<'a>>,
}

#[derive(Serialize)]
struct OtherDoc<'a> {
    id: Option<&'a str>,
    path: String,
}

fn structured(out: &mut impl Write, d: &Described, opts: &Options) -> io::Result<()> {
    let doc = Doc {
        api_version: API_VERSION,
        kind: "Folder",
        name: &d.name,
        path: d.path.to_string_lossy().into_owned(),
        absolute_path: d.absolute.to_string_lossy().into_owned(),
        id: d.id.as_ref().map(|id| id.as_str()),
        aliases: &d.aliases,
        tags: &d.tags,
        folders: d.folders,
        files: d.files,
        modified: utc_rfc3339(d.modified),
        conflicts: d
            .conflicts
            .iter()
            .map(|c| ConflictDoc {
                alias: &c.alias,
                folders: c
                    .others
                    .iter()
                    .map(|(id, path)| OtherDoc {
                        id: id.as_ref().map(|id| id.as_str()),
                        path: path.to_string_lossy().into_owned(),
                    })
                    .collect(),
            })
            .collect(),
        problems: &d.problems,
    };
    if d.format == OutputFormat::Yaml {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::describe::Conflict;
    use korgy::id::Id;
    use std::path::PathBuf;

    fn described(format: OutputFormat) -> Described {
        let other = Id::parse("000000000000").unwrap();
        Described {
            name: "ACME".into(),
            path: PathBuf::from("Clients/ACME"),
            absolute: PathBuf::from("/r/Clients/ACME"),
            id: Some(Id::parse("k3f9x2m7q8ab").unwrap()),
            aliases: vec!["acme".into()],
            tags: vec!["active".into(), "client".into()],
            folders: 2,
            files: 1,
            modified: 1_764_806_400 + 3_723,
            conflicts: vec![Conflict {
                alias: "acme".into(),
                others: vec![(Some(other), PathBuf::from("Old/ACME"))],
            }],
            problems: vec![],
            format,
        }
    }

    fn show(d: &Described, opts: Options) -> String {
        let mut buf = Vec::new();
        render(&mut buf, d, &opts).unwrap();
        String::from_utf8(buf).unwrap()
    }

    #[test]
    fn text_view() {
        assert_eq!(
            show(&described(OutputFormat::Text), Options::default()),
            "Name:        ACME\n\
             Path:        Clients/ACME\n\
             Absolute:    /r/Clients/ACME\n\
             Identifier:  k3f9x2m7q8ab\n\
             Aliases:     acme\n\
             Tags:        active, client\n\
             Contents:    2 folders, 1 file\n\
             Modified:    2025-12-04 01:02 UTC\n\
             Conflict:    alias @acme is also on Old/ACME (000000000000)\n"
        );
    }

    #[test]
    fn untagged_root() {
        let d = Described {
            name: "r".into(),
            path: PathBuf::new(),
            id: None,
            aliases: vec![],
            tags: vec![],
            conflicts: vec![],
            problems: vec!["two markers".into()],
            ..described(OutputFormat::Text)
        };
        let out = show(&d, Options::default());
        assert!(out.contains("Path:        . (the root)\n"), "{out}");
        assert!(
            out.contains("Identifier:  -\nAliases:     -\nTags:        -\n"),
            "{out}"
        );
        assert!(out.ends_with("Problem:     two markers\n"), "{out}");
    }

    #[test]
    fn json() {
        let out = show(&described(OutputFormat::Json), Options::default());
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["kind"], "Folder");
        assert_eq!(v["absolutePath"], "/r/Clients/ACME");
        assert_eq!(v["modified"], "2025-12-04T01:02:03Z");
        assert_eq!(
            v["conflicts"],
            serde_json::json!([{"alias": "acme", "folders": [{"id": "000000000000", "path": "Old/ACME"}]}])
        );
    }

    #[test]
    fn colored_labels() {
        let opts = Options {
            color: true,
            ..Options::default()
        };
        let out = show(&described(OutputFormat::Text), opts);
        assert!(
            out.starts_with("\x1b[1mName:\x1b[0m        \x1b[1;34mACME\x1b[0m\n"),
            "{out:?}"
        );
    }
}
