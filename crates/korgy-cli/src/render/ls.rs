//! Rendering of `gy ls` (SPEC §5.7): GNU-like short and long formats,
//! with aliases (`@`) and tags (`#`) after folder names.

use std::io::{self, Write};

use korgy::fsops::ls::{Entry, Kind};
use korgy::time::{utc_date, utc_minutes, utc_rfc3339, utc_seconds};
use serde::Serialize;
use unicode_width::UnicodeWidthStr;

use super::Options;
use super::folders::API_VERSION;
use super::style::{Style, paint};
use crate::cli::{OutputFormat, TimeStyle};
use crate::cmd::ls::{Group, Human, Listing, View};

pub fn render(out: &mut impl Write, l: &Listing, opts: &Options) -> io::Result<()> {
    match l.view.format {
        OutputFormat::Name => {
            for g in &l.groups {
                for e in &g.entries {
                    writeln!(out, "{}", g.prefix.join(&e.name).display())?;
                }
            }
            Ok(())
        }
        OutputFormat::Json | OutputFormat::Yaml => structured(out, l, opts),
        OutputFormat::Text | OutputFormat::Wide => {
            for (i, g) in l.groups.iter().enumerate() {
                if i > 0 {
                    writeln!(out)?;
                }
                if let Some(h) = &g.header {
                    writeln!(out, "{h}:")?;
                }
                if l.view.long {
                    long(out, g, &l.view, opts.color)?;
                } else {
                    short(out, g, &l.view, opts)?;
                }
            }
            Ok(())
        }
    }
}

/// The name as shown: colored by kind, with the `-F` indicator.
fn name(e: &Entry, view: &View, color: bool) -> (String, usize) {
    let text = e.name.to_string_lossy();
    let style = match e.kind {
        Kind::Dir => Some(Style::Folder),
        Kind::Symlink => Some(Style::Link),
        _ => None,
    };
    let indicator = if view.classify { classify(e) } else { "" };
    let width = text.width() + indicator.len();
    let painted = style.map_or_else(|| text.to_string(), |s| paint(&text, s, color));
    (format!("{painted}{indicator}"), width)
}

fn classify(e: &Entry) -> &'static str {
    match e.kind {
        Kind::Dir => "/",
        Kind::Symlink => "@",
        Kind::Fifo => "|",
        Kind::Socket => "=",
        Kind::File if e.is_executable() => "*",
        _ => "",
    }
}

/// `  @acme #client`, or nothing.
fn meta(e: &Entry, color: bool) -> String {
    let parts: Vec<String> = e
        .aliases
        .iter()
        .map(|a| paint(&format!("@{a}"), Style::Alias, color))
        .chain(
            e.tags
                .iter()
                .map(|t| paint(&format!("#{t}"), Style::Tag, color)),
        )
        .collect();
    if parts.is_empty() {
        String::new()
    } else {
        format!("  {}", parts.join(" "))
    }
}

fn id_column(e: &Entry) -> String {
    e.id.as_ref()
        .map_or_else(|| "-".repeat(12), ToString::to_string)
}

fn short(out: &mut impl Write, g: &Group, view: &View, opts: &Options) -> io::Result<()> {
    let names: Vec<(String, usize)> = g
        .entries
        .iter()
        .map(|e| {
            let (n, w) = name(e, view, opts.color);
            if view.id {
                (format!("{} {n}", id_column(e)), w + 13)
            } else {
                (n, w)
            }
        })
        .collect();
    // One per line when asked, when piped (as GNU ls), or when metadata
    // follows the names.
    if view.one_per_line || !opts.tty || view.meta {
        for ((n, _), e) in names.iter().zip(&g.entries) {
            let m = if view.meta {
                meta(e, opts.color)
            } else {
                String::new()
            };
            writeln!(out, "{n}{m}")?;
        }
        return Ok(());
    }
    grid(out, &names, opts.width.unwrap_or(80))
}

