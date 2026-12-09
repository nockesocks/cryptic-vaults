//! A small renderer for the help text: headings, paragraphs, bullets, tables, code blocks, `**bold**` and
//! `` `code` ``. Nothing else is parsed, and nothing from outside the app is ever fed to it.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use crate::theme::Theme;

type Part = (String, Style);

/// Splits inline markup into styled runs.
pub fn inline(text: &str, base: Style, theme: &Theme) -> Vec<Part> {
    let code = Style::default().fg(theme.accent);
    let bold = base.add_modifier(Modifier::BOLD);
    let mut out: Vec<Part> = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix("**") {
            if let Some(end) = r.find("**") {
                out.push((r[..end].to_string(), bold));
                rest = &r[end + 2..];
                continue;
            }
        }
        if let Some(r) = rest.strip_prefix('`') {
            if let Some(end) = r.find('`') {
                out.push((r[..end].to_string(), code));
                rest = &r[end + 1..];
                continue;
            }
        }
        let next = rest
            .char_indices()
            .skip(1)
            .find(|(_, c)| matches!(c, '*' | '`'))
            .map_or(rest.len(), |(i, _)| i);
        out.push((rest[..next].to_string(), base));
        rest = &rest[next..];
    }
    out
}

fn words(parts: &[Part]) -> Vec<Vec<Part>> {
    let mut out: Vec<Vec<Part>> = vec![Vec::new()];
    for (text, style) in parts {
        for (i, piece) in text.split(' ').enumerate() {
            if i > 0 {
                out.push(Vec::new());
            }
            if !piece.is_empty() {
                if let Some(w) = out.last_mut() {
                    w.push((piece.to_string(), *style));
                }
            }
        }
    }
    out.retain(|w| !w.is_empty());
    out
}

fn width_of(word: &[Part]) -> usize {
    word.iter().map(|(t, _)| t.width()).sum()
}

/// Packs styled text into lines of `width`; the lines after the first start with `hang` spaces.
pub fn wrap_parts(
    parts: &[Part],
    width: usize,
    first: Vec<Span<'static>>,
    hang: usize,
) -> Vec<Line<'static>> {
    let first_w: usize = first.iter().map(|s| s.content.width()).sum();
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut cur: Vec<Span<'static>> = first;
    let mut cur_w = first_w;
    let mut empty = true;
    for word in words(parts) {
        let w = width_of(&word);
        if !empty && cur_w + 1 + w > width {
            lines.push(Line::from(std::mem::take(&mut cur)));
            cur.push(Span::raw(" ".repeat(hang)));
            cur_w = hang;
            empty = true;
        }
        if !empty {
            cur.push(Span::raw(" "));
            cur_w += 1;
        }
        for (t, s) in word {
            cur.push(Span::styled(t, s));
        }
        cur_w += w;
        empty = false;
    }
    lines.push(Line::from(cur));
    lines
}

fn cells(row: &str) -> Vec<String> {
    row.trim()
        .trim_matches('|')
        .split('|')
        .map(|c| c.trim().to_string())
        .collect()
}

fn is_separator(row: &str) -> bool {
    row.trim()
        .trim_matches('|')
        .split('|')
        .all(|c| c.trim().chars().all(|ch| ch == '-' || ch == ':') && !c.trim().is_empty())
}

fn plain_width(text: &str) -> usize {
    inline(text, Style::default(), &crate::theme::THEMES[0])
        .iter()
        .map(|(t, _)| t.width())
        .sum()
}

fn table(block: &[&str], width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let rows: Vec<Vec<String>> = block
        .iter()
        .filter(|r| !is_separator(r))
        .map(|r| cells(r))
        .collect();
    let cols = rows.iter().map(Vec::len).max().unwrap_or(0);
    let mut widths = vec![0usize; cols];
    for r in &rows {
        for (i, c) in r.iter().enumerate().take(cols.saturating_sub(1)) {
            widths[i] = widths[i].max(plain_width(c));
        }
    }
    let primary = Style::default()
        .fg(theme.primary)
        .add_modifier(Modifier::BOLD);
    let mut out = Vec::new();
    for (n, r) in rows.iter().enumerate() {
        let base = if n == 0 {
            primary
        } else {
            Style::default().fg(theme.foreground)
        };
        let mut prefix: Vec<Span<'static>> = vec![Span::raw("  ")];
        let mut used = 2;
        for (i, c) in r.iter().enumerate().take(cols.saturating_sub(1)) {
            let parts = inline(c, base, theme);
            let w: usize = parts.iter().map(|(t, _)| t.width()).sum();
            prefix.extend(parts.into_iter().map(|(t, s)| Span::styled(t, s)));
            prefix.push(Span::raw(" ".repeat(widths[i] - w + 2)));
            used += widths[i] + 2;
        }
        let last = r
            .get(cols.saturating_sub(1))
            .map(String::as_str)
            .unwrap_or("");
        out.extend(wrap_parts(
            &inline(last, base, theme),
            width.max(used + 10),
            prefix,
            used,
        ));
        if n == 0 {
            out.push(Line::styled(
                format!("  {}", "─".repeat(width.saturating_sub(4).min(60))),
                Style::default().fg(theme.tint(theme.primary, 0.4)),
            ));
        }
    }
    out
}

/// Renders markdown-ish `text` for a view `width` columns wide.
pub fn render(text: &str, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let width = width.max(20);
    let base = Style::default().fg(theme.foreground);
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<Line<'static>> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        if line.starts_with("```") {
            i += 1;
            while i < lines.len() && !lines[i].starts_with("```") {
                let code = Style::default()
                    .fg(theme.accent)
                    .bg(theme.tint(theme.panel, 0.6));
                out.push(Line::styled(format!("  {}", lines[i]), code));
                i += 1;
            }
        } else if let Some(title) = line.strip_prefix("# ") {
            if !out.is_empty() {
                out.push(Line::raw(""));
            }
            out.push(Line::styled(
                title.to_string(),
                Style::default()
                    .fg(theme.primary)
                    .add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
            ));
        } else if line.starts_with('|') {
            let start = i;
            while i + 1 < lines.len() && lines[i + 1].starts_with('|') {
                i += 1;
            }
            out.extend(table(&lines[start..=i], width, theme));
        } else if let Some(item) = line.strip_prefix("- ") {
            let bullet = vec![Span::styled("  · ", Style::default().fg(theme.primary))];
            out.extend(wrap_parts(&inline(item, base, theme), width, bullet, 4));
        } else if line.trim().is_empty() {
            out.push(Line::raw(""));
        } else {
            out.extend(wrap_parts(&inline(line, base, theme), width, Vec::new(), 0));
        }
        i += 1;
    }
    out
}

/// The visible text of rendered lines, one per line.
pub fn plain(lines: &[Line<'_>]) -> String {
    lines
        .iter()
        .map(|l| {
            l.spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    mod render {
        use super::*;

        #[test]
        fn table_rows_are_aligned_and_the_separator_is_dropped() {
            // Arrange
            let text = "| Key | What |\n|---|---|\n| `m` | Mount |\n| `space` | Details |";
            // Act
            let out = plain(&render(text, 60, &crate::theme::THEMES[0]));
            // Assert
            assert!(out.contains("m      Mount"));
            assert!(!out.contains("|"));
        }

        #[test]
        fn long_paragraph_wraps_within_the_width() {
            let text = "word ".repeat(40);
            let lines = render(&text, 30, &crate::theme::THEMES[0]);
            assert!(lines.len() > 1);
            assert!(lines.iter().all(|l| l.width() <= 30));
        }
    }
}
