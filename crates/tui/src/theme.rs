//! The three Cryptic Vaults themes (palette of the Python app) and the transparent option.

use ratatui::style::{Color, Modifier, Style};

use crate::source::Tone;

/// The Catppuccin-derived palette the cells use, whatever the theme.
pub mod palette {
    use ratatui::style::Color;

    pub const MAUVE: Color = Color::Rgb(0x9a, 0x74, 0xdc);
    pub const RED: Color = Color::Rgb(0xf3, 0x8b, 0xa8);
    pub const PEACH: Color = Color::Rgb(0xfa, 0xb3, 0x87);
    pub const YELLOW: Color = Color::Rgb(0xf9, 0xe2, 0xaf);
    pub const GREEN: Color = Color::Rgb(0xa6, 0xe3, 0xa1);
    pub const TEAL: Color = Color::Rgb(0x94, 0xe2, 0xd5);
    pub const TEXT: Color = Color::Rgb(0xcd, 0xd6, 0xf4);
    pub const SUBTEXT1: Color = Color::Rgb(0xba, 0xc2, 0xde);
    pub const SUBTEXT0: Color = Color::Rgb(0xa6, 0xad, 0xc8);
    pub const OVERLAY1: Color = Color::Rgb(0x7f, 0x84, 0x9c);
    pub const OVERLAY0: Color = Color::Rgb(0x6c, 0x70, 0x86);
}

#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub name: &'static str,
    pub primary: Color,
    pub secondary: Color,
    pub accent: Color,
    pub foreground: Color,
    pub background: Color,
    pub surface: Color,
    pub panel: Color,
    pub success: Color,
    pub warning: Color,
    pub error: Color,
    pub transparent: bool,
}

const fn rgb(hex: u32) -> Color {
    Color::Rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

pub const THEMES: [Theme; 3] = [
    Theme {
        name: "cryptic-vaults-mocha",
        primary: rgb(0x8d66ce),
        secondary: rgb(0x6c4ea0),
        accent: rgb(0xa07de0),
        foreground: palette::TEXT,
        background: rgb(0x14111c),
        surface: rgb(0x1b1726),
        panel: rgb(0x2a2340),
        success: palette::GREEN,
        warning: palette::YELLOW,
        error: palette::RED,
        transparent: false,
    },
    Theme {
        name: "cryptic-vaults-violet",
        primary: rgb(0x8d66ce),
        secondary: rgb(0x503584),
        accent: rgb(0xa07de0),
        foreground: rgb(0xe2dcf5),
        background: rgb(0x0f0b18),
        surface: rgb(0x171126),
        panel: rgb(0x2b1f47),
        success: rgb(0x9be0a8),
        warning: rgb(0xf2d48a),
        error: rgb(0xf28aa5),
        transparent: false,
    },
    Theme {
        name: "cryptic-vaults-dusk",
        primary: rgb(0x9a7ad4),
        secondary: rgb(0x6c4ea0),
        accent: rgb(0xb096e0),
        foreground: rgb(0xd6d3e0),
        background: rgb(0x17161d),
        surface: rgb(0x1e1d26),
        panel: rgb(0x2c2a38),
        success: rgb(0xa3d9a5),
        warning: rgb(0xe8d09a),
        error: rgb(0xe89aa8),
        transparent: false,
    },
];

fn channels(c: Color) -> (f32, f32, f32) {
    match c {
        Color::Rgb(r, g, b) => (f32::from(r), f32::from(g), f32::from(b)),
        _ => (0.0, 0.0, 0.0),
    }
}

/// `fg` at `alpha` over `bg`, as Textual's "color 18%" does.
pub fn blend(fg: Color, bg: Color, alpha: f32) -> Color {
    let (fr, fg_, fb) = channels(fg);
    let (br, bg_, bb) = channels(bg);
    let mix = |f: f32, b: f32| (f * alpha + b * (1.0 - alpha)).round().clamp(0.0, 255.0) as u8;
    Color::Rgb(mix(fr, br), mix(fg_, bg_), mix(fb, bb))
}

impl Theme {
    /// The named theme; an unknown name (a Textual theme saved by the Python app) gives the default.
    pub fn by_name(name: &str, transparent: bool) -> Theme {
        let mut theme = THEMES
            .iter()
            .find(|t| t.name == name)
            .copied()
            .unwrap_or(THEMES[0]);
        theme.transparent = transparent;
        theme
    }

    /// The screen background: the terminal's own when transparent.
    pub fn screen_bg(&self) -> Color {
        if self.transparent {
            Color::Reset
        } else {
            self.background
        }
    }

    pub fn tint(&self, color: Color, alpha: f32) -> Color {
        blend(color, self.background, alpha)
    }

    pub fn base(&self) -> Style {
        Style::default().fg(self.foreground).bg(self.screen_bg())
    }

    pub fn tone(&self, tone: Tone) -> Style {
        let bold = Modifier::BOLD;
        match tone {
            Tone::Text => Style::default().fg(palette::TEXT),
            Tone::Mauve => Style::default().fg(palette::MAUVE).add_modifier(bold),
            Tone::Overlay0 => Style::default().fg(palette::OVERLAY0),
            Tone::Overlay1 => Style::default().fg(palette::OVERLAY1),
            Tone::Subtext0 => Style::default().fg(palette::SUBTEXT0),
            Tone::Subtext1 => Style::default().fg(palette::SUBTEXT1),
            Tone::Green => Style::default().fg(palette::GREEN),
            Tone::GreenBold => Style::default().fg(palette::GREEN).add_modifier(bold),
            Tone::Yellow => Style::default().fg(palette::YELLOW),
            Tone::Teal => Style::default().fg(palette::TEAL),
            Tone::Peach => Style::default().fg(palette::PEACH),
            Tone::Red => Style::default().fg(palette::RED),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    mod by_name {
        use super::*;

        #[test]
        fn unknown_name_gives_the_default_theme() {
            assert_eq!(
                Theme::by_name("gruvbox", false).name,
                "cryptic-vaults-mocha"
            );
        }

        #[test]
        fn transparent_resets_the_screen_background() {
            assert_eq!(
                Theme::by_name("cryptic-vaults-dusk", true).screen_bg(),
                Color::Reset
            );
        }
    }
}
