//! Rendering of folder lists: `-o text|wide|json|yaml|name` (SPEC §4.1).

use std::io::{self, Write};

use korgy::time::{utc_minutes, utc_rfc3339};

use korgy::index::{AttrField, Hit};
use serde::Serialize;

use super::Options;
use super::style::Style;
use super::table::{Cell, table};
use crate::cli::OutputFormat;
use crate::cmd::get::{FolderList, Row};

/// API version of the structured output (DESIGN §10).
pub const API_VERSION: &str = "korgy/v1alpha1";

pub fn render(out: &mut impl Write, list: &FolderList, opts: &Options) -> io::Result<()> {
    match list.format {
        OutputFormat::Name => {
            for r in &list.rows {
                writeln!(out, "{}", r.hit.path.display())?;
            }
            Ok(())
        }
        OutputFormat::Json => {
            let doc = document(&list.rows);
            if opts.tty {
                serde_json::to_writer_pretty(&mut *out, &doc)?;
            } else {
                serde_json::to_writer(&mut *out, &doc)?;
            }
            writeln!(out)
        }
        OutputFormat::Yaml => {
            let yaml = serde_norway::to_string(&document(&list.rows)).map_err(io::Error::other)?;
            out.write_all(yaml.as_bytes())
        }
        OutputFormat::Text | OutputFormat::Wide => {
            let wide = list.format == OutputFormat::Wide;
            let mut headers = vec!["NAME", "PATH", "ALIASES", "TAGS"];
            if wide {
                headers.extend(["MODIFIED", "ITEMS", "MATCHED"]);
            }
            let rows = list.rows.iter().map(|r| cells(r, wide)).collect();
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

/// A row's cells. The field that matched the query is highlighted
/// (SPEC §7); the MATCHED column of `-o wide` says the same in words.
fn cells(row: &Row, wide: bool) -> Vec<Cell> {
    let h = &row.hit;
    let matched = h.matched.as_ref().map(|m| m.field);
    let style = |field, normal| {
        if matched == Some(field) {
            Style::Match
        } else {
            normal
        }
    };
    let list = |v: &[String], field, normal| {
        if v.is_empty() {
            Cell::from("-")
        } else {
            Cell::styled(v.join(", "), style(field, normal))
        }
    };
    let mut cells = vec![
        Cell::styled(h.name.clone(), style(AttrField::Name, Style::Folder)),
        Cell::from(h.path.display().to_string()),
        list(&h.aliases, AttrField::Alias, Style::Alias),
        list(&h.tags, AttrField::Tag, Style::Tag),
    ];
    if wide {
        cells.push(Cell::from(utc_minutes(h.mtime)));
        cells.push(Cell::from(
            row.items.map_or_else(|| "-".to_owned(), |n| n.to_string()),
        ));
        cells.push(Cell::from(h.matched.as_ref().map_or_else(
            || "-".to_owned(),
            |m| format!("{}:{}", field_name(m.field), m.value),
        )));
    }
    cells
}

fn field_name(field: AttrField) -> &'static str {
    match field {
        AttrField::Name => "name",
        AttrField::Alias => "alias",
        AttrField::Tag => "tag",
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Document<'a> {
    api_version: &'static str,
    kind: &'static str,
    items: Vec<Item<'a>>,
}

#[derive(Serialize)]
struct Item<'a> {
    name: &'a str,
    path: String,
    id: Option<&'a str>,
    aliases: &'a [String],
    tags: &'a [String],
    modified: String,
    matched: Option<MatchedDoc<'a>>,
}

#[derive(Serialize)]
struct MatchedDoc<'a> {
    field: &'static str,
    value: &'a str,
}

fn document(rows: &[Row]) -> Document<'_> {
    Document {
        api_version: API_VERSION,
        kind: "FolderList",
        items: rows.iter().map(|r| item(&r.hit)).collect(),
    }
}

