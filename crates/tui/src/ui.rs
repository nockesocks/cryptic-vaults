//! Drawing only: reads the app, writes the frame, and returns the rectangles to click (`Hit`).

use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Block, BorderType, Borders, Clear, Widget};
use ratatui::Frame;
use unicode_width::UnicodeWidthStr;

use crate::app::{App, Focus, Hit, Menu, Mode, Scroll};
use crate::keys::{self, Entry};
use crate::panel::{self, BACK, EDIT};
use crate::screens::{about, help};
use crate::table;
use crate::theme::{palette, Theme};
use crate::toast::{wrap, Severity};
use crate::VERSION;

/// Below this width the details take the whole width and the list steps aside.
pub const NARROW: u16 = 110;
const PANEL_MIN: u16 = 74;
const PANEL_MAX: u16 = 100;
const DIALOG_WIDE: u16 = 104;
const DIALOG_ABOUT: u16 = 84;
const TOAST_WIDTH: u16 = 60;
const GEAR_WIDTH: u16 = 5;
/// Below this the screen is not drawn, only a one-line message.
pub const MIN_WIDTH: u16 = 40;
pub const MIN_HEIGHT: u16 = 8;
pub const TOO_SMALL: &str = "window too small";

// A `\` line continuation drops the next line's leading spaces, so the first art line starts with an
// escaped space (`\x20`) to keep its indentation.
const PADLOCK: &str = "\
\x20            ▄▄██████▄▄▄
          ▄██████████████▄
        ▄██████▀▀▀▀▀▀██████▄
       ▄█████▀        ▀█████▄
       █████            █████
       ████              ████
       ████              ████
       ████              ████
  ▄██████████████████████████████▄
▄██████████████████████████████████▄
████████████████████████████████████
█████████████████▀▀█████████████████
███████████████      ███████████████
███████████████      ███████████████
████████████████    ████████████████
████████████████    ████████████████
████████████████    ████████████████
████████████████▄██▄████████████████
████████████████████████████████████
▀██████████████████████████████████▀
  ▀██████████████████████████████▀";
const PADLOCK_SMALL: &str = "\
\x20   ▄████▄
   ██    ██
   █      █
▄████████████▄
██████▀▀██████
██████  ██████
██████▄▄██████
▀████████████▀";

mod form;
mod settings;
mod task;

type Hits = Vec<(Rect, Hit)>;

fn put(buf: &mut Buffer, x: u16, y: u16, text: &str, style: Style, max: u16) {
    buf.set_stringn(x, y, text, max as usize, style);
}

fn fill(buf: &mut Buffer, area: Rect, style: Style) {
    buf.set_style(area, style);
}

/// `value` percent of `of`, without overflowing u16.
fn percent(of: u16, value: u32) -> u16 {
    (u32::from(of) * value / 100) as u16
}

fn rect(x: u16, y: u16, w: u16, h: u16, within: Rect) -> Rect {
    within.intersection(Rect::new(x, y, w, h))
}

