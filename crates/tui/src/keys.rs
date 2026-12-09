//! The key tables: one per mode. The key bar, the `.` actions menu and the help keys table all read them, so a
//! letter means one thing everywhere and the three never drift apart.

use ratatui::crossterm::event::KeyCode;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cmd {
    Details,
    Mount,
    Unmount,
    Encrypt,
    Container,
    Format,
    Wipe,
    Attach,
    Edit,
    Copy,
    Rescan,
    Drives,
    Settings,
    Log,
    Help,
    About,
    Quit,
    Actions,
    /// Leave the current view (modal, menu, or the details panel).
    Close,
    /// Press the focused panel button, or pick the highlighted menu item.
    Select,
    /// Cancel a form, or ask a running task to stop.
    Cancel,
    /// Save the settings.
    Save,
    /// Move to the next field.
    Next,
    /// Submit a form.
    Submit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bar {
    Always,
    /// Only on macOS.
    Mac,
    Never,
}

#[derive(Debug)]
pub struct Item {
    pub keys: &'static [KeyCode],
    /// The key as the bar shows it.
    pub shown: &'static str,
    /// The bar entry is a control-key chord: a click presses `ctrl` plus the first key.
    pub ctrl: bool,
    /// The keys as the help table shows them.
    pub all: &'static str,
    pub label: &'static str,
    pub cmd: Cmd,
    pub bar: Bar,
    /// The text in the actions menu; `None` keeps the item out of it.
    pub menu: Option<&'static str>,
    /// One line for the help keys table; empty keeps the item out of it.
    pub help: &'static str,
}

macro_rules! item {
    ($keys:expr, $shown:expr, $all:expr, $label:expr, $cmd:expr, $bar:expr, $menu:expr, $help:expr) => {
        Item {
            keys: $keys,
            shown: $shown,
            ctrl: false,
            all: $all,
            label: $label,
            cmd: $cmd,
            bar: $bar,
            menu: $menu,
            help: $help,
        }
    };
}

const SPACE: KeyCode = KeyCode::Char(' ');
const ESC: KeyCode = KeyCode::Esc;
const ENTER: KeyCode = KeyCode::Enter;

/// The main view's keys, in key bar and menu order.
pub static MAIN: [Item; 19] = [
    item!(
        &[SPACE, ENTER],
        "space",
        "`space` `⏎`",
        "Details",
        Cmd::Details,
        Bar::Always,
        Some("Details"),
        "Open or close the details of the drive"
    ),
    item!(
        &[KeyCode::Char('m')],
        "m",
        "`m`",
        "Mount",
        Cmd::Mount,
        Bar::Always,
        Some("Mount"),
        "Mount (asks for the passphrase if the drive is encrypted)"
    ),
    item!(
        &[KeyCode::Char('u')],
        "u",
        "`u`",
        "Unmount",
        Cmd::Unmount,
        Bar::Always,
        Some("Unmount"),
        "Unmount, and lock it if it's encrypted"
    ),
    item!(
        &[KeyCode::Char('e'), KeyCode::Char('E')],
        "e",
        "`e`",
        "Encrypt",
        Cmd::Encrypt,
        Bar::Always,
        Some("Encrypt"),
        "Encrypt (erases the drive)"
    ),
    item!(
        &[KeyCode::Char('c')],
        "c",
        "`c`",
        "Container",
        Cmd::Container,
        Bar::Always,
        Some("Container"),
        "Make an encrypted container file"
    ),
    item!(
        &[KeyCode::Char('f')],
        "f",
        "`f`",
        "Format",
        Cmd::Format,
        Bar::Always,
        Some("Format"),
        "Format (erases the drive)"
    ),
    item!(
        &[KeyCode::Char('w')],
        "w",
        "`w`",
        "Wipe",
        Cmd::Wipe,
        Bar::Always,
        Some("Wipe"),
        "Wipe (erases the drive)"
    ),
    item!(
        &[KeyCode::Char('a')],
        "a",
        "`a`",
        "Attach",
        Cmd::Attach,
        Bar::Never,
        Some("Attach container"),
        "Open an existing container file"
    ),
    item!(&[], "", "", "Edit", Cmd::Edit, Bar::Never, Some("Edit"), ""),
    item!(
        &[KeyCode::Char('y')],
        "y",
        "`y`",
        "Copy",
        Cmd::Copy,
        Bar::Never,
        Some("Copy details"),
        "Copy the details (in the command log, help and about: that view's text)"
    ),
    item!(
        &[KeyCode::Char('r')],
        "r",
        "`r`",
        "Rescan",
        Cmd::Rescan,
        Bar::Always,
        Some("Rescan"),
        "Rescan the drives"
    ),
    item!(
        &[KeyCode::Char('d')],
        "d",
        "`d`",
        "Drives",
        Cmd::Drives,
        Bar::Mac,
        Some("Drives"),
        "Drives on this Mac (macOS only)"
    ),
    item!(
        &[KeyCode::Char('s'), KeyCode::Char('-')],
        "s",
        "`s` `-`",
        "Settings",
        Cmd::Settings,
        Bar::Always,
        Some("Settings"),
        "Settings"
    ),
    item!(
        &[KeyCode::Char('l')],
        "l",
        "`l`",
        "Log",
        Cmd::Log,
        Bar::Never,
        Some("Command log"),
        "Command log: every command the app has run"
    ),
    item!(
        &[KeyCode::Char('h'), KeyCode::Char('?')],
        "h",
        "`h` `?`",
        "Help",
        Cmd::Help,
        Bar::Always,
        Some("Help"),
        "This help"
    ),
    item!(
        &[],
        "",
        "",
        "About",
        Cmd::About,
        Bar::Never,
        Some("About the Dev"),
        ""
    ),
    item!(
        &[KeyCode::Char('.')],
        ".",
        "`.`",
        "Actions",
        Cmd::Actions,
        Bar::Always,
        None,
        "Actions menu: everything you can do here, with its key"
    ),
    item!(
        &[KeyCode::Char('q')],
        "q",
        "`q`",
        "Quit",
        Cmd::Quit,
        Bar::Always,
        None,
        "Quit"
    ),
    item!(
        &[ESC],
        "esc",
        "`esc`",
        "Back",
        Cmd::Close,
        Bar::Never,
        None,
        "Close the details, a menu or a window"
    ),
];

/// With the details panel focused: its two keys come first in the bar.
pub static PANEL: [Item; 2] = [
    item!(&[ESC], "esc", "", "Back", Cmd::Close, Bar::Always, None, ""),
    item!(
        &[SPACE, ENTER],
        "space",
        "",
        "Select",
        Cmd::Select,
        Bar::Always,
        None,
        ""
    ),
];

pub static DRIVES: [Item; 1] = [item!(
    &[ESC, KeyCode::Char('d'), KeyCode::Char('q')],
    "esc",
    "",
    "Close",
    Cmd::Close,
    Bar::Always,
    None,
    ""
)];

pub static LOG: [Item; 2] = [
    item!(
        &[ESC, KeyCode::Char('l'), KeyCode::Char('q')],
        "esc",
        "",
        "Close",
        Cmd::Close,
        Bar::Always,
        None,
        ""
    ),
    item!(
        &[KeyCode::Char('y')],
        "y",
        "",
        "Copy",
        Cmd::Copy,
        Bar::Always,
        None,
        ""
    ),
];

pub static HELP: [Item; 2] = [
    item!(
        &[
            ESC,
            KeyCode::Char('q'),
            KeyCode::Char('h'),
            KeyCode::Char('?')
        ],
        "esc",
        "",
        "Close",
        Cmd::Close,
        Bar::Always,
        None,
        ""
    ),
    item!(
        &[KeyCode::Char('y')],
        "y",
        "",
        "Copy",
        Cmd::Copy,
        Bar::Always,
        None,
        ""
    ),
];

pub static ABOUT: [Item; 2] = [
    item!(
        &[ESC, KeyCode::Char('q'), ENTER, SPACE],
        "esc",
        "",
        "Close",
        Cmd::Close,
        Bar::Always,
        None,
        ""
    ),
    item!(
        &[KeyCode::Char('y')],
        "y",
        "",
        "Copy",
        Cmd::Copy,
        Bar::Always,
        None,
        ""
    ),
];

/// A form: its own keys are typing, so the bar only names the moves.
pub static FORM: [Item; 3] = [
    item!(
        &[ESC],
        "esc",
        "",
        "Cancel",
        Cmd::Cancel,
        Bar::Always,
        None,
        ""
    ),
    item!(
        &[KeyCode::Tab],
        "tab",
        "",
        "Next",
        Cmd::Next,
        Bar::Always,
        None,
        ""
    ),
    item!(&[ENTER], "⏎", "", "OK", Cmd::Submit, Bar::Always, None, ""),
];

/// A running or finished task.
pub static TASK: [Item; 3] = [
    item!(
        &[ESC],
        "esc",
        "",
        "Close",
        Cmd::Close,
        Bar::Always,
        None,
        ""
    ),
    item!(
        &[KeyCode::Char('y')],
        "y",
        "",
        "Copy log",
        Cmd::Copy,
        Bar::Always,
        None,
        ""
    ),
    item!(
        &[KeyCode::Char('c')],
        "c",
        "",
        "Cancel",
        Cmd::Cancel,
        Bar::Always,
        None,
        ""
    ),
];

/// The settings screen (full view): typing goes to the focused box.
pub static SETTINGS: [Item; 3] = [
    item!(&[ESC], "esc", "", "Back", Cmd::Close, Bar::Always, None, ""),
    Item {
        keys: &[KeyCode::Char('s')],
        shown: "ctrl+s",
        ctrl: true,
        all: "",
        label: "Save",
        cmd: Cmd::Save,
        bar: Bar::Always,
        menu: None,
        help: "",
    },
    item!(
        &[KeyCode::Tab],
        "tab",
        "",
        "Next",
        Cmd::Next,
        Bar::Always,
        None,
        ""
    ),
];

pub static MENU: [Item; 2] = [
    item!(
        &[ESC, KeyCode::Char('.')],
        "esc",
        "",
        "Close",
        Cmd::Close,
        Bar::Always,
        None,
        ""
    ),
    item!(
        &[ENTER],
        "⏎",
        "",
        "Select",
        Cmd::Select,
        Bar::Always,
        None,
        ""
    ),
];

/// The item a key triggers in a table.
pub fn lookup(table: &'static [Item], code: KeyCode) -> Option<&'static Item> {
    table.iter().find(|i| i.keys.contains(&code))
}

fn shows(item: &Item, mac: bool) -> bool {
    match item.bar {
        Bar::Always => true,
        Bar::Mac => mac,
        Bar::Never => false,
    }
}

/// One key bar entry: the key to simulate on a click, what is shown, and the label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub code: KeyCode,
    pub ctrl: bool,
    pub key: String,
    pub label: String,
}

/// The entries of a table's bar. The main table's bar is what a drive's view offers; with the panel focused its
/// own two keys come first.
pub fn bar_entries(tables: &[&'static [Item]], mac: bool) -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::new();
    for table in tables {
        for i in table.iter().filter(|i| shows(i, mac)) {
            if i.keys.is_empty() || out.iter().any(|e| e.key == i.shown) {
                continue;
            }
            out.push(Entry {
                code: i.keys[0],
                ctrl: i.ctrl,
                key: i.shown.to_string(),
                label: i.label.to_string(),
            });
        }
    }
    out
}

/// The items of the actions menu, for the drive (if any) the cursor is on.
pub fn menu_items(mac: bool, has_drive: bool) -> Vec<&'static Item> {
    MAIN.iter()
        .filter(|i| i.menu.is_some())
        .filter(|i| mac || i.cmd != Cmd::Drives)
        .filter(|i| has_drive || !is_drive_action(i.cmd))
        .collect()
}

fn is_drive_action(cmd: Cmd) -> bool {
    matches!(
        cmd,
        Cmd::Details
            | Cmd::Mount
            | Cmd::Unmount
            | Cmd::Encrypt
            | Cmd::Container
            | Cmd::Format
            | Cmd::Wipe
            | Cmd::Attach
            | Cmd::Edit
            | Cmd::Copy
    )
}

/// The keys table of the help text, as markdown. The `/` key is reserved and unbound, so it is not listed.
pub fn help_table() -> String {
    let mut out = String::from("| Key | What it does |\n|---|---|\n");
    for i in MAIN.iter().filter(|i| !i.help.is_empty()) {
        out.push_str(&format!("| {} | {} |\n", i.all, i.help));
    }
    out
}

/// A key bar laid out over as many lines as the width needs, in equal columns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BarCell {
    pub entry: usize,
    pub width: usize,
}

