//! The Drives screen (macOS): every external drive plugged into the Mac, in Cryptic Vaults or left to macOS.
//! `DrivesView` holds the rows and the cursor, answers keys and clicks through a `MacSender`, and draws itself;
//! the app owns it as a mode, calls `sync` with the handle's drive list on every tick, and maps the returned
//! hit rectangles to `DrivesHit`.

use cryptic_vaults_core::mac::{MacDrive, Where};
use cryptic_vaults_core::naming::human;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Widget};
use unicode_width::UnicodeWidthStr;

use crate::mac_link::MacSender;
use crate::theme::Theme;
use crate::toast::wrap;

pub const TITLE: &str = " Drives on this Mac";
pub const NONE: &str = "No external drives plugged in.";
pub const HINT: &str = "Auto-load: take the drive whenever it's plugged in. \
Release hands it back to macOS; unmount it first. Keys: ↑↓ pick a drive, space switches Auto-load, ⏎ loads or releases.";
pub const CLOSE: &str = "Close";
pub const IN_VAULTS: &str = "in Cryptic Vaults";
pub const ON_MAC: &str = "on Mac";
pub const DENIED: &str = "macOS denied access";
pub const LOAD: &str = "Load";
pub const RELEASE: &str = "Release";
const AUTO_LABEL: &str = "Auto-load";
const DIALOG_WIDTH: u16 = 104;
/// "Auto-load", the switch, the button: what each row keeps on its right.
const RIGHT: u16 = 9 + 1 + 5 + 2 + 11;

/// What a recorded rectangle answers to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrivesHit {
    Row(usize),
    Auto(usize),
    Action(usize),
    Close,
    /// The dialog itself (a click on it does nothing, one outside it does not reach the screen below).
    Area,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Stay,
    /// The app returns to the main screen and rescans.
    Close,
}

#[derive(Debug, Default)]
pub struct DrivesView {
    drives: Vec<MacDrive>,
    pub cursor: usize,
}

impl DrivesView {
    pub fn new(drives: Vec<MacDrive>) -> Self {
        DrivesView { drives, cursor: 0 }
    }

    pub fn drives(&self) -> &[MacDrive] {
        &self.drives
    }

    /// Takes the wrapper's list when it differs from the one shown.
    pub fn sync(&mut self, drives: &[MacDrive]) {
        if self.drives != drives {
            self.drives = drives.to_vec();
            self.cursor = self.cursor.min(self.drives.len().saturating_sub(1));
        }
    }

    /// Turns Auto-load of row `i` on or off.
    pub fn toggle_auto(&mut self, i: usize, mac: &MacSender) {
        if let Some(d) = self.drives.get_mut(i) {
            d.auto = !d.auto;
            mac.set_auto(&d.id, d.auto);
        }
    }

    /// Load (a drive the Mac holds) or Release (one that is Cryptic Vaults').
    pub fn act(&self, i: usize, mac: &MacSender) {
        let Some(d) = self.drives.get(i) else { return };
        match d.location {
            Where::Mac => mac.load(&d.id, &d.name),
            Where::Vm => mac.release(&d.id, &d.name),
        }
    }

    pub fn key(&mut self, key: KeyEvent, mac: &MacSender) -> Outcome {
        match key.code {
            KeyCode::Esc | KeyCode::Char('d' | 'q') => return Outcome::Close,
            KeyCode::Up => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Down => {
                self.cursor = (self.cursor + 1).min(self.drives.len().saturating_sub(1));
            }
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = self.drives.len().saturating_sub(1),
            KeyCode::Char(' ') => self.toggle_auto(self.cursor, mac),
            KeyCode::Enter => self.act(self.cursor, mac),
            _ => {}
        }
        Outcome::Stay
    }

    pub fn click(&mut self, hit: DrivesHit, mac: &MacSender) -> Outcome {
        match hit {
            DrivesHit::Close => return Outcome::Close,
            DrivesHit::Row(i) => self.cursor = i,
            DrivesHit::Auto(i) => {
                self.cursor = i;
                self.toggle_auto(i, mac);
            }
            DrivesHit::Action(i) => {
                self.cursor = i;
                self.act(i, mac);
            }
            DrivesHit::Area => {}
        }
        Outcome::Stay
    }

    /// The row text before the switch: `<name>  <size>  ·  <where>`, plus the colour of `<where>`.
    pub fn row_text(d: &MacDrive) -> (String, &'static str, WhereTone) {
        let (place, tone) = if d.error.is_some() {
            (DENIED, WhereTone::Error)
        } else if d.location == Where::Vm {
            (IN_VAULTS, WhereTone::Good)
        } else {
            (ON_MAC, WhereTone::Dim)
        };
        (
            format!("{}  {}  ·  ", d.name, human(Some(d.size))),
            place,
            tone,
        )
    }