pub fn draw(f: &mut Frame, app: &App) -> Hits {
    let theme = app.theme();
    let area = f.area();
    let mut hits: Hits = Vec::new();
    let buf = f.buffer_mut();
    Clear.render(area, buf);
    fill(buf, area, theme.base());
    if area.width < MIN_WIDTH || area.height < MIN_HEIGHT {
        let message = if area.width >= 17 {
            TOO_SMALL
        } else {
            "too small"
        };
        put(
            buf,
            area.x,
            area.y,
            message,
            Style::default().fg(theme.foreground),
            area.width,
        );
        return hits;
    }

    let entries = keys::bar_entries(&app.bar_tables(), app.mac);
    let layout = keys::bar_layout(&entries, area.width as usize);
    let bar_h = layout.len() as u16;
    let [top, stats, body, bar] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(3),
        Constraint::Min(0),
        Constraint::Length(bar_h),
    ])
    .areas(area);

    if let Mode::Settings(view) = &app.mode {
        // A full screen: it takes the place of the stats and the list.
        top_bar(
            buf,
            top,
            crate::screens::settings::TOP_TITLE,
            &theme,
            &mut hits,
        );
        let whole = Rect::new(stats.x, stats.y, stats.width, stats.height + body.height);
        settings::draw(buf, whole, view, &theme, &mut hits);
        key_bar(buf, bar, &entries, &layout, &theme, &mut hits);
        toasts(buf, area, bar_h, app, &theme, &mut hits);
        return hits;
    }
    top_bar(buf, top, "Cryptic Vaults", &theme, &mut hits);
    stats_line(buf, stats, app, &theme);
    main_body(buf, body, app, &theme, &mut hits);
    key_bar(buf, bar, &entries, &layout, &theme, &mut hits);

    match &app.mode {
        Mode::Main => {}
        Mode::Menu(menu) => menu_popup(buf, area, menu, &theme, &mut hits),
        Mode::Log(s) => log_dialog(buf, area, app, s, &theme, &mut hits),
        Mode::Help(s) => help_dialog(buf, area, s, &theme, &mut hits),
        Mode::About(s) => about_dialog(buf, area, s, &theme, &mut hits),
        Mode::Form(f) => form::draw(buf, area, f, &theme, &mut hits),
        Mode::Task(t) => task::draw(buf, area, t, &theme, &mut hits),
        Mode::Drives(view) => {
            for (r, h) in view.draw(buf, area, &theme) {
                hits.push((r, Hit::Drives(h)));
            }
        }
        Mode::Settings(_) => {}
    }
    toasts(buf, area, bar_h, app, &theme, &mut hits);
    hits
}

fn top_bar(buf: &mut Buffer, area: Rect, title: &str, theme: &Theme, hits: &mut Hits) {
    let bg = theme.tint(theme.primary, 0.18);
    fill(buf, area, Style::default().bg(bg));
    put(
        buf,
        area.x + 2,
        area.y,
        "⚙",
        Style::default().fg(theme.primary).bg(bg),
        1,
    );
    hits.push((rect(area.x, area.y, GEAR_WIDTH, 1, area), Hit::Gear));
    let tx = area.x + (area.width.saturating_sub(title.width() as u16)) / 2;
    put(
        buf,
        tx,
        area.y,
        title,
        Style::default().fg(theme.tint(theme.primary, 0.8)).bg(bg),
        area.width,
    );
    let version = format!("  v{VERSION}  ");
    let vw = version.width() as u16;
    put(
        buf,
        (area.x + area.width).saturating_sub(vw),
        area.y,
        &version,
        Style::default()
            .fg(theme.tint(theme.foreground, 0.6))
            .bg(theme.panel),
        vw,
    );
}

fn stats_line(buf: &mut Buffer, area: Rect, app: &App, theme: &Theme) {
    if area.height < 2 {
        return;
    }
    let mut x = area.x + 2;
    let y = area.y + 1;
    for (n, (label, value)) in app.stats.items().iter().enumerate() {
        if n > 0 {
            x += 3;
        }
        let l = Style::default()
            .fg(theme.primary)
            .add_modifier(Modifier::BOLD);
        let v = Style::default()
            .fg(theme.foreground)
            .add_modifier(Modifier::BOLD);
        put(buf, x, y, label, l, area.width.saturating_sub(x - area.x));
        x += label.width() as u16 + 1;
        let value = value.to_string();
        put(buf, x, y, &value, v, area.width.saturating_sub(x - area.x));
        x += value.width() as u16;
    }
}

fn main_body(buf: &mut Buffer, body: Rect, app: &App, theme: &Theme, hits: &mut Hits) {
    let (list, panel) = if !app.panel_open {
        (Some(body), None)
    } else if body.width < NARROW {
        (None, Some(body))
    } else {
        let w = percent(body.width, 45)
            .clamp(PANEL_MIN, PANEL_MAX)
            .min(body.width);
        let [l, p] = Layout::horizontal([Constraint::Min(0), Constraint::Length(w)]).areas(body);
        (Some(l), Some(p))
    };
    if let Some(list) = list {
        hits.push((list, Hit::ListArea));
        table_view(buf, list, app, theme, hits);
    }
    if let Some(panel) = panel {
        hits.push((panel, Hit::PanelArea));
        panel_view(buf, panel, app, theme, hits);
    }
}

