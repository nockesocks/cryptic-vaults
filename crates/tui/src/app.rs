//! The app state and what each key, click and finished job does to it. Drawing is `ui`; nothing here blocks:
//! every slow call goes through `jobs`.

use std::cell::Cell;
use std::sync::Arc;
use std::time::Instant;

use cryptic_vaults_core::mac::MacDrive;

use cryptic_vaults_core::device::Dev;
use cryptic_vaults_core::settings::Settings;
use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::Rect;

use crate::clip::Clipboard;
use crate::form::{Form, Outcome, Slot};
use crate::jobs::{JobResult, Jobs};
use crate::keys::{self, Cmd, Item};
use crate::links::{Links, NoLinks};
use crate::mac_link::{MacEvent, MacHandle};
use crate::mac_panel::{MacControl, MacPanel, PanelEffect};
use crate::panel::Details;
use crate::quit_close::{self, After, Next};
use crate::screens::drives::{DrivesHit, DrivesView, Outcome as DrivesOutcome};
use crate::screens::settings::{Action, Control, SettingsView};
use crate::screens::{about, help};
use crate::source::{HostInfo, Listing, RowModel, Source, Stats, TaskJob, Tone};
use crate::task::TaskView;
use crate::theme::Theme;
use crate::toast::{self, Severity, Toasts};
use zeroize::Zeroizing;

pub const READONLY_MESSAGE: &str = "read-only mode (not root) — browsing only";
pub const NEEDS_ROOT: &str = "needs root — start cryptic-vaults without --no-sudo";
pub const NO_DRIVE: &str = "no drive selected";
pub const DRIVES_NOT_MAC: &str = "the drives pane is for Cryptic Vaults on macOS";
pub const NOTHING_RAN: &str = "nothing has run yet";
pub const OPEN_DETAILS_FIRST: &str = "open the details first (space)";
/// Rows a wheel notch moves.
const WHEEL_ROWS: isize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Table,
    /// The details panel's `← back` button.
    Back,
    /// The details panel's `:: edit ::` button.
    Edit,
}

/// A scrolling view; `ui` clamps the offset to the content and records the page height.
#[derive(Debug, Default)]
pub struct Scroll {
    pub offset: Cell<usize>,
    pub page: Cell<usize>,
}

impl Scroll {
    pub fn at_end() -> Scroll {
        let s = Scroll::default();
        s.offset.set(usize::MAX / 2);
        s
    }

    pub fn by(&self, delta: isize) {
        self.offset
            .set(self.offset.get().saturating_add_signed(delta));
    }

    /// Handles a scrolling key; false when the key is not one.
    pub fn key(&self, code: KeyCode) -> bool {
        let page = self.page.get().max(1) as isize;
        match code {
            KeyCode::Up => self.by(-1),
            KeyCode::Down => self.by(1),
            KeyCode::PageUp => self.by(-page),
            KeyCode::PageDown => self.by(page),
            KeyCode::Home => self.offset.set(0),
            KeyCode::End => self.offset.set(usize::MAX / 2),
            _ => return false,
        }
        true
    }
}

#[derive(Debug)]
pub struct Menu {
    pub items: Vec<&'static Item>,
    pub cursor: usize,
    /// Where it opened (a right-click); `None` centres it.
    pub at: Option<(u16, u16)>,
}

#[derive(Debug)]
pub enum Mode {
    Main,
    Menu(Menu),
    Log(Scroll),
    Help(Scroll),
    About(Scroll),
    Form(Box<Form>),
    Task(Box<TaskView>),
    Settings(Box<SettingsView>),
    /// The drives plugged into the Mac (macOS only).
    Drives(Box<DrivesView>),
}

/// What a recorded screen rectangle answers to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    Row(usize),
    ListArea,
    PanelArea,
    Bar(KeyCode),
    PanelBack,
    PanelEdit,
    Toast(u64),
    MenuItem(usize),
    Gear,
    CopyLog,
    CloseModal,
    ModalArea,
    /// A form's field, by slot.
    FormSlot(Slot),
    /// A control on the settings screen, by index.
    Setting(usize),
    TaskCancel,
    /// A key bar entry that is a control-key chord.
    BarCtrl(KeyCode),
    /// A row, switch or button of the Drives screen.
    Drives(DrivesHit),
    /// A control in the details panel's Mac rows.
    MacCtl(MacControl),
}

