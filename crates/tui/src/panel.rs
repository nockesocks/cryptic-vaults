//! The details panel's content (no Mac rows yet): sections of label and value rows, loaded on a job thread.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use crate::source::Section;
use crate::theme::{palette, Theme};
use crate::toast::wrap;

pub const LOADING: &str = "loading details…";
pub const BACK: &str = "← back";
pub const EDIT: &str = ":: edit ::";
pub const EMPTY: &str = "—";
/// The widest label column.
const LABEL_MAX: usize = 18;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Details {
    #[default]
    None,
    Loading(String),
    Ready {
        path: String,
        sections: Vec<Section>,
    },
    Failed {
        path: String,
        error: String,
    },
}

impl Details {
    /// Whether the content can be copied.
    pub fn is_ready(&self) -> bool {
        matches!(self, Details::Ready { .. })
    }

    /// The panel as plain text (what `y` and "Copy details" copy).
    pub fn plain(&self) -> String {
        match self {
            Details::None => String::new(),
            Details::Loading(path) => format!("{path}\n{LOADING}"),
            Details::Failed { path, error } => format!("{path}\nerror: {error}"),
            Details::Ready { sections, .. } => sections
                .iter()
                .map(|s| {
                    let rows: Vec<String> = s
                        .rows
                        .iter()
                        .map(|(k, v)| {
                            // A row with no label is a plain line (the LUKS header).
                            if k.is_empty() {
                                v.clone()
                            } else {
                                format!("{k}: {}", or_dash(v))
                            }
                        })
                        .collect();
                    format!("{}\n{}", s.title, rows.join("\n"))
                })
                .collect::<Vec<_>>()
                .join("\n\n"),
        }
    }
}

fn or_dash(v: &str) -> &str {
    if v.is_empty() {
        EMPTY
    } else {
        v
    }
}

/// The content lines for a panel `width` columns wide.
pub fn lines(d: &Details, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let title = Style::default()
        .fg(theme.primary)
        .add_modifier(Modifier::BOLD);
    let fg = Style::default().fg(theme.foreground);
    match d {
        Details::None => Vec::new(),
        Details::Loading(path) => vec![
            Line::styled(path.clone(), title),
            Line::styled(LOADING, Style::default().fg(palette::OVERLAY1)),
        ],
        Details::Failed { path, error } => {
            let mut out = vec![Line::styled(path.clone(), title)];
            out.extend(
                wrap(&format!("error: {error}"), width)
                    .into_iter()
                    .map(|l| Line::styled(l, Style::default().fg(theme.error))),
            );
            out
        }
        Details::Ready { sections, .. } => {
            let mut out = Vec::new();
            for (n, s) in sections.iter().enumerate() {
                if n > 0 {
                    out.push(Line::raw(""));
                }
                out.push(Line::styled(s.title.clone(), title));
                let label_w = s
                    .rows
                    .iter()
                    .map(|(k, _)| k.width())
                    .max()
                    .unwrap_or(0)
                    .min(LABEL_MAX)
                    + 2;
                for (k, v) in &s.rows {
                    let value = wrap(or_dash(v), width.saturating_sub(label_w).max(8));
                    for (i, part) in value.into_iter().enumerate() {
                        let label = if i == 0 {
                            format!("{k:<w$}", w = label_w)
                        } else {
                            " ".repeat(label_w)
                        };
                        out.push(Line::from(vec![
                            Span::styled(label, Style::default().fg(palette::SUBTEXT0)),
                            Span::styled(part, fg),
                        ]));
                    }
                }
            }
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    mod plain {
        use super::*;

        #[test]
        fn ready_details_read_as_label_and_value() {
            // Arrange
            let d = Details::Ready {
                path: "/dev/sdb".into(),
                sections: vec![Section {
                    title: "Device /dev/sdb".into(),
                    rows: vec![
                        ("Type".into(), "disk".into()),
                        ("Label".into(), String::new()),
                    ],
                }],
            };
            // Act
            let text = d.plain();
            // Assert
            assert_eq!(text, "Device /dev/sdb\nType: disk\nLabel: —");
        }
    }
}
