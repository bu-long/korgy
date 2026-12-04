//! Aligned tables for `-o text` and `-o wide` (SPEC §7: adapt to the
//! terminal width, truncate with an ellipsis, never wrap rows).

use std::io::{self, Write};

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::style::{Style, paint};

/// One table cell: plain text, and how to color it. Widths are measured
/// on the text, so colors never affect alignment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cell {
    pub text: String,
    pub style: Option<Style>,
}

impl Cell {
    pub fn styled(text: impl Into<String>, style: Style) -> Self {
        Self {
            text: text.into(),
            style: Some(style),
        }
    }
}

impl From<String> for Cell {
    fn from(text: String) -> Self {
        Self { text, style: None }
    }
}

impl From<&str> for Cell {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

/// Writes an aligned table. With a `width`, the widest columns are
/// shortened (with an ellipsis) until a row fits; rows never wrap (SPEC §7).
/// With `color`, headers are bold and cells take their style.
pub fn table(
    out: &mut impl Write,
    headers: Option<&Vec<&str>>,
    rows: Vec<Vec<Cell>>,
    width: Option<usize>,
    color: bool,
) -> io::Result<()> {
    const GAP: usize = 3;
    const MIN: usize = 4;
    let ncols = headers.map_or_else(|| rows.first().map_or(0, Vec::len), |h| h.len());
    let mut widths: Vec<usize> = (0..ncols)
        .map(|i| {
            let header = headers.map_or(0, |h| h[i].width());
            rows.iter()
                .map(|r| r[i].text.width())
                .fold(header, usize::max)
        })
        .collect();
    if let Some(max) = width {
        let budget = max.saturating_sub(GAP * ncols.saturating_sub(1));
        while widths.iter().sum::<usize>() > budget {
            let Some((i, w)) = widths.iter().enumerate().max_by_key(|(_, w)| **w) else {
                break;
            };
            if *w <= MIN {
                break;
            }
            widths[i] -= 1;
        }
    }

    let line = |out: &mut dyn Write, cells: &[(&str, Option<Style>)]| -> io::Result<()> {
        let mut text = String::new();
        let last = cells.len().saturating_sub(1);
        for (i, (cell, style)) in cells.iter().enumerate() {
            let cut = truncate(cell, widths[i]);
            let pad = widths[i] - cut.width();
            match style {
                Some(s) => text.push_str(&paint(&cut, *s, color)),
                None => text.push_str(&cut),
            }
            if i < last {
                text.extend(std::iter::repeat_n(' ', pad + GAP));
            }
        }
        writeln!(out, "{}", text.trim_end())
    };
    if let Some(h) = headers {
        let cells: Vec<_> = h.iter().map(|t| (*t, Some(Style::Header))).collect();
        line(out, &cells)?;
    }
    for r in &rows {
        let cells: Vec<_> = r.iter().map(|c| (c.text.as_str(), c.style)).collect();
        line(out, &cells)?;
    }
    Ok(())
}

/// Shortens `s` to `width` terminal columns, ending with `…` if cut. Wide
/// characters (CJK, emoji) count as two columns.
pub fn truncate(s: &str, width: usize) -> String {
    if s.width() <= width {
        return s.to_owned();
    }
    let budget = width.saturating_sub(1); // room for `…`
    let mut t = String::new();
    let mut used = 0;
    for c in s.chars() {
        let w = c.width().unwrap_or(0);
        if used + w > budget {
            break;
        }
        used += w;
        t.push(c);
    }
    t.push('…');
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_do_not_change_alignment() {
        let rows = || {
            vec![
                vec![Cell::styled("ACME", Style::Folder), Cell::from("a")],
                vec![Cell::from("Équipe Rouge"), Cell::styled("b", Style::Tag)],
            ]
        };
        let render = |color| {
            let mut buf = Vec::new();
            table(&mut buf, Some(&vec!["NAME", "X"]), rows(), None, color).unwrap();
            String::from_utf8(buf).unwrap()
        };
        let plain = render(false);
        assert_eq!(
            plain,
            "NAME           X\nACME           a\nÉquipe Rouge   b\n"
        );
        let colored = render(true);
        assert_eq!(
            colored,
            "\x1b[1mNAME\x1b[0m           \x1b[1mX\x1b[0m\n\
             \x1b[1;34mACME\x1b[0m           a\n\
             Équipe Rouge   \x1b[32mb\x1b[0m\n"
        );
        // Without the escape codes, the colored table is the plain one.
        let stripped = colored
            .split('\x1b')
            .enumerate()
            .map(|(i, part)| {
                if i == 0 {
                    part
                } else {
                    part.split_once('m').map_or(part, |(_, rest)| rest)
                }
            })
            .collect::<String>();
        assert_eq!(stripped, plain);
    }
}
