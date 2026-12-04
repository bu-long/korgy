//! Rendering of `gy get tags` and `gy get aliases` (SPEC §5.5).

use std::io::{self, Write};

use serde::Serialize;

use super::Options;
use super::folders::API_VERSION;
use super::style::Style;
use super::table::{Cell, table};
use crate::cli::OutputFormat;
use crate::cmd::get::{AliasList, TagList};

pub fn tags(out: &mut impl Write, list: &TagList, opts: &Options) -> io::Result<()> {
    match list.format {
        OutputFormat::Name => {
            for t in &list.rows {
                writeln!(out, "{}", t.name)?;
            }
            Ok(())
        }
        OutputFormat::Json | OutputFormat::Yaml => {
            let items = list
                .rows
                .iter()
                .map(|t| TagDoc {
                    name: &t.name,
                    slug: &t.slug,
                    folders: t.folders,
                })
                .collect();
            structured(out, list.format, "TagList", items, opts)
        }
        OutputFormat::Text | OutputFormat::Wide => {
            let wide = list.format == OutputFormat::Wide;
            let mut headers = vec!["TAG", "FOLDERS"];
            if wide {
                headers.push("SLUG");
            }
            let rows = list
                .rows
                .iter()
                .map(|t| {
                    let mut cells = vec![
                        Cell::styled(t.name.clone(), Style::Tag),
                        Cell::from(t.folders.to_string()),
                    ];
                    if wide {
                        cells.push(Cell::from(t.slug.clone()));
                    }
                    cells
                })
                .collect();
            table(
                out,
                (!list.no_headers).then_some(&headers),
                rows,
                opts.width,
                opts.color,
            )
        }
    }
}

pub fn aliases(out: &mut impl Write, list: &AliasList, opts: &Options) -> io::Result<()> {
    let status = |duplicate: bool, path: Option<&std::path::PathBuf>| match (duplicate, path) {
        (_, None) => "orphaned",
        (true, _) => "duplicate",
        (false, _) => "ok",
    };
    match list.format {
        OutputFormat::Name => {
            for a in &list.rows {
                writeln!(out, "{}", a.name)?;
            }
            Ok(())
        }
        OutputFormat::Json | OutputFormat::Yaml => {
            let items = list
                .rows
                .iter()
                .map(|a| AliasDoc {
                    name: &a.name,
                    slug: &a.slug,
                    id: a.id.as_str(),
                    path: a.path.as_ref().map(|p| p.to_string_lossy().into_owned()),
                    status: status(a.duplicate, a.path.as_ref()),
                })
                .collect();
            structured(out, list.format, "AliasList", items, opts)
        }
        OutputFormat::Text | OutputFormat::Wide => {
            let wide = list.format == OutputFormat::Wide;
            let mut headers = vec!["ALIAS", "PATH", "STATUS"];
            if wide {
                headers.push("ID");
            }
            let rows = list
                .rows
                .iter()
                .map(|a| {
                    let state = status(a.duplicate, a.path.as_ref());
                    let mut cells = vec![
                        Cell::styled(a.name.clone(), Style::Alias),
                        Cell::from(
                            a.path
                                .as_ref()
                                .map_or_else(|| "-".to_owned(), |p| p.display().to_string()),
                        ),
                        if state == "ok" {
                            Cell::from(state)
                        } else {
                            Cell::styled(state, Style::Warning)
                        },
                    ];
                    if wide {
                        cells.push(Cell::from(a.id.to_string()));
                    }
                    cells
                })
                .collect();
            table(
                out,
                (!list.no_headers).then_some(&headers),
                rows,
                opts.width,
                opts.color,
            )
        }
    }
}

#[derive(Serialize)]
struct TagDoc<'a> {
    name: &'a str,
    slug: &'a str,
    folders: usize,
}

#[derive(Serialize)]
struct AliasDoc<'a> {
    name: &'a str,
    slug: &'a str,
    id: &'a str,
    path: Option<String>,
    /// `ok`, `duplicate` (several folders), or `orphaned` (no folder).
    status: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Document<T> {
    api_version: &'static str,
    kind: &'static str,
    items: Vec<T>,
}

fn structured<T: Serialize>(
    out: &mut impl Write,
    format: OutputFormat,
    kind: &'static str,
    items: Vec<T>,
    opts: &Options,
) -> io::Result<()> {
    let doc = Document {
        api_version: API_VERSION,
        kind,
        items,
    };
    if format == OutputFormat::Yaml {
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
    use korgy::id::Id;
    use korgy::index::{AliasEntry, TagCount};
    use std::path::PathBuf;

    fn show(f: impl Fn(&mut Vec<u8>) -> io::Result<()>) -> String {
        let mut buf = Vec::new();
        f(&mut buf).unwrap();
        String::from_utf8(buf).unwrap()
    }

    fn tag_list(format: OutputFormat) -> TagList {
        TagList {
            rows: vec![
                TagCount {
                    name: "active".into(),
                    slug: "active".into(),
                    folders: 1,
                },
                TagCount {
                    name: "Client".into(),
                    slug: "client".into(),
                    folders: 12,
                },
            ],
            format,
            no_headers: false,
        }
    }

    fn alias_list(format: OutputFormat) -> AliasList {
        let id = Id::parse("k3f9x2m7q8ab").unwrap();
        let entry = |name: &str, path: Option<&str>, duplicate| AliasEntry {
            name: name.into(),
            slug: name.to_lowercase(),
            id: id.clone(),
            path: path.map(PathBuf::from),
            duplicate,
        };
        AliasList {
            rows: vec![
                entry("acme", Some("Clients/ACME"), true),
                entry("ACME", Some("Old/ACME"), true),
                entry("solo", None, false),
                entry("team", Some("Équipe"), false),
            ],
            format,
            no_headers: false,
        }
    }

    #[test]
    fn tags_table() {
        let opts = Options::default();
        assert_eq!(
            show(|o| tags(o, &tag_list(OutputFormat::Text), &opts)),
            "TAG      FOLDERS\nactive   1\nClient   12\n"
        );
        assert_eq!(
            show(|o| tags(o, &tag_list(OutputFormat::Name), &opts)),
            "active\nClient\n"
        );
    }

    #[test]
    fn tags_json() {
        let out = show(|o| tags(o, &tag_list(OutputFormat::Json), &Options::default()));
        assert_eq!(
            out,
            r#"{"apiVersion":"korgy/v1alpha1","kind":"TagList","items":[{"name":"active","slug":"active","folders":1},{"name":"Client","slug":"client","folders":12}]}"#
                .to_owned()
                + "\n"
        );
    }

    #[test]
    fn aliases_table_flags_problems() {
        assert_eq!(
            show(|o| aliases(o, &alias_list(OutputFormat::Text), &Options::default())),
            "ALIAS   PATH           STATUS\n\
             acme    Clients/ACME   duplicate\n\
             ACME    Old/ACME       duplicate\n\
             solo    -              orphaned\n\
             team    Équipe         ok\n"
        );
    }

    #[test]
    fn aliases_yaml() {
        let out = show(|o| aliases(o, &alias_list(OutputFormat::Yaml), &Options::default()));
        assert!(
            out.starts_with("apiVersion: korgy/v1alpha1\nkind: AliasList\n"),
            "{out}"
        );
        assert!(
            out.contains(
                "- name: solo\n  slug: solo\n  id: k3f9x2m7q8ab\n  path: null\n  status: orphaned\n"
            ),
            "{out}"
        );
    }
}