/// GNU's column layout: as many columns as fit, filled top to bottom.
fn grid(out: &mut impl Write, names: &[(String, usize)], width: usize) -> io::Result<()> {
    const GAP: usize = 2;
    if names.is_empty() {
        return Ok(());
    }
    let n = names.len();
    let mut layout = (1, n, vec![0]);
    for cols in (1..=n).rev() {
        let rows = n.div_ceil(cols);
        let widths: Vec<usize> = (0..cols)
            .map(|c| {
                names[(c * rows).min(n)..((c + 1) * rows).min(n)]
                    .iter()
                    .map(|(_, w)| *w)
                    .max()
                    .unwrap_or(0)
            })
            .collect();
        let total = widths.iter().sum::<usize>() + GAP * cols.saturating_sub(1);
        if total <= width || cols == 1 {
            layout = (cols, rows, widths);
            break;
        }
    }
    let (cols, rows, widths) = layout;
    for r in 0..rows {
        let mut line = String::new();
        for (c, col_width) in widths.iter().enumerate().take(cols) {
            let Some((text, w)) = names.get(c * rows + r) else {
                continue;
            };
            line.push_str(text);
            if c + 1 < cols && names.get((c + 1) * rows + r).is_some() {
                line.extend(std::iter::repeat_n(' ', col_width - w + GAP));
            }
        }
        writeln!(out, "{line}")?;
    }
    Ok(())
}

fn long(out: &mut impl Write, g: &Group, view: &View, color: bool) -> io::Result<()> {
    if g.is_dir {
        // `total`: allocated size in 1K blocks, as GNU ls.
        let kib: u64 = g.entries.iter().map(|e| e.blocks.div_ceil(2)).sum();
        let total = match view.human {
            Human::No => kib.to_string(),
            h => size(kib * 1024, h),
        };
        writeln!(out, "total {total}")?;
    }
    let rows: Vec<[String; 5]> = g
        .entries
        .iter()
        .map(|e| {
            [
                e.nlink.to_string(),
                e.owner.clone().unwrap_or_else(|| e.uid.to_string()),
                e.group.clone().unwrap_or_else(|| e.gid.to_string()),
                size(e.size, view.human),
                time(e.mtime, view.time_style),
            ]
        })
        .collect();
    let width = |i: usize| rows.iter().map(|r| r[i].len()).max().unwrap_or(0);
    let w: Vec<usize> = (0..5).map(width).collect();
    for (e, r) in g.entries.iter().zip(&rows) {
        let id = if view.id {
            format!("{} ", id_column(e))
        } else {
            String::new()
        };
        let (n, _) = name(e, view, color);
        let target = e
            .target
            .as_ref()
            .map_or_else(String::new, |t| format!(" -> {}", t.display()));
        writeln!(
            out,
            "{id}{} {:>w0$} {:<w1$} {:<w2$} {:>w3$} {} {n}{target}{}",
            mode(e),
            r[0],
            r[1],
            r[2],
            r[3],
            r[4],
            if view.meta {
                meta(e, color)
            } else {
                String::new()
            },
            w0 = w[0],
            w1 = w[1],
            w2 = w[2],
            w3 = w[3],
        )?;
    }
    Ok(())
}

/// `drwxr-xr-x`, with setuid/setgid/sticky as `s`/`S` and `t`/`T`.
fn mode(e: &Entry) -> String {
    let kind = match e.kind {
        Kind::Dir => 'd',
        Kind::Symlink => 'l',
        Kind::Fifo => 'p',
        Kind::Socket => 's',
        Kind::BlockDevice => 'b',
        Kind::CharDevice => 'c',
        Kind::File => '-',
    };
    let m = e.mode;
    let bit = |mask: u32, c: char| if m & mask != 0 { c } else { '-' };
    let special =
        |exec: u32, special: u32, set: char, unset: char| match (m & exec != 0, m & special != 0) {
            (true, true) => set,
            (false, true) => unset,
            (true, false) => 'x',
            (false, false) => '-',
        };
    [
        kind,
        bit(0o400, 'r'),
        bit(0o200, 'w'),
        special(0o100, 0o4000, 's', 'S'),
        bit(0o040, 'r'),
        bit(0o020, 'w'),
        special(0o010, 0o2000, 's', 'S'),
        bit(0o004, 'r'),
        bit(0o002, 'w'),
        special(0o001, 0o1000, 't', 'T'),
    ]
    .iter()
    .collect()
}

