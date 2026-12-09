//! Drawing the settings screen: a scrolling column of sections, rows and buttons.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use unicode_width::UnicodeWidthStr;

use super::{fill, put, Hits};
use crate::app::Hit;
use crate::screens::settings::{self as s, Control, SettingsView};
use crate::theme::{palette, Theme};
use crate::toast::wrap;
use crate::VERSION;

const LABEL_WIDTH: u16 = 40;
const BOX_WIDTH: u16 = 30;
const MAX_WIDTH: u16 = 100;

enum Line {
    Blank,
    Section(String),
    Hint(String),
    Body(String),
    Title(String),
    Row(&'static str, Control),
    Buttons(Vec<Control>),
}

fn button_label(c: Control) -> String {
    match c {
        Control::Updates => "Check for updates".into(),
        Control::Help => "View Help".into(),
        Control::Back => "Back".into(),
        Control::Save => "Save".into(),
        Control::Family => "All Cryptic apps".into(),
        Control::Android => "Cryptic Vaults for Android".into(),
        Control::Tip(n) => format!("☕ ${n}"),
        _ => String::new(),
    }
}

fn lines(view: &SettingsView, width: usize) -> Vec<Line> {
    let wrapped = |text: &str, out: &mut Vec<Line>, hint: bool| {
        for l in wrap(text, width) {
            out.push(if hint { Line::Hint(l) } else { Line::Body(l) });
        }
    };
    let mut out = vec![
        Line::Title(format!("Cryptic Vaults  v{VERSION}")),
        Line::Hint(s::TAGLINE.into()),
        Line::Hint(s::TAGLINE_FAMILY.into()),
        Line::Buttons(vec![Control::Updates, Control::Help]),
        Line::Blank,
    ];
    wrapped(
        &format!(
            "Opens the latest release in your browser; Cryptic Vaults never goes online itself. If its version is newer than v{VERSION}, run the install command again (see View Help)."
        ),
        &mut out,
        true,
    );
    out.push(Line::Section("Appearance".into()));
    out.push(Line::Row("Theme", Control::Theme));
    out.push(Line::Row("Transparent background", Control::Transparent));
    out.push(Line::Section("Mounting".into()));
    if !view.mac {
        out.push(Line::Row("Default mount folder", Control::MountBase));
    }
    out.push(Line::Hint(format!(
        "   {}",
        if view.mac {
            s::MOUNT_HINT_MAC
        } else {
            s::MOUNT_HINT
        }
    )));
    out.push(Line::Row("Default filesystem", Control::DefaultFs));
    out.push(Line::Section("Device list".into()));
    out.push(Line::Row(
        "Show loop devices / containers",
        Control::ShowLoops,
    ));
    out.push(Line::Row(
        "Auto-rescan every (seconds, 0 = off)",
        Control::Rescan,
    ));
    out.push(Line::Blank);
    out.push(Line::Hint(format!("Saved to {}", view.settings_path)));
    out.push(Line::Buttons(vec![Control::Back, Control::Save]));
    out.push(Line::Section("About".into()));
    for l in s::ABOUT_APP.lines() {
        if l.is_empty() {
            out.push(Line::Blank);
        } else {
            wrapped(l, &mut out, false);
        }
    }
    out.push(Line::Section(s::FAMILY_TITLE.into()));
    for l in s::FAMILY.lines() {
        wrapped(l, &mut out, false);
    }
    out.push(Line::Buttons(vec![Control::Family, Control::Android]));
    out.push(Line::Section("Buy the dev a coffee!".into()));
    wrapped(s::TIPS_HINT, &mut out, true);
    out.push(Line::Buttons(s::TIP_AMOUNTS.map(Control::Tip).to_vec()));
    out.push(Line::Blank);
    out.push(Line::Hint(s::LICENCE.into()));
    out
}

pub(super) fn draw(
    buf: &mut Buffer,
    area: Rect,
    view: &SettingsView,
    theme: &Theme,
    hits: &mut Hits,
) {
    let w = area.width.saturating_sub(4).min(MAX_WIDTH);
    let x0 = area.x + 2;
    let all = lines(view, w as usize);
    let page = area.height as usize;
    let focus = view.current();
    let focus_row = all.iter().position(|l| match l {
        Line::Row(_, c) => *c == focus,
        Line::Buttons(cs) => cs.contains(&focus),
        _ => false,
    });
    let mut offset = view.scroll.get().min(all.len().saturating_sub(page));
    let moved = view.seen_focus.replace(view.focus) != view.focus;
    if let (true, Some(i)) = (moved, focus_row) {
        if i < offset {
            offset = i;
        } else if i >= offset + page {
            offset = i + 1 - page.max(1);
        }
    }
    view.scroll.set(offset);
    let dim = Style::default().fg(theme.tint(theme.foreground, 0.6));
    let fg = Style::default().fg(theme.foreground);
    for (n, line) in all.iter().skip(offset).take(page).enumerate() {
        let y = area.y + n as u16;
        match line {
            Line::Blank => {}
            Line::Title(t) => put(buf, x0, y, t, fg.add_modifier(Modifier::BOLD), w),
            Line::Section(t) => put(
                buf,
                x0,
                y,
                &format!("▌ {t}"),
                Style::default()
                    .fg(theme.primary)
                    .add_modifier(Modifier::BOLD),
                w,
            ),
            Line::Hint(t) => put(buf, x0, y, t, dim, w),
            Line::Body(t) => put(buf, x0, y, t, fg, w),
            Line::Row(label, control) => {
                put(buf, x0, y, label, fg, LABEL_WIDTH);
                let r = Rect::new(
                    x0 + LABEL_WIDTH.min(w),
                    y,
                    BOX_WIDTH.min(w.saturating_sub(LABEL_WIDTH)),
                    1,
                );
                draw_control(buf, r, view, *control, *control == focus, theme);
                if let Some(i) = view.controls.iter().position(|c| c == control) {
                    hits.push((r, Hit::Setting(i)));
                }
            }
            Line::Buttons(cs) => {
                let mut x = x0;
                for c in cs {
                    let text = format!("  {}  ", button_label(*c));
                    let bw = text.width() as u16;
                    if x + bw > x0 + w {
                        break;
                    }
                    let primary = matches!(c, Control::Updates | Control::Save | Control::Family);
                    let bg = if *c == focus {
                        theme.tint(theme.primary, 0.6)
                    } else if primary {
                        theme.tint(theme.primary, 0.4)
                    } else {
                        theme.panel
                    };
                    let r = Rect::new(x, y, bw, 1);
                    fill(buf, r, Style::default().bg(bg));
                    put(
                        buf,
                        x,
                        y,
                        &text,
                        Style::default().fg(theme.foreground).bg(bg),
                        bw,
                    );
                    if let Some(i) = view.controls.iter().position(|k| k == c) {
                        hits.push((r, Hit::Setting(i)));
                    }
                    x += bw + 1;
                }
            }
        }
    }
}

fn draw_control(
    buf: &mut Buffer,
    r: Rect,
    view: &SettingsView,
    control: Control,
    focused: bool,
    theme: &Theme,
) {
    let bg = if focused {
        theme.tint(theme.primary, 0.3)
    } else {
        theme.tint(theme.primary, 0.12)
    };
    let st = Style::default().fg(theme.foreground).bg(bg);
    fill(buf, r, st);
    let text = match control {
        Control::Theme => format!("‹ {} ›", view.theme_name()),
        Control::DefaultFs => format!("‹ {} ›", view.fs_name()),
        Control::Transparent => switch(view.transparent),
        Control::ShowLoops => switch(view.show_loops),
        Control::MountBase | Control::Rescan => {
            let edit = if control == Control::MountBase {
                &view.mount_base
            } else {
                &view.rescan
            };
            let (shown, col) = edit.view(r.width.saturating_sub(2) as usize, false);
            put(buf, r.x + 1, r.y, &shown, st, r.width.saturating_sub(2));
            if focused {
                let cx = r.x + 1 + col as u16;
                if cx < r.x + r.width {
                    buf[(cx, r.y)].set_style(st.add_modifier(Modifier::REVERSED));
                }
            }
            return;
        }
        _ => String::new(),
    };
    let color = if matches!(control, Control::Transparent | Control::ShowLoops) {
        st.fg(if text.contains("on") {
            palette::GREEN
        } else {
            palette::OVERLAY1
        })
    } else {
        st
    };
    put(buf, r.x + 1, r.y, &text, color, r.width.saturating_sub(2));
}

fn switch(on: bool) -> String {
    if on { "● on" } else { "○ off" }.to_string()
}
