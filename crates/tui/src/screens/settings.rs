//! The settings screen's state: what is on it, where the focus is, and what the user changed. Drawing is
//! `ui::settings`; saving and the links are the app's. Nothing is written until Save.

use std::cell::Cell;

use cryptic_vaults_core::config;
use cryptic_vaults_core::settings::{parse_rescan_input, Settings};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::form::LineEdit;
use crate::theme::THEMES;

pub const TOP_TITLE: &str = "Cryptic Vaults · settings";
pub const TAGLINE: &str = "LUKS2 drive & container encryption for Linux and macOS";
pub const TAGLINE_FAMILY: &str = "A member of the Cryptic family of utilities";
pub const MOUNT_HINT: &str = "{user} is replaced with your user name";
pub const MOUNT_HINT_MAC: &str = "On a Mac, drives appear in the folder you chose at install";
pub const TIPS_HINT: &str = "Opens the tip page in your browser: Bitcoin Lightning, Bitcoin on-chain or Monero. Cryptic Vaults itself never goes online.";
pub const LICENCE: &str = "Apache 2.0 + Commons Clause · github.com/nockesocks/cryptic-vaults";
pub const FAMILY_TITLE: &str = "The Cryptic™ family";
pub const TIP_AMOUNTS: [u8; 3] = [1, 3, 5];
pub const SAVED: &str = "settings saved";
pub const THANKS: &str = "thank you!";
/// How long a link's answer stays on screen.
pub const LINK_TOAST_SECONDS: u64 = 8;

pub const ABOUT_APP: &str = "\
Security is a right, not a privilege.

Linux can encrypt a drive, if you remember cryptsetup's commands, and a Mac can't open those drives at all without paid add-ons. There was no friendly, free way to manage industry standard drive and container encryption on the desktop, and the few tools that tried were jank or lived behind a paywall. The developer rejected these options for both reasons, and Cryptic Vaults was born.

Built for privacy
  · Zero telemetry, analytics or ads.
  · No sign-up or account required.
  · It never goes online: updates and tips open in your own browser. On a Mac, the only traffic is between your Mac and Cryptic Vaults' own small VM.
  · Nothing is stored: passphrases go straight to cryptsetup and are only held in memory while a drive is unlocked.
  · Standard LUKS2, so your drives open with cryptsetup on any Linux machine and in Cryptic Vaults for Android, with or without Cryptic Vaults.

Free, as it should be.
No paywall, no gotcha, no upsell, no monetizing your data. Free forever, because it's the right thing to do. If you don't think that's fair, you can always buy me a coffee! 😊";

pub const FAMILY: &str = "\
Cryptic Vaults is a member of the Cryptic family of utilities:
  · Cryptic Vaults for Android: the same LUKS2 drives and containers on your phone.
  · Cryptic Pass: a password manager, coming soon.
See all Cryptic apps: github.com/nockesocks";

/// What can take the focus, top to bottom.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    Updates,
    Help,
    Theme,
    Transparent,
    MountBase,
    DefaultFs,
    ShowLoops,
    Rescan,
    Back,
    Save,
    Family,
    Android,
    Tip(u8),
}

/// What the app must do after a key or click.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    None,
    Back,
    Save,
    Help,
    Updates,
    Family,
    Android,
    Tip(u8),
    /// The theme or the transparency changed: show it now.
    Preview,
}

pub struct SettingsView {
    pub controls: Vec<Control>,
    pub focus: usize,
    pub themes: Vec<String>,
    pub theme: usize,
    pub transparent: bool,
    pub mount_base: LineEdit,
    pub filesystems: Vec<String>,
    pub fs: usize,
    pub show_loops: bool,
    pub rescan: LineEdit,
    pub mac: bool,
    pub settings_path: String,
    pub scroll: Cell<usize>,
    /// The focus the scroll last followed: scrolling by hand is not pulled back until the focus moves.
    pub seen_focus: Cell<usize>,
}

impl SettingsView {
    /// The screen over the values in force now (`theme` and `transparent` are what is previewed).
    pub fn new(
        settings: &Settings,
        theme: &str,
        transparent: bool,
        filesystems: &[String],
        mac: bool,
        settings_path: &str,
    ) -> SettingsView {
        let mut themes: Vec<String> = THEMES.iter().map(|t| t.name.to_string()).collect();
        themes.sort();
        let mut controls = vec![
            Control::Updates,
            Control::Help,
            Control::Theme,
            Control::Transparent,
        ];
        // On a Mac the app picks the folder itself.
        if !mac {
            controls.push(Control::MountBase);
        }
        controls.extend([
            Control::DefaultFs,
            Control::ShowLoops,
            Control::Rescan,
            Control::Back,
            Control::Save,
            Control::Family,
            Control::Android,
        ]);
        controls.extend(TIP_AMOUNTS.map(Control::Tip));
        SettingsView {
            controls,
            focus: 0,
            theme: themes.iter().position(|t| t == theme).unwrap_or(0),
            themes,
            transparent,
            mount_base: LineEdit::new(&settings.mount_base),
            fs: filesystems
                .iter()
                .position(|f| *f == settings.default_fs)
                .unwrap_or(0),
            filesystems: filesystems.to_vec(),
            show_loops: settings.show_loops,
            rescan: LineEdit::new(&settings.rescan_seconds.to_string()),
            mac,
            settings_path: settings_path.to_string(),
            scroll: Cell::new(0),
            seen_focus: Cell::new(usize::MAX),
        }
    }

