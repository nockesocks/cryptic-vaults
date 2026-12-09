//! Drawing a form dialog, and the button row the task screen shares.

use cryptic_vaults_core::naming::Verdict;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use unicode_width::UnicodeWidthStr;

use super::{button, dialog, fill, percent, put, Hits};
use crate::app::Hit;
use crate::form::{Form, Kind, Slot, PASSWORD_PLACEHOLDER};
use crate::theme::{palette, Theme};
use crate::toast::wrap;

const DIALOG_FORM: u16 = 84;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Look {
    Plain,
    Primary,
    Danger,
}

pub(super) struct Btn<'a> {
    pub label: &'a str,
    pub hit: Hit,
    pub look: Look,
    pub enabled: bool,
    pub focused: bool,
}

/// Draws the buttons right-aligned on the last row of `inner`; returns the rows above them.
pub(super) fn button_row(
    buf: &mut Buffer,
    inner: Rect,
    items: &[Btn<'_>],
    theme: &Theme,
    hits: &mut Hits,
) -> Rect {
    let y = inner.y + inner.height.saturating_sub(1);
    let mut x = inner.x + inner.width;
    for b in items.iter().rev() {
        let text = format!("  {}  ", b.label);
        let w = text.width() as u16;
        x = x.saturating_sub(w + 1);
        let bg = match (b.enabled, b.look) {
            (false, _) => theme.tint(theme.panel, 0.6),
            (true, Look::Danger) => theme.tint(theme.error, 0.55),
            (true, Look::Primary) => theme.tint(theme.primary, 0.4),
            (true, Look::Plain) => theme.panel,
        };
        let fg = if b.enabled {
            theme.foreground
        } else {
            theme.tint(theme.foreground, 0.4)
        };
        let mut style = Style::default().fg(fg).bg(bg);
        if b.focused {
            style = style.add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
        }
        let r = Rect::new(x, y, w, 1);
        button(buf, r, &text, style);
        hits.push((r, b.hit));
    }
    Rect::new(
        inner.x,
        inner.y,
        inner.width,
        inner.height.saturating_sub(2),
    )
}

enum Row {
    Blank,
    Warn(String, bool),
    Note(String),
    Label(String),
    ConfirmLabel(String),
    Control(Slot),
    Meter,
    Error(String),
}

fn rows(form: &Form, width: usize) -> Vec<Row> {
    let mut out = Vec::new();
    for w in &form.warning {
        if w.text.is_empty() {
            out.push(Row::Warn(String::new(), false));
        }
        for l in wrap(&w.text, width).into_iter().filter(|l| !l.is_empty()) {
            out.push(Row::Warn(l, w.bold));
        }
    }
    if !form.warning.is_empty() {
        out.push(Row::Blank);
    }
    if !form.note.is_empty() {
        for l in wrap(&form.note, width) {
            out.push(Row::Note(l));
        }
        out.push(Row::Blank);
    }
    for (i, f) in form.fields.iter().enumerate() {
        match f.kind {
            Kind::Checkbox { .. } => out.push(Row::Control(Slot::Field(i))),
            _ => {
                out.push(Row::Label(f.label.clone()));
                out.push(Row::Control(Slot::Field(i)));
            }
        }
        if matches!(f.kind, Kind::Password { meter: true }) && f.key == crate::form::KEY_PW {
            out.push(Row::Meter);
        }
    }
    if let Some(c) = &form.confirm {
        out.push(Row::ConfirmLabel(c.expected.clone()));
        out.push(Row::Control(Slot::Confirm));
    }
    out.push(Row::Error(if form.error.is_empty() {
        String::new()
    } else {
        format!("⚠ {}", form.error)
    }));
    out
}

fn verdict_color(v: Verdict) -> ratatui::style::Color {
    match v {
        Verdict::Weak => palette::RED,
        Verdict::Fair => palette::YELLOW,
        Verdict::Good => palette::GREEN,
        Verdict::Strong => palette::TEAL,
    }
}

pub(super) fn draw(buf: &mut Buffer, screen: Rect, form: &Form, theme: &Theme, hits: &mut Hits) {
    let dialog_w = DIALOG_FORM
        .min(percent(screen.width, 95))
        .max(20)
        .min(screen.width);
    let content_w = dialog_w.saturating_sub(4) as usize;
    let all = rows(form, content_w);
    let height = (all.len() as u16 + 6).min(screen.height);
    let title = format!(" {}", form.title);
    let inner = dialog(buf, screen, DIALOG_FORM, height, &title, theme, hits);
    let focus = form.focused();
    let ok_label = form.ok_label.as_str();
    let rest = button_row(
        buf,
        inner,
        &[
            Btn {
                label: "Cancel",
                hit: Hit::FormSlot(Slot::Cancel),
                look: Look::Plain,
                enabled: true,
                focused: focus == Slot::Cancel,
            },
            Btn {
                label: ok_label,
                hit: Hit::FormSlot(Slot::Ok),
                look: if form.danger {
                    Look::Danger
                } else {
                    Look::Primary
                },
                enabled: form.ok_enabled(),
                focused: focus == Slot::Ok,
            },
        ],
        theme,
        hits,
    );
    let page = rest.height as usize;
    // Keep the focused row (and its label above it) in view.
    let focus_row = all
        .iter()
        .position(|r| matches!(r, Row::Control(s) if *s == focus));
    let mut offset = form.scroll.get().min(all.len().saturating_sub(page));
    let moved = form.seen_focus.replace(form.focus) != form.focus;
    if let (true, Some(i)) = (moved, focus_row) {
        let top = i.saturating_sub(1);
        if top < offset {
            offset = top;
        } else if i >= offset + page {
            offset = i + 1 - page.max(1);
        }
    }
    form.scroll.set(offset);
    let dim = Style::default().fg(theme.tint(theme.foreground, 0.6));
    let label = Style::default().fg(theme.tint(theme.foreground, 0.9));
    for (n, row) in all.iter().skip(offset).take(page).enumerate() {
        let y = rest.y + n as u16;
        match row {
            Row::Blank => {}
            Row::Warn(t, bold) => {
                let mut st = Style::default().fg(theme.error);
                if *bold {
                    st = st.add_modifier(Modifier::BOLD);
                }
                put(buf, rest.x, y, t, st, rest.width);
            }
            Row::Note(t) => put(buf, rest.x, y, t, dim, rest.width),
            Row::Label(t) => put(buf, rest.x, y, t, label, rest.width),
            Row::ConfirmLabel(expected) => {
                let a = "Type  ";
                put(buf, rest.x, y, a, label, rest.width);
                let x = rest.x + a.width() as u16;
                let st = Style::default()
                    .fg(theme.error)
                    .add_modifier(Modifier::BOLD);
                put(
                    buf,
                    x,
                    y,
                    expected,
                    st,
                    rest.width.saturating_sub(a.width() as u16),
                );
                let x2 = x + expected.width() as u16;
                put(
                    buf,
                    x2,
                    y,
                    "  below to confirm",
                    label,
                    rest.width.saturating_sub(x2 - rest.x),
                );
            }
            Row::Error(t) => put(
                buf,
                rest.x,
                y,
                t,
                Style::default().fg(theme.error),
                rest.width,
            ),
            Row::Meter => {
                if let Some(m) = form.meter() {
                    let col = verdict_color(m.verdict);
                    let head = format!("{} {}", m.bar(), m.verdict.word());
                    put(buf, rest.x, y, &head, Style::default().fg(col), rest.width);
                    let x = rest.x + head.width() as u16 + 1;
                    let bits = format!("≈{} bits", m.bits);
                    put(
                        buf,
                        x,
                        y,
                        &bits,
                        Style::default().fg(palette::OVERLAY1),
                        rest.width.saturating_sub(x - rest.x),
                    );
                }
            }
            Row::Control(slot) => {
                let r = Rect::new(rest.x, y, rest.width, 1);
                control(buf, r, form, *slot, *slot == focus, theme);
                hits.push((r, Hit::FormSlot(*slot)));
            }
        }
    }
}

fn control(buf: &mut Buffer, r: Rect, form: &Form, slot: Slot, focused: bool, theme: &Theme) {
    let bg = if focused {
        theme.tint(theme.primary, 0.3)
    } else {
        theme.tint(theme.primary, 0.12)
    };
    let st = Style::default().fg(theme.foreground).bg(bg);
    if let Some(edit) = form.edit_of(slot) {
        fill(buf, r, st);
        let masked = matches!(slot, Slot::Field(i) if form.fields[i].is_password());
        let inner_w = r.width.saturating_sub(2) as usize;
        let (text, col) = edit.view(inner_w, masked);
        if edit.is_empty() {
            let hint = match slot {
                Slot::Confirm => form
                    .confirm
                    .as_ref()
                    .map_or("", |c| c.expected.as_str())
                    .to_string(),
                _ if masked => PASSWORD_PLACEHOLDER.to_string(),
                _ => String::new(),
            };
            put(
                buf,
                r.x + 1,
                r.y,
                &hint,
                Style::default().fg(palette::OVERLAY0).bg(bg),
                r.width.saturating_sub(2),
            );
        }
        put(buf, r.x + 1, r.y, &text, st, r.width.saturating_sub(2));
        if focused {
            let cx = r.x + 1 + col as u16;
            if cx < r.x + r.width {
                let cell = &mut buf[(cx, r.y)];
                cell.set_style(st.add_modifier(Modifier::REVERSED));
            }
        }
        return;
    }
    let Slot::Field(i) = slot else { return };
    let f = &form.fields[i];
    let text = match &f.kind {
        Kind::Select { .. } => format!("‹ {} ›", f.choice_label().unwrap_or("")),
        Kind::Checkbox { on } => format!("[{}] {}", if *on { "x" } else { " " }, f.label),
        _ => String::new(),
    };
    let st = if matches!(f.kind, Kind::Checkbox { .. }) && !focused {
        Style::default().fg(theme.foreground)
    } else {
        st
    };
    fill(buf, r, st);
    put(buf, r.x + 1, r.y, &text, st, r.width.saturating_sub(2));
}