/// A size: bytes, or GNU's human form (`1.5K`, `234M`), rounded up.
fn size(bytes: u64, human: Human) -> String {
    let (base, units): (u64, [&str; 6]) = match human {
        Human::No => return bytes.to_string(),
        Human::Binary => (1024, ["K", "M", "G", "T", "P", "E"]),
        Human::Si => (1000, ["k", "M", "G", "T", "P", "E"]),
    };
    if bytes < base {
        return bytes.to_string();
    }
    let mut value = bytes as f64 / base as f64;
    let mut unit = 0;
    while value >= base as f64 && unit + 1 < units.len() {
        value /= base as f64;
        unit += 1;
    }
    // GNU rounds up: one decimal below 10, whole numbers above.
    if value < 10.0 {
        let tenths = (value * 10.0).ceil() / 10.0;
        if tenths < 10.0 {
            return format!("{tenths:.1}{}", units[unit]);
        }
    }
    format!("{}{}", value.ceil() as u64, units[unit])
}

fn time(secs: i64, style: TimeStyle) -> String {
    match style {
        TimeStyle::FullIso => utc_seconds(secs),
        TimeStyle::LongIso => utc_minutes(secs),
        TimeStyle::Iso => utc_date(secs),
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
    name: String,
    path: String,
    #[serde(rename = "type")]
    kind: &'static str,
    size: u64,
    modified: String,
    mode: String,
    /// User name, or the numeric id if the system has none.
    owner: String,
    group: String,
    target: Option<String>,
    id: Option<&'a str>,
    aliases: &'a [String],
    tags: &'a [String],
}

fn structured(out: &mut impl Write, l: &Listing, opts: &Options) -> io::Result<()> {
    let items = l
        .groups
        .iter()
        .flat_map(|g| {
            g.entries.iter().map(move |e| Item {
                name: e.name.to_string_lossy().into_owned(),
                path: g.prefix.join(&e.name).to_string_lossy().into_owned(),
                kind: match e.kind {
                    Kind::Dir => "directory",
                    Kind::File => "file",
                    Kind::Symlink => "symlink",
                    Kind::Fifo => "fifo",
                    Kind::Socket => "socket",
                    Kind::BlockDevice => "block-device",
                    Kind::CharDevice => "char-device",
                },
                size: e.size,
                modified: utc_rfc3339(e.mtime),
                mode: format!("{:04o}", e.mode),
                owner: e.owner.clone().unwrap_or_else(|| e.uid.to_string()),
                group: e.group.clone().unwrap_or_else(|| e.gid.to_string()),
                target: e.target.as_ref().map(|t| t.to_string_lossy().into_owned()),
                id: e.id.as_ref().map(|id| id.as_str()),
                aliases: &e.aliases,
                tags: &e.tags,
            })
        })
        .collect();
    let doc = Doc {
        api_version: API_VERSION,
        kind: "EntryList",
        items,
    };
    if l.view.format == OutputFormat::Yaml {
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
    use std::path::PathBuf;

    fn entry(name: &str, kind: Kind, size: u64, mode: u32) -> Entry {
        Entry {
            name: name.into(),
            path: PathBuf::from(name),
            kind,
            size,
            mtime: 1_764_806_400 + 3_723,
            mode,
            nlink: 1,
            uid: 501,
            gid: 20,
            blocks: 8,
            owner: None,
            group: None,
            target: None,
            id: None,
            aliases: vec![],
            tags: vec![],
        }
    }

    fn view(long: bool) -> View {
        View {
            format: OutputFormat::Text,
            long,
            meta: long,
            id: false,
            human: Human::No,
            classify: false,
            one_per_line: false,
            time_style: TimeStyle::LongIso,
        }
    }

    fn listing(entries: Vec<Entry>, view: View) -> Listing {
        Listing {
            groups: vec![Group {
                header: None,
                prefix: PathBuf::from("Clients"),
                entries,
                is_dir: true,
            }],
            view,
        }
    }

    fn show(l: &Listing, opts: Options) -> String {
        let mut buf = Vec::new();
        render(&mut buf, l, &opts).unwrap();
        String::from_utf8(buf).unwrap()
    }

    fn sample() -> Vec<Entry> {
        let mut acme = entry("ACME", Kind::Dir, 96, 0o755);
        acme.nlink = 3;
        acme.id = Some(Id::parse("k3f9x2m7q8ab").unwrap());
        acme.aliases = vec!["acme".into()];
        acme.tags = vec!["client".into()];
        let mut link = entry("latest", Kind::Symlink, 4, 0o755);
        link.target = Some(PathBuf::from("ACME"));
        vec![acme, entry("notes.txt", Kind::File, 1536, 0o644), link]
    }

    #[test]
    fn long_format() {
        assert_eq!(
            show(&listing(sample(), view(true)), Options::default()),
            "total 12\n\
             drwxr-xr-x 3 501 20   96 2025-12-04 01:02 ACME  @acme #client\n\
             -rw-r--r-- 1 501 20 1536 2025-12-04 01:02 notes.txt\n\
             lrwxr-xr-x 1 501 20    4 2025-12-04 01:02 latest -> ACME\n"
        );
    }

    #[test]
    fn owner_names_replace_numbers() {
        let mut entries = sample();
        entries[1].owner = Some("alice".into());
        entries[1].group = Some("staff".into());
        let out = show(&listing(entries, view(true)), Options::default());
        let lines: Vec<&str> = out.lines().collect();
        // Columns stay aligned; unnamed ids are shown as numbers.
        assert_eq!(
            lines[1],
            "drwxr-xr-x 3 501   20      96 2025-12-04 01:02 ACME  @acme #client"
        );
        assert_eq!(
            lines[2],
            "-rw-r--r-- 1 alice staff 1536 2025-12-04 01:02 notes.txt"
        );
    }

    #[test]
    fn human_sizes_and_ids() {
        let mut v = view(true);
        v.human = Human::Binary;
        v.id = true;
        let out = show(&listing(sample(), v), Options::default());
        assert!(out.contains("k3f9x2m7q8ab drwxr-xr-x"), "{out}");
        assert!(
            out.contains("------------ -rw-r--r-- 1 501 20 1.5K "),
            "{out}"
        );
        assert!(out.starts_with("total 12K\n"), "{out}");
    }

    #[test]
    fn sizes() {
        for (bytes, human, expected) in [
            (0, Human::Binary, "0"),
            (1023, Human::Binary, "1023"),
            (1024, Human::Binary, "1.0K"),
            (1536, Human::Binary, "1.5K"),
            (1537, Human::Binary, "1.6K"),
            (10 * 1024, Human::Binary, "10K"),
            (10 * 1024 + 1, Human::Binary, "11K"),
            (5 * 1024 * 1024, Human::Binary, "5.0M"),
            (1500, Human::Si, "1.5k"),
            (1_000_000, Human::Si, "1.0M"),
            (1536, Human::No, "1536"),
        ] {
            assert_eq!(size(bytes, human), expected, "{bytes} {human:?}");
        }
    }

    #[test]
    fn modes() {
        let m = |kind, mode| super::mode(&entry("x", kind, 0, mode));
        assert_eq!(m(Kind::File, 0o644), "-rw-r--r--");
        assert_eq!(m(Kind::Dir, 0o1777), "drwxrwxrwt");
        assert_eq!(m(Kind::File, 0o4755), "-rwsr-xr-x");
        assert_eq!(m(Kind::File, 0o2644), "-rw-r-Sr--");
    }

    #[test]
    fn short_formats() {
        let mut v = view(false);
        // Piped: one per line.
        assert_eq!(
            show(&listing(sample(), v), Options::default()),
            "ACME\nnotes.txt\nlatest\n"
        );
        // On a terminal: columns.
        let tty = Options {
            tty: true,
            width: Some(80),
            color: false,
        };
        assert_eq!(
            show(&listing(sample(), v), tty),
            "ACME  notes.txt  latest\n"
        );
        let narrow = Options {
            width: Some(17), // 9 + 2 + 6: the narrowest that fits two columns
            ..tty
        };
        assert_eq!(
            show(&listing(sample(), v), narrow),
            "ACME       latest\nnotes.txt\n"
        );
        // -F and --show-meta.
        v.classify = true;
        v.meta = true;
        assert_eq!(
            show(&listing(sample(), v), tty),
            "ACME/  @acme #client\nnotes.txt\nlatest@\n"
        );
    }

    #[test]
    fn names_and_json() {
        let mut v = view(false);
        v.format = OutputFormat::Name;
        assert_eq!(
            show(&listing(sample(), v), Options::default()),
            "Clients/ACME\nClients/notes.txt\nClients/latest\n"
        );
        v.format = OutputFormat::Json;
        let out = show(&listing(sample(), v), Options::default());
        let doc: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(doc["kind"], "EntryList");
        assert_eq!(doc["items"][0]["type"], "directory");
        assert_eq!(doc["items"][0]["path"], "Clients/ACME");
        assert_eq!(doc["items"][0]["mode"], "0755");
        assert_eq!(doc["items"][0]["tags"], serde_json::json!(["client"]));
        assert_eq!(doc["items"][2]["target"], "ACME");
    }
}
