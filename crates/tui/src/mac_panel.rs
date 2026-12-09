//! The details panel's Mac rows (macOS only): Auto-load and Release to Mac when the disk is a drive from the Mac,
//! Open in Finder, Terminal here and Copy path when it has a mount under /media. `MacPanel` is built from the
//! `MacFacts` the details job computed, draws its rows into the space the panel leaves, and sends the requests.

use cryptic_vaults_core::config;
use cryptic_vaults_core::mac::MacFacts;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use unicode_width::UnicodeWidthStr;

use crate::mac_link::MacSender;
use crate::theme::Theme;

pub const AUTO_LABEL: &str = "Auto-load";
pub const RELEASE_LABEL: &str = "Release to Mac";
pub const FINDER_LABEL: &str = "Open in Finder";
pub const TERMINAL_LABEL: &str = "Terminal here";
pub const COPY_LABEL: &str = "Copy path";
pub const MOUNT_FIRST: &str = "mount the drive first";
pub const NOT_A_MAC_DRIVE: &str = "this isn't a drive from the Mac";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacControl {
    Auto,
    Release,
    Finder,
    Terminal,
    CopyPath,
}

/// What pressing a control did that the panel cannot show itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PanelEffect {
    None,
    /// A message for a toast (a warning: nothing was sent).
    Warn(String),
}

/// Where the Mac shows its mounts: `CRYPTIC_VAULTS_MAC_FOLDER`, else `~/cryptic-vaults`.
pub fn mac_folder() -> String {
    std::env::var(config::ENV_MAC_FOLDER)
        .ok()
        .filter(|f| !f.is_empty())
        .unwrap_or_else(|| config::DEFAULT_MAC_FOLDER.to_string())
}

#[derive(Debug, Clone, Default)]
pub struct MacPanel {
    facts: MacFacts,
    /// The Auto-load switch as shown.
    pub auto: bool,
    pub focus: Option<MacControl>,
    folder: String,
}

impl MacPanel {
    pub fn new(facts: MacFacts) -> Self {
        MacPanel::with_folder(facts, mac_folder())
    }

    pub fn with_folder(facts: MacFacts, folder: String) -> Self {
        MacPanel {
            auto: facts.drive.as_ref().is_some_and(|d| d.auto),
            facts,
            focus: None,
            folder,
        }
    }

    /// The controls shown, in focus order.
    pub fn controls(&self) -> Vec<MacControl> {
        let mut out = Vec::new();
        if self.facts.drive.is_some() {
            out.extend([MacControl::Auto, MacControl::Release]);
        }
        if self.facts.share.is_some() {
            out.extend([
                MacControl::Finder,
                MacControl::Terminal,
                MacControl::CopyPath,
            ]);
        }
        out
    }

    /// Lines the rows take: 0 when the disk has neither row.
    pub fn height(&self) -> u16 {
        u16::from(self.facts.drive.is_some()) + u16::from(self.facts.share.is_some())
    }

    pub fn focus_next(&mut self) {
        self.step(1);
    }

    pub fn focus_prev(&mut self) {
        self.step(-1);
    }

    fn step(&mut self, by: isize) {
        let all = self.controls();
        if all.is_empty() {
            return;
        }
        let at = self.focus.and_then(|f| all.iter().position(|c| *c == f));
        let next = match at {
            None if by > 0 => 0,
            None => all.len() - 1,
            Some(i) => (i as isize + by).rem_euclid(all.len() as isize) as usize,
        };
        self.focus = Some(all[next]);
    }