#[derive(Debug, Clone)]
pub struct LogLine {
    pub text: String,
    pub tone: Tone,
}

pub struct App {
    pub source: Arc<dyn Source>,
    pub settings: Settings,
    pub readonly: bool,
    pub mac: bool,
    pub rows: Vec<RowModel>,
    pub stats: Stats,
    snapshot: String,
    pub cursor: usize,
    pub panel_open: bool,
    pub focus: Focus,
    pub mode: Mode,
    pub details: Details,
    pub toasts: Toasts,
    pub log: Vec<LogLine>,
    pub jobs: Jobs,
    pub clip: Box<dyn Clipboard>,
    pub hits: Vec<(Rect, Hit)>,
    pub quit: bool,
    /// The device trees of the listing on screen (the actions read the drives' facts here).
    pub roots: Vec<Dev>,
    pub host: HostInfo,
    pub links: Box<dyn Links>,
    /// The theme and transparency being tried on the settings screen, not yet saved.
    pub preview: Option<(String, bool)>,
    /// A view waiting under another (the settings under their help).
    pub parked: Option<Mode>,
    pub next_task: u64,
    pub panel_scroll: Cell<usize>,
    pub table_offset: Cell<usize>,
    pub view_rows: Cell<usize>,
    /// The Mac wrapper link (macOS only; `main` starts it).
    pub mac_link: Option<MacHandle>,
    /// The details panel's Mac rows for the device shown.
    pub mac_panel: Option<MacPanel>,
    /// The quit check is running (a second quit key waits for it).
    pub(crate) quit_checking: bool,
    /// The id of the close-before-quit task.
    quit_task: Option<u64>,
    /// The close-before-quit task succeeded: leave when its screen closes.
    pub(crate) exit_on_close: bool,
    /// A quit was answered while a task was running: asked again when the task's screen closes.
    pub(crate) quit_after_task: bool,
    since_rescan: u64,
    last_rescan_error: Option<String>,
}

impl App {
    pub fn new(
        source: Arc<dyn Source>,
        settings: Settings,
        readonly: bool,
        mac: bool,
        clip: Box<dyn Clipboard>,
    ) -> App {
        let host = source.host();
        App {
            roots: Vec::new(),
            host,
            links: Box::new(NoLinks),
            preview: None,
            parked: None,
            next_task: 0,
            source,
            settings,
            readonly,
            mac,
            rows: Vec::new(),
            stats: Stats::default(),
            snapshot: String::new(),
            cursor: 0,
            panel_open: false,
            focus: Focus::Table,
            mode: Mode::Main,
            details: Details::None,
            toasts: Toasts::default(),
            log: Vec::new(),
            jobs: Jobs::default(),
            clip,
            hits: Vec::new(),
            quit: false,
            panel_scroll: Cell::new(0),
            table_offset: Cell::new(0),
            view_rows: Cell::new(10),
            mac_link: None,
            mac_panel: None,
            quit_checking: false,
            quit_task: None,
            exit_on_close: false,
            quit_after_task: false,
            since_rescan: 0,
            last_rescan_error: None,
        }
    }

    /// What `main` does once the terminal is up (the Python `on_mount`).
    pub fn start(&mut self) {
        if self.readonly {
            self.notify(READONLY_MESSAGE, Severity::Warning, toast::READONLY_TIMEOUT);
        }
        self.rescan(true);
    }

    /// The links the settings screen opens (the real ones, or a fake in tests).
    pub fn with_links(mut self, links: Box<dyn Links>) -> App {
        self.links = links;
        self
    }

    /// The wrapper link of a Mac run.
    pub fn with_mac(mut self, handle: MacHandle) -> App {
        self.mac_link = Some(handle);
        self
    }

    pub fn theme(&self) -> Theme {
        match &self.preview {
            Some((name, transparent)) => Theme::by_name(name, *transparent),
            None => Theme::by_name(&self.settings.theme, self.settings.transparent),
        }
    }