fn table_view(buf: &mut Buffer, area: Rect, app: &App, theme: &Theme, hits: &mut Hits) {
    if area.height < 2 {
        return;
    }
    let w = table::widths(&app.rows, area.width as usize);
    put_line(
        buf,
        area.x,
        area.y,
        &table::header_line(&w, theme),
        area.width,
    );
    let visible = (area.height - 1) as usize;
    app.view_rows.set(visible);
    let mut offset = app
        .table_offset
        .get()
        .min(app.rows.len().saturating_sub(visible));
    if app.cursor < offset {
        offset = app.cursor;
    } else if app.cursor >= offset + visible {
        offset = app.cursor + 1 - visible;
    }
    app.table_offset.set(offset);
    let shown = app.rows.iter().enumerate().skip(offset).take(visible);
    let mut y = area.y + 1;
    for (i, row) in shown {
        let selected = i == app.cursor;
        put_line(
            buf,
            area.x,
            y,
            &table::row_line(row, &w, selected, i % 2 == 1, theme),
            area.width,
        );
        hits.push((Rect::new(area.x, y, area.width, 1), Hit::Row(i)));
        y += 1;
    }
    // The padlock fills what is left under the list, and gives way as the list grows.
    let free = Rect::new(
        area.x,
        y,
        area.width,
        (area.y + area.height).saturating_sub(y),
    );
    let art = if free.height >= 21 && free.width >= 38 {
        PADLOCK
    } else if free.height >= 8 && free.width >= 14 {
        PADLOCK_SMALL
    } else {
        return;
    };
    let style = Style::default()
        .fg(theme.tint(theme.primary, 0.14))
        .bg(theme.screen_bg());
    let lines: Vec<&str> = art.lines().collect();
    let art_w = lines.iter().map(|l| l.width()).max().unwrap_or(0) as u16;
    let x = free.x + (free.width - art_w) / 2;
    let y0 = free.y + (free.height - lines.len() as u16) / 2;
    for (n, l) in lines.iter().enumerate() {
        put(buf, x, y0 + n as u16, l, style, free.width);
    }
}

fn put_line(buf: &mut Buffer, x: u16, y: u16, line: &Line<'_>, width: u16) {
    buf.set_line(x, y, line, width);
}

fn button(buf: &mut Buffer, area: Rect, label: &str, style: Style) {
    fill(buf, area, style);
    let x = area.x + (area.width.saturating_sub(label.width() as u16)) / 2;
    let y = area.y + area.height / 2;
    put(buf, x, y, label, style, area.width);
}

fn panel_view(buf: &mut Buffer, area: Rect, app: &App, theme: &Theme, hits: &mut Hits) {
    let focused = app.focus != Focus::Table;
    fill(buf, area, Style::default().bg(theme.surface));
    let border = if focused {
        theme.primary
    } else {
        theme.tint(theme.primary, 0.7)
    };
    for y in area.y..area.y + area.height {
        put(
            buf,
            area.x,
            y,
            "▏",
            Style::default().fg(border).bg(theme.surface),
            1,
        );
    }
    let x = area.x + 3;
    let w = area.width.saturating_sub(4);
    if w < 4 || area.height < 8 {
        return;
    }
    let idle = Style::default()
        .fg(theme.primary)
        .bg(theme.tint(theme.primary, 0.2))
        .add_modifier(Modifier::BOLD);
    let lit = Style::default()
        .fg(theme.background)
        .bg(theme.primary)
        .add_modifier(Modifier::BOLD);
    // `← back` on top, `:: edit ::` at the bottom, the scrolling content between.
    let back = Rect::new(x, area.y + 1, 10.min(w), 1);
    button(
        buf,
        back,
        BACK,
        if app.focus == Focus::Back { lit } else { idle },
    );
    hits.push((back, Hit::PanelBack));
    let edit = Rect::new(x, area.y + area.height - 4, w, 3);
    button(
        buf,
        edit,
        EDIT,
        if app.focus == Focus::Edit { lit } else { idle },
    );
    hits.push((edit, Hit::PanelEdit));
    // The Mac rows sit just above `:: edit ::`, with a blank line between.
    let mac_h = app.mac_panel.as_ref().map_or(0, |p| p.height());
    let rows_y = if mac_h > 0 {
        edit.y.saturating_sub(mac_h + 1)
    } else {
        edit.y
    };
    if let (Some(mac), true) = (&app.mac_panel, mac_h > 0) {
        for (r, c) in mac.draw(buf, Rect::new(x, rows_y, w, mac_h), theme) {
            hits.push((r, Hit::MacCtl(c)));
        }
    }
    let content = Rect::new(x, area.y + 3, w, rows_y.saturating_sub(area.y + 4));
    let lines = panel::lines(&app.details, w as usize, theme);
    let max = lines.len().saturating_sub(content.height as usize);
    let offset = app.panel_scroll.get().min(max);
    app.panel_scroll.set(offset);
    for (n, l) in lines
        .iter()
        .skip(offset)
        .take(content.height as usize)
        .enumerate()
    {
        put_line(buf, content.x, content.y + n as u16, l, content.width);
    }
}