    /// Presses a control (a click, or space on the focused one).
    pub fn press(&mut self, control: MacControl, mac: &MacSender) -> PanelEffect {
        match control {
            MacControl::Auto => {
                let Some(drive) = self.facts.drive.as_mut() else {
                    return PanelEffect::Warn(NOT_A_MAC_DRIVE.into());
                };
                self.auto = !self.auto;
                if self.auto != drive.auto {
                    mac.set_auto(&drive.id, self.auto);
                    drive.auto = self.auto;
                }
                PanelEffect::None
            }
            MacControl::Release => match &self.facts.drive {
                Some(d) => {
                    mac.release(&d.id, &d.name);
                    PanelEffect::None
                }
                None => PanelEffect::Warn(NOT_A_MAC_DRIVE.into()),
            },
            MacControl::Finder | MacControl::Terminal | MacControl::CopyPath => {
                let Some(name) = &self.facts.share else {
                    return PanelEffect::Warn(MOUNT_FIRST.into());
                };
                let where_ = format!("{}/{name}", self.folder);
                let (op, done) = match control {
                    MacControl::Finder => {
                        (config::OP_FINDER, format!("opening {where_} in Finder"))
                    }
                    MacControl::Terminal => (
                        config::OP_TERMINAL,
                        format!("opening a terminal in {where_}"),
                    ),
                    _ => (config::OP_COPY, format!("copied {where_}")),
                };
                mac.open_share(op, name, &done);
                PanelEffect::None
            }
        }
    }

    /// Space on the focused control.
    pub fn press_focused(&mut self, mac: &MacSender) -> PanelEffect {
        match self.focus {
            Some(c) => self.press(c, mac),
            None => PanelEffect::None,
        }
    }

    /// Draws the rows from the top of `area` and returns what each rectangle answers to.
    pub fn draw(&self, buf: &mut Buffer, area: Rect, theme: &Theme) -> Vec<(Rect, MacControl)> {
        let mut hits = Vec::new();
        let mut y = area.y;
        let plain = Style::default().fg(theme.foreground).bg(theme.surface);
        let idle = Style::default()
            .fg(theme.foreground)
            .bg(theme.panel)
            .add_modifier(Modifier::BOLD);
        let lit = Style::default()
            .fg(theme.background)
            .bg(theme.primary)
            .add_modifier(Modifier::BOLD);
        let style = |c: MacControl| if self.focus == Some(c) { lit } else { idle };
        let button = |buf: &mut Buffer,
                      hits: &mut Vec<(Rect, MacControl)>,
                      x: &mut u16,
                      y: u16,
                      c: MacControl,
                      label: &str| {
            let text = format!(" {label} ");
            let w = (text.width() as u16).min(area.right().saturating_sub(*x));
            if w == 0 {
                return;
            }
            let r = Rect::new(*x, y, w, 1);
            buf.set_stringn(r.x, r.y, &text, w as usize, style(c));
            hits.push((r, c));
            *x += w + 1;
        };
        if self.facts.drive.is_some() && y < area.bottom() {
            let mut x = area.x;
            buf.set_stringn(x, y, AUTO_LABEL, area.width as usize, plain);
            x += AUTO_LABEL.width() as u16 + 1;
            let (pill, on) = if self.auto {
                ("  on ", true)
            } else {
                (" off ", false)
            };
            let sw = Style::default()
                .fg(if on {
                    theme.background
                } else {
                    theme.foreground
                })
                .bg(if on { theme.success } else { theme.panel })
                .add_modifier(if self.focus == Some(MacControl::Auto) {
                    Modifier::REVERSED | Modifier::BOLD
                } else {
                    Modifier::BOLD
                });
            let r = Rect::new(x, y, 5.min(area.right().saturating_sub(x)), 1);
            buf.set_stringn(r.x, r.y, pill, r.width as usize, sw);
            hits.push((r, MacControl::Auto));
            x += 6;
            button(
                buf,
                &mut hits,
                &mut x,
                y,
                MacControl::Release,
                RELEASE_LABEL,
            );
            y += 1;
        }
        if self.facts.share.is_some() && y < area.bottom() {
            let mut x = area.x;
            for (c, label) in [
                (MacControl::Finder, FINDER_LABEL),
                (MacControl::Terminal, TERMINAL_LABEL),
                (MacControl::CopyPath, COPY_LABEL),
            ] {
                button(buf, &mut hits, &mut x, y, c, label);
            }
        }
        hits
    }
}