    pub fn current(&self) -> Option<&RowModel> {
        self.rows.get(self.cursor)
    }

    // ───────────── messages and log ─────────────

    /// A toast; every toast is also kept in the command log.
    pub fn notify(&mut self, message: &str, severity: Severity, timeout: std::time::Duration) {
        self.toasts.push(message, severity, timeout);
        let tone = match severity {
            Severity::Error => Tone::Red,
            Severity::Warning => Tone::Yellow,
            Severity::Information => Tone::Subtext0,
        };
        self.log_line(message, tone);
    }

    pub fn info(&mut self, message: &str) {
        self.notify(message, Severity::Information, toast::DEFAULT_TIMEOUT);
    }

    pub fn log_line(&mut self, text: &str, tone: Tone) {
        self.log.push(LogLine {
            text: text.to_string(),
            tone,
        });
    }

    fn copy_text(&mut self, text: &str) {
        self.clip.copy(text);
        self.notify(
            "copied the message",
            Severity::Information,
            toast::COPIED_TIMEOUT,
        );
    }

    fn copy_lines(&mut self, text: &str) {
        self.clip.copy(text);
        let sent = crate::clip::capped(text);
        let n = sent.lines().count();
        let cut = if sent.len() < text.len() {
            " (cut: too long for the clipboard)"
        } else {
            ""
        };
        self.notify(
            &format!("copied {n} lines{cut}"),
            Severity::Information,
            toast::COPIED_TIMEOUT,
        );
    }

    // ───────────── jobs ─────────────

    /// Asks for a rescan on a job thread; the result is applied by `pump`.
    pub fn rescan(&mut self, force: bool) {
        self.since_rescan = 0;
        self.jobs
            .rescan(&self.source, self.settings.show_loops, force);
    }

    fn request_details(&mut self) {
        let Some(path) = self.current().map(|r| r.path.clone()) else {
            self.details = Details::None;
            return;
        };
        let drives: Vec<MacDrive> = self
            .mac_link
            .as_ref()
            .map(|h| h.drives().to_vec())
            .unwrap_or_default();
        self.jobs.details(&self.source, &path, drives);
        self.mac_panel = None;
        self.details = Details::Loading(path);
        self.panel_scroll.set(0);
    }

    /// Applies finished jobs. Called every loop pass.
    pub fn pump(&mut self) {
        self.pump_mac();
        self.pump_task_events();
        for done in self.jobs.poll() {
            match done {
                JobResult::Task { id, result } => {
                    let after = (self.quit_task == Some(id)).then(|| quit_close::after(&result));
                    let fresh = match &mut self.mode {
                        Mode::Task(view) if view.id == id => {
                            Some((view.finish(result, Instant::now()), view.wrong_pw))
                        }
                        _ => None,
                    };
                    if let Some(after) = after {
                        self.quit_task = None;
                        match after {
                            After::Exit => self.exit_on_close = true,
                            After::Rescan => self.rescan(true),
                        }
                    }
                    if let Some((lines, wrong_pw)) = fresh {
                        self.log.extend(lines);
                        // A wrong passphrase goes straight back to the form, without waiting for Close.
                        if wrong_pw {
                            self.close_task();
                        }
                    }
                }
                JobResult::Saved { result } => self.settings_saved(result),
                JobResult::Free { mnt, bytes } => self.free_space_known(&mnt, bytes),
                JobResult::Rescan {
                    force,
                    result: Ok(listing),
                } => {
                    self.last_rescan_error = None;
                    self.apply_listing(listing, force);
                }
                JobResult::Rescan { result: Err(e), .. } => {
                    // The same failure on every timer pass is shown once.
                    if self.last_rescan_error.as_deref() != Some(&e) {
                        self.notify(
                            &format!("lsblk failed: {e}"),
                            Severity::Error,
                            toast::DEFAULT_TIMEOUT,
                        );
                    }
                    self.last_rescan_error = Some(e);
                }
                JobResult::QuitCheck { result } => self.quit_checked(result),
                JobResult::Details {
                    gen,
                    path,
                    result,
                    facts,
                } => {
                    let current = self.current().is_some_and(|r| r.path == path);
                    if gen != self.jobs.details_gen() || !self.panel_open || !current {
                        continue;
                    }
                    let panel = MacPanel::new(facts);
                    self.mac_panel = (self.mac && panel.height() > 0).then_some(panel);
                    self.details = match result {
                        Ok(sections) => Details::Ready { path, sections },
                        Err(error) => Details::Failed { path, error },
                    };
                }
            }
        }
        // A finished task that closes itself does so only if its screen is still the one in front.
        if matches!(&self.mode, Mode::Task(v) if v.auto_close_due(Instant::now())) {
            self.close_task();
        }
    }