fn key_bar(
    buf: &mut Buffer,
    area: Rect,
    entries: &[Entry],
    layout: &[Vec<keys::BarCell>],
    theme: &Theme,
    hits: &mut Hits,
) {
    let bg = theme.tint(theme.primary, 0.18);
    fill(buf, area, Style::default().bg(bg));
    let key = Style::default()
        .fg(theme.accent)
        .bg(bg)
        .add_modifier(Modifier::BOLD);
    let label = Style::default()
        .fg(theme.tint(theme.foreground, 0.85))
        .bg(bg);
    let sep = Style::default().fg(theme.tint(theme.primary, 0.45)).bg(bg);
    for (row, line) in layout.iter().enumerate().take(area.height as usize) {
        let y = area.y + row as u16;
        let mut x = area.x;
        for (i, cell) in line.iter().enumerate() {
            if i > 0 {
                put(buf, x, y, "│", sep, 1);
                x += 1;
            }
            let e = &entries[cell.entry];
            let n = e.key.width() + 1 + e.label.width();
            let left = (cell.width.saturating_sub(n) / 2) as u16;
            put(buf, x + left, y, &e.key, key, area.width);
            put(
                buf,
                x + left + e.key.width() as u16 + 1,
                y,
                &e.label,
                label,
                area.width,
            );
            let hit = if e.ctrl {
                Hit::BarCtrl(e.code)
            } else {
                Hit::Bar(e.code)
            };
            hits.push((rect(x, y, cell.width as u16, 1, area), hit));
            x += cell.width as u16;
        }
    }
}

// ───────────── dialogs ─────────────

/// A centred dialog: clears its area, draws the frame and the title bar, and returns the inner rectangle.
fn dialog(
    buf: &mut Buffer,
    screen: Rect,
    width: u16,
    height: u16,
    title: &str,
    theme: &Theme,
    hits: &mut Hits,
) -> Rect {
    let w = width
        .min(percent(screen.width, 95))
        .max(20)
        .min(screen.width);
    let h = height.max(6).min(screen.height);
    let r = Rect::new(
        screen.x + (screen.width - w) / 2,
        screen.y + (screen.height - h) / 2,
        w,
        h,
    );
    Clear.render(r, buf);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme.tint(theme.primary, 0.7)))
        .style(Style::default().bg(theme.surface));
    let inner = block.inner(r);
    block.render(r, buf);
    hits.push((r, Hit::ModalArea));
    let bar = Rect::new(inner.x, inner.y, inner.width, 1);
    fill(
        buf,
        bar,
        Style::default().bg(theme.tint(theme.primary, 0.25)),
    );
    put(
        buf,
        bar.x + 1,
        bar.y,
        title,
        Style::default()
            .fg(theme.primary)
            .bg(theme.tint(theme.primary, 0.25))
            .add_modifier(Modifier::BOLD),
        bar.width,
    );
    Rect::new(
        inner.x + 1,
        inner.y + 2,
        inner.width.saturating_sub(2),
        inner.height.saturating_sub(2),
    )
}

