//! The device table: widths, the tree and the row lines of the main view.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::source::{RowModel, COLUMNS, SIZE_COLUMN};
use crate::theme::{palette, Theme};

/// Cell padding on each side.
const PAD: usize = 1;
const MIN_COLUMN: usize = 8;

/// Cuts `text` to `width` columns, ending with `…` when it was cut.
pub fn fit(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_string();
    }
    let mut out = String::new();
    let mut w = 0;
    for c in text.chars() {
        let cw = c.width().unwrap_or(0);
        if w + cw + 1 > width {
            break;
        }
        out.push(c);
        w += cw;
    }
    out.push('…');
    out
}

/// Column widths, padding included: as wide as the content, narrowed (widest first) until they fit `avail`.
pub fn widths(rows: &[RowModel], avail: usize) -> [usize; 8] {
    let mut w = [0usize; 8];
    for (i, name) in COLUMNS.iter().enumerate() {
        w[i] = name.width() + 2 * PAD;
    }
    for r in rows {
        for (i, c) in r.cells.iter().enumerate() {
            let extra = if i == 0 { r.branch.width() } else { 0 };
            w[i] = w[i].max(c.text.width() + extra + 2 * PAD);
        }
    }
    while w.iter().sum::<usize>() > avail {
        let (widest, _) = w
            .iter()
            .enumerate()
            .max_by_key(|(_, v)| **v)
            .unwrap_or((0, &0));
        if w[widest] <= MIN_COLUMN {
            break;
        }
        w[widest] -= 1;
    }
    w
}

fn pad_cell(text: &str, width: usize, right: bool) -> String {
    let inner = width.saturating_sub(2 * PAD);
    let text = fit(text, inner);
    let fill = inner.saturating_sub(text.width());
    if right {
        format!("{}{text} ", " ".repeat(PAD + fill))
    } else {
        format!(" {text}{}", " ".repeat(PAD + fill))
    }
}

pub fn header_line(w: &[usize; 8], theme: &Theme) -> Line<'static> {
    let style = Style::default()
        .fg(theme.primary)
        .bg(theme.tint(theme.primary, 0.12))
        .add_modifier(Modifier::BOLD);
    let spans: Vec<Span<'static>> = COLUMNS
        .iter()
        .enumerate()
        .map(|(i, n)| Span::styled(pad_cell(n, w[i], false), style))
        .collect();
    Line::from(spans)
}

/// One data row. `selected` is the cursor row; `odd` gets the zebra stripe.
pub fn row_line(
    row: &RowModel,
    w: &[usize; 8],
    selected: bool,
    odd: bool,
    theme: &Theme,
) -> Line<'static> {
    let bg = if selected {
        Some(theme.tint(theme.primary, 0.30))
    } else if odd {
        Some(theme.tint(theme.surface, 0.40))
    } else {
        None
    };
    let paint = |s: Style| {
        let s = match bg {
            Some(b) => s.bg(b),
            None => s.bg(theme.screen_bg()),
        };
        if selected {
            s.add_modifier(Modifier::BOLD)
        } else {
            s
        }
    };
    let mut spans = Vec::new();
    for (i, c) in row.cells.iter().enumerate() {
        let tone = paint(theme.tone(c.tone));
        if i == 0 {
            let inner = w[0].saturating_sub(2 * PAD);
            let branch_w = row.branch.width();
            let name = fit(&c.text, inner.saturating_sub(branch_w));
            let fill = inner.saturating_sub(branch_w + name.width());
            spans.push(Span::styled(" ", paint(Style::default())));
            spans.push(Span::styled(
                row.branch.clone(),
                paint(Style::default().fg(palette::OVERLAY0)),
            ));
            spans.push(Span::styled(name, tone));
            spans.push(Span::styled(
                " ".repeat(fill + PAD),
                paint(Style::default()),
            ));
        } else {
            spans.push(Span::styled(
                pad_cell(&c.text, w[i], i == SIZE_COLUMN),
                tone,
            ));
        }
    }
    Line::from(spans)
}

#[cfg(test)]
mod tests {
    use super::*;

    mod fit {
        use super::*;

        #[test]
        fn long_text_ends_with_an_ellipsis() {
            assert_eq!(fit("abcdefgh", 5), "abcd…");
        }

        #[test]
        fn short_text_is_kept() {
            assert_eq!(fit("abc", 5), "abc");
        }
    }
}