    /// What the wrapper link reported: toasts, a new drive list, a drive handed back.
    fn pump_mac(&mut self) {
        let drives_open = matches!(self.mode, Mode::Drives(_));
        let Some(link) = self.mac_link.as_mut() else {
            return;
        };
        for event in link.pump(Instant::now(), drives_open) {
            match event {
                MacEvent::Toast {
                    text,
                    severity,
                    timeout,
                } => self.notify(&text, severity, timeout),
                MacEvent::Drives(list) => {
                    if let Mode::Drives(view) = &mut self.mode {
                        view.sync(&list);
                    }
                }
                MacEvent::Released { .. } => self.close_panel(),
            }
        }
    }

    /// The answer to "is anything left open?" on a Mac quit.
    fn quit_checked(&mut self, result: Result<Next, String>) {
        self.quit_checking = false;
        // The answer must never replace or end a running task: it waits for the task's screen to close.
        if result.is_ok() && matches!(&self.mode, Mode::Task(v) if !v.done) {
            self.quit_after_task = true;
            return self.warn(crate::actions::QUIT_AFTER_TASK);
        }
        match result {
            Ok(Next::Exit) => self.quit = true,
            Ok(Next::Close) => {
                self.start_task(quit_close::TITLE, TaskJob::QuitClose, true, None);
                self.quit_task = Some(self.next_task);
            }
            Err(e) => self.error(&e),
        }
    }

    /// What the running task has said so far goes on its screen and into the command log.
    fn pump_task_events(&mut self) {
        let fresh = match &mut self.mode {
            Mode::Task(view) => view.drain(),
            _ => return,
        };
        self.log.extend(fresh);
    }

    /// Shows a listing, unless it is the one already shown and not forced. The cursor stays on its device.
    pub fn apply_listing(&mut self, listing: Listing, force: bool) {
        if listing.snapshot == self.snapshot && !force {
            return;
        }
        let keep = self.current().map(|r| r.path.clone());
        self.snapshot = listing.snapshot;
        self.stats = listing.stats;
        self.rows = listing.rows;
        self.roots = listing.roots;
        self.cursor = keep
            .and_then(|p| self.rows.iter().position(|r| r.path == p))
            .unwrap_or(self.cursor)
            .min(self.rows.len().saturating_sub(1));
        if self.panel_open {
            if self.rows.is_empty() {
                self.close_panel();
            } else {
                self.request_details();
            }
        }
    }

    /// The 1 s tick: toasts expire, the rescan timer runs.
    pub fn tick(&mut self) {
        self.toasts.expire(Instant::now());
        self.since_rescan += 1;
        let every = self.settings.rescan_seconds;
        if every > 0 && self.since_rescan >= every {
            self.since_rescan = 0;
            // A rescan while a window is open waits for it to close.
            if matches!(self.mode, Mode::Main) {
                self.rescan(false);
            }
        }
    }

    // ───────────── cursor and panel ─────────────

    fn move_cursor(&mut self, to: usize) {
        let to = to.min(self.rows.len().saturating_sub(1));
        if to != self.cursor {
            self.cursor = to;
            if self.panel_open {
                self.request_details();
            }
        }
    }

    fn step(&mut self, delta: isize) {
        self.move_cursor(self.cursor.saturating_add_signed(delta));
    }