    pub fn current(&self) -> Control {
        self.controls
            .get(self.focus)
            .copied()
            .unwrap_or(Control::Back)
    }

    pub fn theme_name(&self) -> &str {
        self.themes.get(self.theme).map_or("", String::as_str)
    }

    pub fn fs_name(&self) -> &str {
        self.filesystems.get(self.fs).map_or("", String::as_str)
    }

    /// The settings this screen would save, over `base` (keys it does not know are kept).
    pub fn to_settings(&self, base: &Settings) -> Settings {
        let mount_base = self.mount_base.text().trim();
        Settings {
            theme: self.theme_name().to_string(),
            transparent: self.transparent,
            mount_base: if mount_base.is_empty() {
                config::DEFAULT_MOUNT_BASE.to_string()
            } else {
                mount_base.to_string()
            },
            default_fs: if self.filesystems.is_empty() {
                base.default_fs.clone()
            } else {
                self.fs_name().to_string()
            },
            show_loops: self.show_loops,
            rescan_seconds: parse_rescan_input(self.rescan.text()),
            extra: base.extra.clone(),
        }
    }

    pub fn focus_control(&mut self, control: Control) {
        if let Some(i) = self.controls.iter().position(|c| *c == control) {
            self.focus = i;
        }
    }

    fn step(&mut self, delta: isize) {
        let n = self.controls.len() as isize;
        self.focus = (self.focus as isize + delta).rem_euclid(n) as usize;
    }

    fn cycle_theme(&mut self, delta: isize) -> Action {
        let n = self.themes.len() as isize;
        self.theme = (self.theme as isize + delta).rem_euclid(n.max(1)) as usize;
        Action::Preview
    }

    fn cycle_fs(&mut self, delta: isize) {
        let n = self.filesystems.len() as isize;
        if n > 0 {
            self.fs = (self.fs as isize + delta).rem_euclid(n) as usize;
        }
    }

    /// Presses or toggles the focused control.
    pub fn activate(&mut self) -> Action {
        match self.current() {
            Control::Updates => Action::Updates,
            Control::Help => Action::Help,
            Control::Theme => self.cycle_theme(1),
            Control::Transparent => {
                self.transparent = !self.transparent;
                Action::Preview
            }
            Control::DefaultFs => {
                self.cycle_fs(1);
                Action::None
            }
            Control::ShowLoops => {
                self.show_loops = !self.show_loops;
                Action::None
            }
            Control::Back => Action::Back,
            Control::Save => Action::Save,
            Control::Family => Action::Family,
            Control::Android => Action::Android,
            Control::Tip(n) => Action::Tip(n),
            Control::MountBase | Control::Rescan => Action::None,
        }
    }

    /// A click on a control: focuses it and presses it.
    pub fn click(&mut self, control: Control) -> Action {
        self.focus_control(control);
        self.activate()
    }

    pub fn paste(&mut self, text: &str) {
        match self.current() {
            Control::MountBase => self.mount_base.insert_str(text),
            Control::Rescan => self.rescan_insert(text),
            _ => {}
        }
    }

    /// The rescan box takes an integer: digits, and a minus sign first.
    fn rescan_insert(&mut self, text: &str) {
        for c in text.chars() {
            let first = self.rescan.text().is_empty();
            if c.is_ascii_digit() || (c == '-' && first) {
                self.rescan.insert(c);
            }
        }
    }

    pub fn key(&mut self, k: KeyEvent) -> Action {
        if k.modifiers.contains(KeyModifiers::CONTROL) {
            return Action::None;
        }
        match k.code {
            KeyCode::Esc => return Action::Back,
            KeyCode::Tab | KeyCode::Down => return self.moved(1),
            KeyCode::BackTab | KeyCode::Up => return self.moved(-1),
            KeyCode::PageDown => {
                self.scroll.set(self.scroll.get().saturating_add(10));
                return Action::None;
            }
            KeyCode::PageUp => {
                self.scroll.set(self.scroll.get().saturating_sub(10));
                return Action::None;
            }
            _ => {}
        }
        match (self.current(), k.code) {
            (Control::MountBase, code) => {
                self.mount_base.key(code);
                Action::None
            }
            (Control::Rescan, KeyCode::Char(c)) => {
                self.rescan_insert(&c.to_string());
                Action::None
            }
            (Control::Rescan, code) => {
                self.rescan.key(code);
                Action::None
            }
            (Control::Theme, KeyCode::Left) => self.cycle_theme(-1),
            (Control::Theme, KeyCode::Right) => self.cycle_theme(1),
            (Control::DefaultFs, KeyCode::Left) => {
                self.cycle_fs(-1);
                Action::None
            }
            (Control::DefaultFs, KeyCode::Right) => {
                self.cycle_fs(1);
                Action::None
            }
            (_, KeyCode::Enter | KeyCode::Char(' ')) => self.activate(),
            _ => Action::None,
        }
    }

