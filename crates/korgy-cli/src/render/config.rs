//! Rendering of `gy config` (SPEC §5.8).

use std::io::{self, Write};

use serde::Serialize;

use super::Options;
use super::folders::API_VERSION;
use super::style::Style;
use super::table::{Cell, table};
use crate::cli::OutputFormat;
use crate::cmd::config::{ConfigOutput, RootRow};

pub fn render(out: &mut impl Write, c: &ConfigOutput, opts: &Options) -> io::Result<()> {
    match c {
        ConfigOutput::View { path, text } => {
            writeln!(out, "# {}", path.display())?;
            if text.is_empty() {
                writeln!(out, "# (empty: every setting has its default)")
            } else {
                out.write_all(text.as_bytes())
            }
        }
        ConfigOutput::Done(message) => writeln!(out, "{message}"),
        ConfigOutput::Roots {
            rows,
            format,
            no_headers,
        } => roots(out, rows, *format, *no_headers, opts),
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
    name: &'a str,
    path: String,
    current: bool,
}

fn roots(
    out: &mut impl Write,
    rows: &[RootRow],
    format: OutputFormat,
    no_headers: bool,
    opts: &Options,
) -> io::Result<()> {
    match format {
        OutputFormat::Name => {
            for r in rows {
                writeln!(out, "{}", r.name)?;
            }
            Ok(())
        }
        OutputFormat::Json | OutputFormat::Yaml => {
            let doc = Doc {
                api_version: API_VERSION,
                kind: "RootList",
                items: rows
                    .iter()
                    .map(|r| Item {
                        name: &r.name,
                        path: r.path.to_string_lossy().into_owned(),
                        current: r.current,
                    })
                    .collect(),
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
        OutputFormat::Text | OutputFormat::Wide => {
            // As kubectl config get-contexts: `*` marks the current one.
            let headers = vec!["CURRENT", "NAME", "PATH"];
            let cells = rows
                .iter()
                .map(|r| {
                    vec![
                        Cell::from(if r.current { "*" } else { "" }),
                        Cell::styled(r.name.clone(), Style::Folder),
                        Cell::from(r.path.display().to_string()),
                    ]
                })
                .collect();
            table(
                out,
                (!no_headers).then_some(&headers),
                cells,
                opts.width,
                opts.color,
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn show(c: &ConfigOutput) -> String {
        let mut buf = Vec::new();
        render(&mut buf, c, &Options::default()).unwrap();
        String::from_utf8(buf).unwrap()
    }

    #[test]
    fn views_and_roots() {
        let empty = ConfigOutput::View {
            path: PathBuf::from("/h/.config/korgy/config.toml"),
            text: String::new(),
        };
        assert_eq!(
            show(&empty),
            "# /h/.config/korgy/config.toml\n# (empty: every setting has its default)\n"
        );
        let rows = [
            RootRow {
                name: "home".into(),
                path: PathBuf::from("/h/kdrive"),
                current: false,
            },
            RootRow {
                name: "work".into(),
                path: PathBuf::from("/w"),
                current: true,
            },
        ];
        let listing = |format| ConfigOutput::Roots {
            rows: rows
                .iter()
                .map(|r| RootRow {
                    name: r.name.clone(),
                    path: r.path.clone(),
                    current: r.current,
                })
                .collect(),
            format,
            no_headers: false,
        };
        assert_eq!(
            show(&listing(OutputFormat::Text)),
            "CURRENT   NAME   PATH\n          home   /h/kdrive\n*         work   /w\n"
        );
        assert_eq!(show(&listing(OutputFormat::Name)), "home\nwork\n");
        assert!(
            show(&listing(OutputFormat::Json))
                .contains(r#"{"name":"work","path":"/w","current":true}"#)
        );
    }
}