    /// Draws the dialog over `screen` and returns what each rectangle answers to.
    pub fn draw(&self, buf: &mut Buffer, screen: Rect, theme: &Theme) -> Vec<(Rect, DrivesHit)> {
        let mut hits = Vec::new();
        let hint_w = DIALOG_WIDTH.min(screen.width).saturating_sub(4).max(10) as usize;
        let hint = wrap(HINT, hint_w);
        let rows = self.drives.len().max(1) as u16;
        let want = 2 + rows + 1 + hint.len() as u16 + 2 + 2;
        let w = DIALOG_WIDTH.min(screen.width);
        let h = want.min(screen.height);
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
        hits.push((r, DrivesHit::Area));
        let bar_bg = theme.tint(theme.primary, 0.25);
        let bar = Rect::new(inner.x, inner.y, inner.width, 1);
        buf.set_style(bar, Style::default().bg(bar_bg));
        buf.set_stringn(
            bar.x + 1,
            bar.y,
            TITLE,
            bar.width as usize,
            Style::default()
                .fg(theme.primary)
                .bg(bar_bg)
                .add_modifier(Modifier::BOLD),
        );
        let x = inner.x + 1;
        let width = inner.width.saturating_sub(2);
        let mut y = inner.y + 2;
        let last_y = inner.y + inner.height.saturating_sub(1);
        let base = Style::default().fg(theme.foreground).bg(theme.surface);
        if self.drives.is_empty() {
            buf.set_stringn(x, y, NONE, width as usize, base);
            y += 1;
        }
        for (i, d) in self.drives.iter().enumerate() {
            if y + 4 >= last_y {
                break;
            }
            self.draw_row(buf, Rect::new(x, y, width, 1), i, d, theme, &mut hits);
            y += 1;
        }
        y += 1;
        for line in &hint {
            if y >= last_y {
                break;
            }
            buf.set_stringn(
                x,
                y,
                line,
                width as usize,
                Style::default()
                    .fg(theme.tint(theme.foreground, 0.6))
                    .bg(theme.surface),
            );
            y += 1;
        }
        let text = format!("  {CLOSE}  ");
        let bw = text.width() as u16;
        let button = Rect::new(x + width.saturating_sub(bw), last_y, bw.min(width), 1);
        buf.set_stringn(
            button.x,
            button.y,
            &text,
            button.width as usize,
            Style::default()
                .fg(theme.foreground)
                .bg(theme.tint(theme.primary, 0.4))
                .add_modifier(Modifier::BOLD),
        );
        hits.push((button, DrivesHit::Close));
        hits
    }

    fn draw_row(
        &self,
        buf: &mut Buffer,
        row: Rect,
        i: usize,
        d: &MacDrive,
        theme: &Theme,
        hits: &mut Vec<(Rect, DrivesHit)>,
    ) {
        let selected = i == self.cursor;
        let bg = if selected {
            theme.tint(theme.primary, 0.18)
        } else {
            theme.surface
        };
        let base = Style::default().fg(theme.foreground).bg(bg);
        buf.set_style(row, base);
        hits.push((row, DrivesHit::Row(i)));
        let left_w = row.width.saturating_sub(RIGHT + 1) as usize;
        let (lead, place, tone) = Self::row_text(d);
        let place_style = match tone {
            WhereTone::Good => Style::default()
                .fg(theme.success)
                .bg(bg)
                .add_modifier(Modifier::BOLD),
            WhereTone::Error => Style::default()
                .fg(theme.error)
                .bg(bg)
                .add_modifier(Modifier::BOLD),
            WhereTone::Dim => Style::default()
                .fg(theme.tint(theme.foreground, 0.6))
                .bg(bg),
        };
        buf.set_stringn(row.x, row.y, &lead, left_w, base);
        let used = lead.width();
        if used < left_w {
            buf.set_stringn(
                row.x + used as u16,
                row.y,
                place,
                left_w - used,
                place_style,
            );
        }
        let mut x = row.x + row.width.saturating_sub(RIGHT);
        buf.set_stringn(x, row.y, AUTO_LABEL, 9, base);
        x += 10;
        let (pill, pill_style) = if d.auto {
            (
                "  on ",
                Style::default()
                    .fg(theme.background)
                    .bg(theme.success)
                    .add_modifier(Modifier::BOLD),
            )
        } else {
            (
                " off ",
                Style::default().fg(theme.foreground).bg(theme.panel),
            )
        };
        let switch = Rect::new(x, row.y, 5, 1);
        buf.set_stringn(switch.x, switch.y, pill, 5, pill_style);
        hits.push((switch, DrivesHit::Auto(i)));
        x += 7;
        let label = if d.location == Where::Vm {
            RELEASE
        } else {
            LOAD
        };
        let text = format!("{label:^11}");
        let button = Rect::new(x, row.y, 11, 1);
        buf.set_stringn(
            button.x,
            button.y,
            &text,
            11,
            Style::default().fg(theme.foreground).bg(theme.panel),
        );
        hits.push((button, DrivesHit::Action(i)));
    }
}

/// How the `<where>` part of a row is coloured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhereTone {
    Good,
    Dim,
    Error,
}