fn item(h: &Hit) -> Item<'_> {
    Item {
        name: &h.name,
        path: h.path.to_string_lossy().into_owned(),
        id: h.id.as_ref().map(|id| id.as_str()),
        aliases: &h.aliases,
        tags: &h.tags,
        modified: utc_rfc3339(h.mtime),
        matched: h.matched.as_ref().map(|m| MatchedDoc {
            field: field_name(m.field),
            value: &m.value,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::table::truncate;
    use korgy::id::Id;
    use korgy::index::Matched;
    use std::path::PathBuf;

    fn row(path: &str, aliases: &[&str], tags: &[&str], matched: Option<Matched>) -> Row {
        let path = PathBuf::from(path);
        Row {
            hit: Hit {
                name: path.file_name().unwrap().to_string_lossy().into_owned(),
                path,
                id: Some(Id::parse("k3f9x2m7q8ab").unwrap()),
                aliases: aliases.iter().map(|s| s.to_string()).collect(),
                tags: tags.iter().map(|s| s.to_string()).collect(),
                mtime: 1_764_806_400, // 2025-12-04 00:00:00 UTC
                matched,
            },
            items: Some(2),
        }
    }

    fn list(format: OutputFormat) -> FolderList {
        FolderList {
            rows: vec![
                row(
                    "Clients/ACME",
                    &["acme"],
                    &["client", "active"],
                    Some(Matched {
                        field: AttrField::Alias,
                        value: "acme".to_owned(),
                    }),
                ),
                row("Clients/Équipe Rouge", &[], &[], None),
            ],
            format,
            no_headers: false,
        }
    }

    fn show(list: &FolderList, opts: Options) -> String {
        let mut buf = Vec::new();
        render(&mut buf, list, &opts).unwrap();
        String::from_utf8(buf).unwrap()
    }

    #[test]
    fn text_table() {
        assert_eq!(
            show(&list(OutputFormat::Text), Options::default()),
            "NAME           PATH                   ALIASES   TAGS\n\
             ACME           Clients/ACME           acme      client, active\n\
             Équipe Rouge   Clients/Équipe Rouge   -         -\n"
        );
    }

    #[test]
    fn no_headers() {
        let mut l = list(OutputFormat::Text);
        l.no_headers = true;
        assert!(show(&l, Options::default()).starts_with("ACME "));
    }

    #[test]
    fn wide_table() {
        let out = show(&list(OutputFormat::Wide), Options::default());
        let lines: Vec<_> = out.lines().collect();
        assert!(
            lines[0].ends_with("MODIFIED           ITEMS   MATCHED"),
            "{out}"
        );
        assert!(
            lines[1].ends_with("2025-12-04 00:00   2       alias:acme"),
            "{out}"
        );
        assert!(lines[2].ends_with("2025-12-04 00:00   2       -"), "{out}");
    }

    #[test]
    fn narrow_terminal_truncates_cells() {
        let opts = Options {
            tty: true,
            width: Some(40),
            color: false,
        };
        let out = show(&list(OutputFormat::Text), opts);
        for line in out.lines() {
            assert!(line.chars().count() <= 40, "{line:?} is too long");
        }
        assert!(out.contains('…'), "{out}");
    }

    #[test]
    fn names() {
        assert_eq!(
            show(&list(OutputFormat::Name), Options::default()),
            "Clients/ACME\nClients/Équipe Rouge\n"
        );
    }

    #[test]
    fn json() {
        let out = show(&list(OutputFormat::Json), Options::default());
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["apiVersion"], "korgy/v1alpha1");
        assert_eq!(v["kind"], "FolderList");
        let item = &v["items"][0];
        assert_eq!(item["name"], "ACME");
        assert_eq!(item["path"], "Clients/ACME");
        assert_eq!(item["id"], "k3f9x2m7q8ab");
        assert_eq!(item["aliases"], serde_json::json!(["acme"]));
        assert_eq!(item["tags"], serde_json::json!(["client", "active"]));
        assert_eq!(item["modified"], "2025-12-04T00:00:00Z");
        assert_eq!(
            item["matched"],
            serde_json::json!({"field": "alias", "value": "acme"})
        );
        assert_eq!(v["items"][1]["matched"], serde_json::Value::Null);
        // Compact when piped, pretty on a terminal.
        assert_eq!(out.lines().count(), 1);
        let pretty = show(
            &list(OutputFormat::Json),
            Options {
                tty: true,
                width: None,
                color: false,
            },
        );
        assert!(pretty.lines().count() > 10);
    }

    #[test]
    fn yaml() {
        let out = show(&list(OutputFormat::Yaml), Options::default());
        assert!(
            out.starts_with("apiVersion: korgy/v1alpha1\nkind: FolderList\nitems:\n"),
            "{out}"
        );
        assert!(out.contains("path: Clients/Équipe Rouge"), "{out}");
    }

    #[test]
    fn wide_characters_align() {
        let l = FolderList {
            rows: vec![
                row("日本語", &[], &["x"], None),
                row("abc", &[], &["y"], None),
            ],
            format: OutputFormat::Text,
            no_headers: true,
        };
        // 日本語 takes 6 terminal columns: "abc" gets 3 more spaces, so
        // every column starts at the same display position.
        assert_eq!(
            show(&l, Options::default()),
            "日本語   日本語   -   x\n\
             abc      abc      -   y\n"
        );
    }

    #[test]
    fn truncation_counts_display_width() {
        assert_eq!(truncate("日本語ファイル", 7), "日本語…");
        assert_eq!(truncate("日本語", 6), "日本語");
        assert_eq!(truncate("abcdef", 4), "abc…");
        assert_eq!(truncate("abc", 4), "abc");
    }
}