/// Draws the buttons right-aligned on the last row of `inner`; returns the rows above them.
fn buttons(
    buf: &mut Buffer,
    inner: Rect,
    items: &[(&str, Hit, bool)],
    theme: &Theme,
    hits: &mut Hits,
) -> Rect {
    let y = inner.y + inner.height.saturating_sub(1);
    let mut x = inner.x + inner.width;
    for (label, hit, primary) in items.iter().rev() {
        let text = format!("  {label}  ");
        let w = text.width() as u16;
        x = x.saturating_sub(w + 1);
        let bg = if *primary {
            theme.tint(theme.primary, 0.4)
        } else {
            theme.panel
        };
        let style = Style::default()
            .fg(theme.foreground)
            .bg(bg)
            .add_modifier(if *primary {
                Modifier::BOLD
            } else {
                Modifier::empty()
            });
        let r = Rect::new(x, y, w, 1);
        button(buf, r, &text, style);
        hits.push((r, *hit));
    }
    Rect::new(
        inner.x,
        inner.y,
        inner.width,
        inner.height.saturating_sub(2),
    )
}

fn scrolled(buf: &mut Buffer, area: Rect, lines: &[Line<'_>], scroll: &Scroll) {
    let page = area.height as usize;
    let offset = scroll.offset.get().min(lines.len().saturating_sub(page));
    scroll.offset.set(offset);
    scroll.page.set(page);
    for (n, l) in lines.iter().skip(offset).take(page).enumerate() {
        put_line(buf, area.x, area.y + n as u16, l, area.width);
    }
}

fn log_dialog(
    buf: &mut Buffer,
    screen: Rect,
    app: &App,
    scroll: &Scroll,
    theme: &Theme,
    hits: &mut Hits,
) {
    let inner = dialog(
        buf,
        screen,
        DIALOG_WIDE,
        percent(screen.height, 90),
        " Command log",
        theme,
        hits,
    );
    let rest = buttons(
        buf,
        inner,
        &[
            ("Copy log", Hit::CopyLog, false),
            ("Close", Hit::CloseModal, true),
        ],
        theme,
        hits,
    );
    fill(buf, rest, Style::default().bg(theme.background));
    let lines: Vec<Line> = if app.log.is_empty() {
        vec![Line::styled(
            crate::app::NOTHING_RAN,
            Style::default().fg(palette::OVERLAY1),
        )]
    } else {
        app.log
            .iter()
            .flat_map(|l| {
                wrap(&l.text, rest.width.saturating_sub(2) as usize)
                    .into_iter()
                    .map(|t| Line::styled(format!(" {t}"), theme.tone(l.tone)))
            })
            .collect()
    };
    scrolled(buf, rest, &lines, scroll);
}

fn help_dialog(buf: &mut Buffer, screen: Rect, scroll: &Scroll, theme: &Theme, hits: &mut Hits) {
    let inner = dialog(
        buf,
        screen,
        DIALOG_WIDE,
        percent(screen.height, 90),
        " Help",
        theme,
        hits,
    );
    let rest = buttons(buf, inner, &[("Close", Hit::CloseModal, true)], theme, hits);
    scrolled(buf, rest, &help::lines(rest.width as usize, theme), scroll);
}

fn about_dialog(buf: &mut Buffer, screen: Rect, scroll: &Scroll, theme: &Theme, hits: &mut Hits) {
    let lines = about::lines(theme);
    let height = (lines.len() as u16 + 6).min(screen.height);
    let inner = dialog(buf, screen, DIALOG_ABOUT, height, about::TITLE, theme, hits);
    let rest = buttons(
        buf,
        inner,
        &[(about::CLOSE, Hit::CloseModal, true)],
        theme,
        hits,
    );
    scrolled(buf, rest, &lines, scroll);
}

// ───────────── menu and toasts ─────────────

fn menu_popup(buf: &mut Buffer, screen: Rect, menu: &Menu, theme: &Theme, hits: &mut Hits) {
    let text = |i: &keys::Item| format!(" {:<6}{} ", i.shown, i.menu.unwrap_or(i.label));
    let w = (menu
        .items
        .iter()
        .map(|i| text(i).width())
        .max()
        .unwrap_or(10) as u16
        + 2)
    .min(screen.width);
    let h = (menu.items.len() as u16 + 2).min(screen.height);
    let (x, y) = match menu.at {
        Some((c, r)) => (
            c.min(screen.width.saturating_sub(w)),
            r.min(screen.height.saturating_sub(h)),
        ),
        None => ((screen.width - w) / 2, (screen.height - h) / 2),
    };
    let r = Rect::new(screen.x + x, screen.y + y, w, h);
    Clear.render(r, buf);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme.primary))
        .title(" Actions ")
        .style(Style::default().fg(theme.foreground).bg(theme.panel));
    let inner = block.inner(r);
    block.render(r, buf);
    for (n, item) in menu.items.iter().enumerate().take(inner.height as usize) {
        let row = Rect::new(inner.x, inner.y + n as u16, inner.width, 1);
        let selected = n == menu.cursor;
        let bg = if selected {
            theme.tint(theme.primary, 0.35)
        } else {
            theme.panel
        };
        let mut mods = Modifier::empty();
        if selected {
            mods |= Modifier::BOLD;
        }
        fill(buf, row, Style::default().bg(bg));
        let key = format!(" {:<6}", item.shown);
        put(
            buf,
            row.x,
            row.y,
            &key,
            Style::default()
                .fg(theme.accent)
                .bg(bg)
                .add_modifier(Modifier::BOLD),
            row.width,
        );
        let label = format!("{} ", item.menu.unwrap_or(item.label));
        put(
            buf,
            row.x + 7,
            row.y,
            &label,
            Style::default()
                .fg(theme.foreground)
                .bg(bg)
                .add_modifier(mods),
            row.width.saturating_sub(7),
        );
        hits.push((row, Hit::MenuItem(n)));
    }
}