    fn moved(&mut self, delta: isize) -> Action {
        self.step(delta);
        Action::None
    }
}

/// Shows no content: a form holds passphrases.
impl std::fmt::Debug for SettingsView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SettingsView(..)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fs() -> Vec<String> {
        vec!["ext4".into(), "xfs".into()]
    }

    fn view(mac: bool) -> SettingsView {
        SettingsView::new(
            &Settings::default(),
            "cryptic-vaults-mocha",
            false,
            &fs(),
            mac,
            "/p",
        )
    }

    fn key(v: &mut SettingsView, code: KeyCode) -> Action {
        v.key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    mod new {
        use super::*;

        #[test]
        fn mount_folder_control_is_missing_on_a_mac() {
            assert!(view(false).controls.contains(&Control::MountBase));
            assert!(!view(true).controls.contains(&Control::MountBase));
        }

        #[test]
        fn default_fs_falls_back_to_the_first_available() {
            // Arrange
            let s = Settings {
                default_fs: "btrfs".into(),
                ..Settings::default()
            };
            // Act
            let v = SettingsView::new(&s, "x", false, &fs(), false, "");
            // Assert
            assert_eq!(v.fs_name(), "ext4");
        }
    }

    mod to_settings {
        use super::*;

        #[test]
        fn blank_mount_folder_means_the_default_and_unknown_keys_survive() {
            // Arrange
            let mut base = Settings::default();
            base.extra.insert("future".into(), true.into());
            let mut v = view(false);
            v.focus_control(Control::MountBase);
            for _ in 0..v.mount_base.char_count() {
                key(&mut v, KeyCode::Backspace);
            }
            // Act
            let out = v.to_settings(&base);
            // Assert
            assert_eq!(out.mount_base, config::DEFAULT_MOUNT_BASE);
            assert!(out.extra.contains_key("future"));
        }

        #[test]
        fn rescan_seconds_follow_the_rescan_rules() {
            // Arrange
            let mut v = view(false);
            v.focus_control(Control::Rescan);
            for _ in 0..3 {
                key(&mut v, KeyCode::Backspace);
            }
            // Act
            let empty = v.to_settings(&Settings::default()).rescan_seconds;
            key(&mut v, KeyCode::Char('-'));
            key(&mut v, KeyCode::Char('5'));
            let negative = v.to_settings(&Settings::default()).rescan_seconds;
            for _ in 0..2 {
                key(&mut v, KeyCode::Backspace);
            }
            for c in ['1', '2'] {
                key(&mut v, KeyCode::Char(c));
            }
            // Assert
            assert_eq!((empty, negative), (0, 0));
            assert_eq!(v.to_settings(&Settings::default()).rescan_seconds, 12);
        }

        #[test]
        fn rescan_box_takes_digits_only() {
            // Arrange
            let mut v = view(false);
            v.focus_control(Control::Rescan);
            // Act
            key(&mut v, KeyCode::Char('x'));
            v.paste("a7b");
            // Assert
            assert_eq!(v.rescan.text(), "47");
        }
    }

    mod keys {
        use super::*;

        #[test]
        fn esc_goes_back_and_enter_on_save_saves() {
            // Arrange
            let mut v = view(false);
            // Act
            let back = key(&mut v, KeyCode::Esc);
            v.focus_control(Control::Save);
            let save = key(&mut v, KeyCode::Enter);
            // Assert
            assert_eq!((back, save), (Action::Back, Action::Save));
        }

        #[test]
        fn arrows_on_the_theme_select_preview_each_theme() {
            // Arrange
            let mut v = view(false);
            v.focus_control(Control::Theme);
            let first = v.theme_name().to_string();
            // Act
            let act = key(&mut v, KeyCode::Right);
            // Assert
            assert_eq!(act, Action::Preview);
            assert_ne!(v.theme_name(), first);
        }

        #[test]
        fn space_toggles_switches() {
            // Arrange
            let mut v = view(false);
            v.focus_control(Control::ShowLoops);
            // Act
            key(&mut v, KeyCode::Char(' '));
            // Assert
            assert!(!v.show_loops);
        }

        #[test]
        fn tip_buttons_carry_their_amount() {
            // Arrange
            let mut v = view(false);
            // Act
            let act = v.click(Control::Tip(3));
            // Assert
            assert_eq!(act, Action::Tip(3));
        }

        #[test]
        fn tab_wraps_around_the_controls() {
            // Arrange
            let mut v = view(false);
            let n = v.controls.len();
            // Act
            for _ in 0..n {
                key(&mut v, KeyCode::Tab);
            }
            // Assert
            assert_eq!(v.focus, 0);
        }
    }
}