pub const BAR_MAX_LINES: usize = 4;

/// The Python layout: the cell is the longest `key label` plus two; as many per line as fit; the cells then stretch
/// to the full width. At most four lines are shown.
pub fn bar_layout(entries: &[Entry], width: usize) -> Vec<Vec<BarCell>> {
    if entries.is_empty() {
        return Vec::new();
    }
    let width = width.max(20);
    let len = |e: &Entry| e.key.chars().count() + 1 + e.label.chars().count();
    let cell = entries.iter().map(len).max().unwrap_or(0) + 2;
    let per = ((width + 1) / (cell + 1)).clamp(1, entries.len());
    let cell = (width - (per - 1)) / per;
    entries
        .chunks(per)
        .take(BAR_MAX_LINES)
        .enumerate()
        .map(|(row, chunk)| {
            chunk
                .iter()
                .enumerate()
                .map(|(i, _)| BarCell {
                    entry: row * per + i,
                    width: cell,
                })
                .collect()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    mod main_table {
        use super::*;

        #[test]
        fn every_key_means_one_thing() {
            // Arrange
            let mut seen: Vec<(KeyCode, Cmd)> = Vec::new();
            // Act
            for i in MAIN.iter() {
                for k in i.keys {
                    seen.push((*k, i.cmd));
                }
            }
            // Assert
            for (k, c) in &seen {
                assert!(
                    seen.iter().filter(|(k2, c2)| k2 == k && c2 != c).count() == 0,
                    "{k:?} is bound twice"
                );
            }
        }
    }

    mod bar_layout {
        use super::*;

        fn entries(n: usize) -> Vec<Entry> {
            (0..n)
                .map(|i| Entry {
                    code: KeyCode::Char('x'),
                    ctrl: false,
                    key: "k".into(),
                    label: format!("Label{i}"),
                })
                .collect()
        }

        #[test]
        fn wide_bar_is_one_line() {
            assert_eq!(bar_layout(&entries(5), 200).len(), 1);
        }

        #[test]
        fn narrow_bar_wraps_and_stops_at_four_lines() {
            let lines = bar_layout(&entries(20), 30);
            assert_eq!(lines.len(), BAR_MAX_LINES);
        }
    }
}