fn toasts(buf: &mut Buffer, screen: Rect, bar_h: u16, app: &App, theme: &Theme, hits: &mut Hits) {
    let width = TOAST_WIDTH.min(screen.width.saturating_sub(2));
    if width < 12 {
        return;
    }
    let mut bottom = screen.y + screen.height.saturating_sub(bar_h);
    for t in app.toasts.list.iter().rev() {
        let lines = wrap(&t.message, (width - 4) as usize);
        let h = lines.len() as u16 + 2;
        if bottom < screen.y + h {
            break;
        }
        bottom -= h;
        let r = Rect::new(screen.x + screen.width - width - 1, bottom, width, h);
        let color = match t.severity {
            Severity::Information => theme.accent,
            Severity::Warning => theme.warning,
            Severity::Error => theme.error,
        };
        Clear.render(r, buf);
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(color))
            .style(Style::default().fg(theme.foreground).bg(theme.panel));
        let inner = block.inner(r);
        block.render(r, buf);
        for (n, l) in lines.iter().enumerate() {
            // Verbatim: set_stringn writes the characters as they are, brackets and all.
            put(
                buf,
                inner.x + 1,
                inner.y + n as u16,
                l,
                Style::default().fg(theme.foreground).bg(theme.panel),
                inner.width.saturating_sub(1),
            );
        }
        hits.push((r, Hit::Toast(t.id)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    mod padlock {
        use super::*;

        #[test]
        fn first_lines_keep_their_indentation() {
            // Arrange
            let big = PADLOCK.lines().next().unwrap_or_default();
            let small = PADLOCK_SMALL.lines().next().unwrap_or_default();
            // Act
            let big_indent = big.chars().take_while(|c| *c == ' ').count();
            let small_indent = small.chars().take_while(|c| *c == ' ').count();
            // Assert
            assert_eq!(big_indent, 13);
            assert_eq!(small_indent, 4);
        }
    }
}
