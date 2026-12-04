//! Aligned tables for `-o text` and `-o wide` (SPEC §7: adapt to the
//! terminal width, truncate with an ellipsis, never wrap rows).

use std::io::{self, Write};

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Writes an aligned table. With a `width`, the widest columns are
/// shortened (with an ellipsis) until a row fits; rows never wrap (SPEC §7).
pub fn table(
    out: &mut impl Write,
    headers: Option<&Vec<&str>>,
    rows: Vec<Vec<String>>,
    width: Option<usize>,
) -> io::Result<()> {
    const GAP: usize = 3;
    const MIN: usize = 4;
    let ncols = headers.map_or_else(|| rows.first().map_or(0, Vec::len), |h| h.len());
    let len = |s: &str| s.width();
    let mut widths: Vec<usize> = (0..ncols)
        .map(|i| {
            let header = headers.map_or(0, |h| len(h[i]));
            rows.iter().map(|r| len(&r[i])).fold(header, usize::max)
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

    let line = |out: &mut dyn Write, cells: &[&str]| -> io::Result<()> {
        let mut text = String::new();
        for (i, cell) in cells.iter().enumerate() {
            let cell = truncate(cell, widths[i]);
            if i + 1 == cells.len() {
                text.push_str(&cell);
            } else {
                let pad = widths[i] - len(&cell) + GAP;
                text.push_str(&cell);
                text.extend(std::iter::repeat_n(' ', pad));
            }
        }
        writeln!(out, "{}", text.trim_end())
    };
    if let Some(h) = headers {
        line(out, h)?;
    }
    for r in &rows {
        let cells: Vec<&str> = r.iter().map(String::as_str).collect();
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
