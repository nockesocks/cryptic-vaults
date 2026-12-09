//! Drawing the task screen: progress bar, status, log, buttons.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Line;

use super::form::{button_row, Btn, Look};
use super::{dialog, fill, percent, put, scrolled, Hits, DIALOG_WIDE};
use crate::app::Hit;
use crate::task::{Progress, TaskView};
use crate::theme::Theme;
use crate::toast::wrap;

/// Width of the moving block of the indeterminate bar.
const SWEEP: usize = 8;
const SWEEP_MS: u128 = 70;

fn bar_text(view: &TaskView, width: usize) -> (String, String) {
    let tail = match view.progress {
        Progress::Fraction(f) => format!(" {:>3.0}%", f * 100.0),
        Progress::Indeterminate => " --%".to_string(),
    };
    let w = width.saturating_sub(tail.chars().count()).max(1);
    let bar: String = match view.progress {
        Progress::Fraction(f) => {
            let filled = ((f * w as f64).round() as usize).min(w);
            "█".repeat(filled) + &"░".repeat(w - filled)
        }
        Progress::Indeterminate => {
            let at = (view.started.elapsed().as_millis() / SWEEP_MS) as usize % w;
            (0..w)
                .map(|i| {
                    if (i + w - at) % w < SWEEP.min(w) {
                        '█'
                    } else {
                        '░'
                    }
                })
                .collect()
        }
    };
    (bar, tail)
}

pub(super) fn draw(
    buf: &mut Buffer,
    screen: Rect,
    view: &TaskView,
    theme: &Theme,
    hits: &mut Hits,
) {
    let inner = dialog(
        buf,
        screen,
        DIALOG_WIDE,
        percent(screen.height, 85),
        &format!(" {}", view.title),
        theme,
        hits,
    );
    let rest = button_row(
        buf,
        inner,
        &[
            Btn {
                label: "Copy log",
                hit: Hit::CopyLog,
                look: Look::Plain,
                enabled: true,
                focused: false,
            },
            Btn {
                label: "Cancel",
                hit: Hit::TaskCancel,
                look: Look::Plain,
                enabled: !view.done && !view.cancelling,
                focused: false,
            },
            Btn {
                label: "Close",
                hit: Hit::CloseModal,
                look: Look::Primary,
                enabled: view.done,
                focused: view.done,
            },
        ],
        theme,
        hits,
    );
    if rest.height < 3 {
        return;
    }
    let (bar, tail) = bar_text(view, rest.width as usize);
    put(
        buf,
        rest.x,
        rest.y,
        &bar,
        Style::default().fg(theme.primary),
        rest.width,
    );
    put(
        buf,
        rest.x + bar.chars().count() as u16,
        rest.y,
        &tail,
        Style::default().fg(theme.foreground),
        rest.width,
    );
    if let Some((text, tone)) = &view.status {
        put(buf, rest.x, rest.y + 1, text, theme.tone(*tone), rest.width);
    }
    let log = Rect::new(rest.x, rest.y + 2, rest.width, rest.height - 2);
    fill(buf, log, Style::default().bg(theme.background));
    let lines: Vec<Line> = view
        .lines
        .iter()
        .flat_map(|l| {
            wrap(&l.text, log.width.saturating_sub(2) as usize)
                .into_iter()
                .map(|t| Line::styled(format!(" {t}"), theme.tone(l.tone)))
        })
        .collect();
    if view.follow.get() {
        view.scroll.offset.set(usize::MAX / 2);
    }
    scrolled(buf, log, &lines, &view.scroll);
}