    pub fn open_panel(&mut self) {
        if self.current().is_none() {
            return;
        }
        self.panel_open = true;
        self.focus = Focus::Back;
        self.request_details();
    }

    pub fn close_panel(&mut self) {
        self.panel_open = false;
        self.focus = Focus::Table;
        self.details = Details::None;
        self.mac_panel = None;
    }

    fn toggle_panel(&mut self) {
        if self.panel_open {
            self.close_panel();
        } else {
            self.open_panel();
        }
    }

    fn open_menu(&mut self, at: Option<(u16, u16)>) {
        let items = keys::menu_items(self.mac, self.current().is_some());
        self.mode = Mode::Menu(Menu {
            items,
            cursor: 0,
            at,
        });
    }

    // ───────────── keys ─────────────

    /// The tables whose keys the bar shows now.
    pub fn bar_tables(&self) -> Vec<&'static [Item]> {
        match &self.mode {
            Mode::Main if self.focus == Focus::Table => vec![&keys::MAIN],
            Mode::Main => vec![&keys::PANEL, &keys::MAIN],
            Mode::Menu(_) => vec![&keys::MENU],
            Mode::Log(_) => vec![&keys::LOG],
            Mode::Help(_) => vec![&keys::HELP],
            Mode::About(_) => vec![&keys::ABOUT],
            Mode::Form(_) => vec![&keys::FORM],
            Mode::Task(_) => vec![&keys::TASK],
            Mode::Settings(_) => vec![&keys::SETTINGS],
            Mode::Drives(_) => vec![&keys::DRIVES],
        }
    }

    pub fn key(&mut self, k: KeyEvent) {
        if k.kind != KeyEventKind::Press {
            return;
        }
        if k.modifiers.contains(KeyModifiers::CONTROL) {
            match k.code {
                KeyCode::Char('c' | 'q') => self.run(Cmd::Quit),
                KeyCode::Char('s') if matches!(self.mode, Mode::Settings(_)) => {
                    self.settings_action(Action::Save)
                }
                _ => {}
            }
            return;
        }
        // Alt, Super and Meta chords belong to the terminal and the system, not to the app's letter keys.
        if k.modifiers
            .intersects(KeyModifiers::ALT | KeyModifiers::SUPER | KeyModifiers::META)
        {
            return;
        }
        match &self.mode {
            Mode::Main => self.main_key(k.code),
            Mode::Menu(_) => self.menu_key(k.code),
            Mode::Log(_) => self.view_key(&keys::LOG, k.code),
            Mode::Help(_) => self.view_key(&keys::HELP, k.code),
            Mode::About(_) => self.view_key(&keys::ABOUT, k.code),
            Mode::Form(_) => self.form_key(k),
            Mode::Task(_) => self.task_key(k.code),
            Mode::Settings(_) => self.settings_key(k),
            Mode::Drives(_) => self.drives_key(k),
        }
    }

    fn form_key(&mut self, k: KeyEvent) {
        let outcome = match &mut self.mode {
            Mode::Form(form) => form.key(k),
            _ => return,
        };
        self.form_outcome(outcome);
    }

    fn drives_key(&mut self, k: KeyEvent) {
        let outcome = match (&mut self.mode, &self.mac_link) {
            (Mode::Drives(view), Some(link)) => view.key(k, link),
            _ => return,
        };
        self.drives_outcome(outcome);
    }

    fn drives_outcome(&mut self, outcome: DrivesOutcome) {
        if outcome == DrivesOutcome::Close {
            self.mode = Mode::Main;
            self.rescan(true);
        }
    }

    fn open_drives(&mut self) {
        match &self.mac_link {
            Some(link) => {
                self.mode = Mode::Drives(Box::new(DrivesView::new(link.drives().to_vec())));
            }
            None => self.info(DRIVES_NOT_MAC),
        }
    }

    fn settings_key(&mut self, k: KeyEvent) {
        let action = match &mut self.mode {
            Mode::Settings(view) => view.key(k),
            _ => return,
        };
        self.settings_action(action);
    }

    /// The task screen's keys: Close once it is done, Cancel while it runs, Copy, and scrolling the log.
    fn task_key(&mut self, code: KeyCode) {
        if let Mode::Task(view) = &self.mode {
            match code {
                KeyCode::Up | KeyCode::PageUp | KeyCode::Home => view.follow.set(false),
                KeyCode::End => view.follow.set(true),
                _ => {}
            }
            if view.scroll.key(code) {
                return;
            }
        }
        if let Some(item) = keys::lookup(&keys::TASK, code) {
            self.run(item.cmd);
        }
    }

    /// A paste event's text: taken into a wiping buffer at once and wiped when it has been inserted.
    pub fn paste_event(&mut self, text: String) {
        let text = Zeroizing::new(text);
        self.paste(&text);
    }

    /// Pasted text goes into the focused box of a form or of the settings.
    pub fn paste(&mut self, text: &str) {
        match &mut self.mode {
            Mode::Form(form) => form.paste(text),
            Mode::Settings(view) => view.paste(text),
            _ => {}
        }
    }

    fn main_key(&mut self, code: KeyCode) {
        let last = self.rows.len().saturating_sub(1);
        let page = self.view_rows.get().max(1) as isize;
        if self.focus == Focus::Table {
            match code {
                KeyCode::Up => return self.step(-1),
                KeyCode::Down => return self.step(1),
                KeyCode::PageUp => return self.step(-page),
                KeyCode::PageDown => return self.step(page),
                KeyCode::Home => return self.move_cursor(0),
                KeyCode::End => return self.move_cursor(last),
                _ => {}
            }
        } else {
            // The panel has the keys: up and down pick its buttons, the rest of the app's keys still work.
            match code {
                KeyCode::Up => {
                    self.focus = Focus::Back;
                    return self.panel_scroll.set(0);
                }
                KeyCode::Down => {
                    self.focus = Focus::Edit;
                    return self.panel_scroll.set(usize::MAX / 2);
                }
                KeyCode::PageUp => {
                    return self
                        .panel_scroll
                        .set(self.panel_scroll.get().saturating_sub(page as usize))
                }
                KeyCode::PageDown => {
                    return self
                        .panel_scroll
                        .set(self.panel_scroll.get().saturating_add(page as usize))
                }
                KeyCode::Home => return self.panel_scroll.set(0),
                KeyCode::End => return self.panel_scroll.set(usize::MAX / 2),
                _ => {}
            }
            if let Some(item) = keys::lookup(&keys::PANEL, code) {
                return self.run(item.cmd);
            }
        }
        if let Some(item) = keys::lookup(&keys::MAIN, code) {
            self.run(item.cmd);
        }
    }

    fn menu_key(&mut self, code: KeyCode) {
        let Mode::Menu(menu) = &mut self.mode else {
            return;
        };
        let n = menu.items.len();
        match code {
            KeyCode::Esc | KeyCode::Char('.') => self.mode = Mode::Main,
            KeyCode::Up => menu.cursor = (menu.cursor + n.saturating_sub(1)) % n.max(1),
            KeyCode::Down => menu.cursor = (menu.cursor + 1) % n.max(1),
            KeyCode::Home => menu.cursor = 0,
            KeyCode::End => menu.cursor = n.saturating_sub(1),
            KeyCode::Enter => {
                if let Some(item) = menu.items.get(menu.cursor).copied() {
                    self.pick(item.cmd);
                }
            }
            code => {
                if let Some(item) = menu.items.iter().find(|i| i.keys.contains(&code)).copied() {
                    self.pick(item.cmd);
                }
            }
        }
    }

    /// Leaves the menu and does the item's action.
    fn pick(&mut self, cmd: Cmd) {
        self.mode = Mode::Main;
        self.run(cmd);
    }

    fn view_key(&mut self, table: &'static [Item], code: KeyCode) {
        let scrolled = match &self.mode {
            Mode::Log(s) | Mode::Help(s) | Mode::About(s) => s.key(code),
            _ => false,
        };
        if scrolled {
            return;
        }
        if let Some(item) = keys::lookup(table, code) {
            self.run(item.cmd);
        }
    }

    // ───────────── actions ─────────────

    pub fn run(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Details => self.toggle_panel(),
            Cmd::Mount
            | Cmd::Unmount
            | Cmd::Encrypt
            | Cmd::Container
            | Cmd::Format
            | Cmd::Wipe
            | Cmd::Attach
            | Cmd::Edit => self.drive_action(cmd),
            Cmd::Rescan => {
                self.rescan(true);
                self.notify(
                    "drives rescanned",
                    Severity::Information,
                    toast::RESCAN_TIMEOUT,
                );
            }
            Cmd::Drives if !self.mac => self.info(DRIVES_NOT_MAC),
            Cmd::Drives => self.open_drives(),
            // The gear and the key toggle: on the settings screen they go back.
            Cmd::Settings if matches!(self.mode, Mode::Settings(_)) => {
                self.settings_action(Action::Back)
            }
            Cmd::Settings => self.open_settings(),
            Cmd::Log => self.mode = Mode::Log(Scroll::at_end()),
            Cmd::Help => self.mode = Mode::Help(Scroll::default()),
            Cmd::About => self.mode = Mode::About(Scroll::default()),
            Cmd::Quit => self.quit_requested(),
            Cmd::Actions => self.open_menu(None),
            Cmd::Close => match &self.mode {
                Mode::Main => self.close_panel(),
                // A task closes only once it is done.
                Mode::Task(view) if !view.done => {}
                Mode::Task(_) => self.close_task(),
                Mode::Settings(_) => self.settings_action(Action::Back),
                Mode::Drives(_) => self.drives_outcome(DrivesOutcome::Close),
                Mode::Form(_) => self.form_outcome(Outcome::Cancel),
                // A view opened over the settings gives them back.
                _ => self.mode = self.parked.take().unwrap_or(Mode::Main),
            },
            Cmd::Cancel => match &mut self.mode {
                Mode::Task(view) => view.request_cancel(),
                Mode::Form(_) => self.form_outcome(Outcome::Cancel),
                _ => {}
            },
            Cmd::Save => self.settings_action(Action::Save),
            Cmd::Next | Cmd::Submit => {}
            Cmd::Select => match self.focus {
                Focus::Edit => self.run(Cmd::Edit),
                _ => self.close_panel(),
            },
            Cmd::Copy => self.copy_view(),
        }
    }

    /// `y`: copies the text of the view in front.
    fn copy_view(&mut self) {
        let text = match &self.mode {
            Mode::Log(_) => self.log_text(),
            Mode::Help(_) => help::text(),
            Mode::About(_) => about::text(),
            Mode::Task(view) => view.copy_text(),
            _ if self.details.is_ready() => self.details.plain(),
            _ => return self.info(OPEN_DETAILS_FIRST),
        };
        self.copy_lines(&text);
    }

    pub fn log_text(&self) -> String {
        if self.log.is_empty() {
            return NOTHING_RAN.to_string();
        }
        self.log
            .iter()
            .map(|l| l.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    // ───────────── mouse ─────────────

    fn hit_at(&self, col: u16, row: u16) -> Option<Hit> {
        self.hits
            .iter()
            .rev()
            .find(|(r, _)| col >= r.x && col < r.x + r.width && row >= r.y && row < r.y + r.height)
            .map(|(_, h)| *h)
    }

    pub fn mouse(&mut self, m: MouseEvent) {
        let hit = self.hit_at(m.column, m.row);
        match m.kind {
            MouseEventKind::Down(MouseButton::Left) => self.click(hit),
            MouseEventKind::Down(MouseButton::Right) => self.right_click(hit, m.column, m.row),
            MouseEventKind::ScrollUp => self.wheel(hit, -1),
            MouseEventKind::ScrollDown => self.wheel(hit, 1),
            _ => {}
        }
    }

    fn click(&mut self, hit: Option<Hit>) {
        if let Some(Hit::Toast(id)) = hit {
            if let Some(t) = self.toasts.take(id) {
                self.copy_text(&t.copy_text());
            }
            return;
        }
        if let Mode::Menu(_) = self.mode {
            match hit {
                Some(Hit::MenuItem(i)) => {
                    let cmd = match &self.mode {
                        Mode::Menu(m) => m.items.get(i).map(|it| it.cmd),
                        _ => None,
                    };
                    if let Some(cmd) = cmd {
                        self.pick(cmd);
                    }
                }
                _ => self.mode = Mode::Main,
            }
            return;
        }
        if self.window_click(hit) {
            return;
        }
        match hit {
            Some(Hit::Bar(code)) => self.key(KeyEvent::new(code, KeyModifiers::NONE)),
            Some(Hit::BarCtrl(code)) => self.key(KeyEvent::new(code, KeyModifiers::CONTROL)),
            Some(Hit::Gear) => self.run(Cmd::Settings),
            Some(Hit::CopyLog) => self.run(Cmd::Copy),
            Some(Hit::CloseModal) => self.run(Cmd::Close),
            Some(Hit::Row(i)) if matches!(self.mode, Mode::Main) => {
                if i == self.cursor {
                    self.toggle_panel();
                } else {
                    self.focus = Focus::Table;
                    self.move_cursor(i);
                }
            }
            Some(Hit::PanelBack) if matches!(self.mode, Mode::Main) => self.close_panel(),
            Some(Hit::PanelEdit) if matches!(self.mode, Mode::Main) => self.run(Cmd::Edit),
            Some(Hit::MacCtl(c)) if matches!(self.mode, Mode::Main) => self.press_mac(c),
            _ => {}
        }
    }

    fn press_mac(&mut self, control: MacControl) {
        let effect = match (&mut self.mac_panel, &self.mac_link) {
            (Some(panel), Some(link)) => panel.press(control, link),
            _ => return,
        };
        if let PanelEffect::Warn(text) = effect {
            self.warn(&text);
        }
    }

    /// A click on something a form, the task screen or the settings screen drew; true when it was one.
    fn window_click(&mut self, hit: Option<Hit>) -> bool {
        match (&mut self.mode, hit) {
            (Mode::Form(form), Some(Hit::FormSlot(slot))) => {
                let outcome = form.click(slot);
                self.form_outcome(outcome);
            }
            (Mode::Task(_), Some(Hit::TaskCancel)) => self.run(Cmd::Cancel),
            (Mode::Drives(view), Some(Hit::Drives(hit))) => {
                let Some(link) = &self.mac_link else {
                    return true;
                };
                let outcome = view.click(hit, link);
                self.drives_outcome(outcome);
            }
            (Mode::Settings(view), Some(Hit::Setting(i))) => {
                let control: Option<Control> = view.controls.get(i).copied();
                if let Some(control) = control {
                    let action = view.click(control);
                    self.settings_action(action);
                }
            }
            _ => return false,
        }
        true
    }

    fn right_click(&mut self, hit: Option<Hit>, col: u16, row: u16) {
        if !matches!(self.mode, Mode::Main | Mode::Menu(_)) {
            return;
        }
        if let Some(Hit::Row(i)) = hit {
            self.move_cursor(i);
        }
        self.open_menu(Some((col, row)));
    }

    fn wheel(&mut self, hit: Option<Hit>, dir: isize) {
        match &self.mode {
            Mode::Main => match hit {
                Some(Hit::PanelArea | Hit::PanelBack | Hit::PanelEdit) => {
                    self.panel_scroll.set(
                        self.panel_scroll
                            .get()
                            .saturating_add_signed(dir * WHEEL_ROWS),
                    );
                }
                _ => self.step(dir),
            },
            Mode::Log(s) | Mode::Help(s) | Mode::About(s) => s.by(dir * WHEEL_ROWS),
            Mode::Task(view) => {
                if dir < 0 {
                    view.follow.set(false);
                }
                view.scroll.by(dir * WHEEL_ROWS);
            }
            Mode::Form(form) => form
                .scroll
                .set(form.scroll.get().saturating_add_signed(dir * WHEEL_ROWS)),
            Mode::Settings(view) => view
                .scroll
                .set(view.scroll.get().saturating_add_signed(dir * WHEEL_ROWS)),
            Mode::Menu(_) | Mode::Drives(_) => {}
        }
    }
}
