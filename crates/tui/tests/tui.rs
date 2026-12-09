//! The TUI end to end: key and mouse events drive the app against a fake drive source, and the screens render to a
//! TestBackend. The clipboard is a fake; the real one is never touched, and no drive or user file is read.

use std::sync::Arc;
use std::time::{Duration, Instant};

use cryptic_vaults_core::settings::Settings;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::Terminal;
use tui::app::{App, Focus, Hit, Mode};
use tui::clip::FakeClipboard;
use tui::keys;
use tui::source::{Cell, Listing, RowModel, Section, Source, Stats, Tone};
use tui::toast::Severity;

struct FakeSource {
    listing: Listing,
    delay: Duration,
}

impl Source for FakeSource {
    fn devices(&self, _show_loops: bool) -> Result<Listing, String> {
        std::thread::sleep(self.delay);
        Ok(self.listing.clone())
    }

    fn details(&self, path: &str) -> Result<Vec<Section>, String> {
        Ok(vec![Section {
            title: format!("Device {path}"),
            rows: vec![
                ("Type".into(), "disk".into()),
                ("Label".into(), String::new()),
            ],
        }])
    }
}

fn row(path: &str, depth: usize, branch: &str, name: &str, cells: [(&str, Tone); 7]) -> RowModel {
    let [a, b, c, d, e, f, g] = cells;
    let mk = |(t, tone): (&str, Tone)| Cell::new(t, tone);
    RowModel {
        path: path.into(),
        depth,
        branch: branch.into(),
        cells: [
            Cell::new(name, Tone::Mauve),
            mk(a),
            mk(b),
            mk(c),
            mk(d),
            mk(e),
            mk(f),
        ]
        .map(|c| c)
        .into_iter()
        .chain([mk(g)])
        .take(8)
        .collect::<Vec<_>>()
        .try_into()
        .unwrap(),
    }
}

fn listing() -> Listing {
    let rows = vec![
        row(
            "/dev/sda",
            0,
            "",
            "⛁ sda",
            [
                ("Acme Stick  (usb)", Tone::Subtext1),
                ("14.9 GB", Tone::Text),
                ("partial", Tone::Yellow),
                ("—", Tone::Overlay0),
                ("—", Tone::Overlay0),
                ("—", Tone::Overlay0),
                ("—", Tone::Overlay0),
            ],
        ),
        row(
            "/dev/sda1",
            1,
            "├─ ",
            "sda1",
            [
                ("boot", Tone::Subtext1),
                ("512 MB", Tone::Text),
                ("false", Tone::Overlay1),
                ("—", Tone::Overlay0),
                ("vfat", Tone::Subtext0),
                ("—", Tone::Overlay0),
                ("—", Tone::Overlay0),
            ],
        ),
        row(
            "/dev/sda2",
            1,
            "└─ ",
            "sda2",
            [
                ("", Tone::Subtext1),
                ("14.4 GB", Tone::Text),
                ("true", Tone::GreenBold),
                ("LUKS2", Tone::Mauve),
                ("—", Tone::Subtext0),
                ("● locked", Tone::Peach),
                ("—", Tone::Overlay0),
            ],
        ),
    ];
    Listing {
        rows,
        stats: Stats {
            disks: 1,
            usb: 1,
            partitions: 2,
            encrypted: 1,
            unlocked: 0,
            mounted: 0,
        },
        snapshot: "snap-1".into(),
        roots: Vec::new(),
    }
}

fn rig(delay: Duration, readonly: bool, mac: bool) -> (App, FakeClipboard) {
    let clip = FakeClipboard::default();
    let source = Arc::new(FakeSource {
        listing: listing(),
        delay,
    });
    let app = App::new(
        source,
        Settings::default(),
        readonly,
        mac,
        Box::new(clip.clone()),
    );
    (app, clip)
}

/// An app that has shown the fake listing.
fn loaded() -> (App, FakeClipboard) {
    let (mut app, clip) = rig(Duration::ZERO, false, false);
    app.apply_listing(listing(), true);
    (app, clip)
}

fn draw(app: &mut App, w: u16, h: u16) -> Vec<String> {
    let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
    terminal.draw(|f| app.hits = tui::ui::draw(f, app)).unwrap();
    let buf = terminal.backend().buffer();
    (0..h)
        .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>())
        .collect()
}

fn text(app: &mut App, w: u16, h: u16) -> String {
    draw(app, w, h).join("\n")
}

fn press(app: &mut App, code: KeyCode) {
    app.key(KeyEvent::new(code, KeyModifiers::NONE));
}

fn ch(app: &mut App, c: char) {
    press(app, KeyCode::Char(c));
}

fn mouse(app: &mut App, kind: MouseEventKind, col: u16, row: u16) {
    app.mouse(MouseEvent {
        kind,
        column: col,
        row,
        modifiers: KeyModifiers::NONE,
    });
}

/// Pumps finished jobs until `done` holds (at most 5 s).
fn settle(app: &mut App, done: impl Fn(&App) -> bool) {
    let start = Instant::now();
    while !done(app) && start.elapsed() < Duration::from_secs(5) {
        app.pump();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(done(app), "the job did not finish");
}

fn toast_hit(app: &App) -> ratatui::layout::Rect {
    app.hits
        .iter()
        .find(|(_, h)| matches!(h, Hit::Toast(_)))
        .map(|(r, _)| *r)
        .expect("a toast is drawn")
}

mod table {
    use super::*;

    #[test]
    fn rows_show_tree_branches_and_cells() {
        // Arrange
        let (mut app, _) = loaded();
        // Act
        let screen = text(&mut app, 140, 30);
        // Assert
        assert!(screen.contains("Device"));
        assert!(screen.contains("Mountpoint"));
        assert!(screen.contains("├─ sda1"));
        assert!(screen.contains("└─ sda2"));
        assert!(screen.contains("⛁ sda"));
        assert!(screen.contains("● locked"));
        assert!(screen.contains("LUKS2"));
    }

    #[test]
    fn stats_line_counts_the_listing() {
        let (mut app, _) = loaded();
        let screen = text(&mut app, 140, 30);
        assert!(screen
            .contains("DISKS 1   USB 1   PARTITIONS 2   ENCRYPTED 1   UNLOCKED 0   MOUNTED 0"));
    }

    #[test]
    fn top_bar_has_gear_title_and_version() {
        let (mut app, _) = loaded();
        let top = draw(&mut app, 120, 30).remove(0);
        assert!(
            top.contains('⚙')
                && top.contains("Cryptic Vaults")
                && top.contains(&format!("v{}", tui::VERSION))
        );
    }

    #[test]
    fn cursor_moves_with_arrows_and_stays_in_range() {
        let (mut app, _) = loaded();
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::End);
        press(&mut app, KeyCode::Down);
        assert_eq!(app.cursor, 2);
        press(&mut app, KeyCode::Home);
        assert_eq!(app.cursor, 0);
    }

    #[test]
    fn padlock_fills_the_space_under_a_short_list() {
        let (mut app, _) = loaded();
        assert!(text(&mut app, 140, 45).contains("▄▄██████▄▄▄"));
    }
}

mod listing {
    use super::*;

    #[test]
    fn unchanged_snapshot_is_not_applied_unless_forced() {
        // Arrange
        let (mut app, _) = loaded();
        press(&mut app, KeyCode::Down);
        let mut changed = listing();
        changed.stats.disks = 9;
        // Act
        app.apply_listing(changed.clone(), false);
        let same = app.stats.disks;
        app.apply_listing(changed, true);
        // Assert
        assert_eq!(same, 1);
        assert_eq!(app.stats.disks, 9);
    }

    #[test]
    fn cursor_stays_on_its_device_after_a_rescan() {
        let (mut app, _) = loaded();
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Down);
        let mut next = listing();
        next.snapshot = "snap-2".into();
        next.rows.remove(1);
        app.apply_listing(next, false);
        assert_eq!(app.current().map(|r| r.path.as_str()), Some("/dev/sda2"));
    }

    #[test]
    fn timer_rescans_every_rescan_seconds() {
        // Arrange
        let (mut app, _) = rig(Duration::ZERO, false, false);
        app.settings.rescan_seconds = 2;
        // Act
        app.tick();
        let none_yet = !app.jobs.rescan_running();
        app.tick();
        // Assert
        assert!(none_yet);
        settle(&mut app, |a| !a.rows.is_empty());
    }

    #[test]
    fn failed_rescan_toasts_once() {
        struct Failing;
        impl Source for Failing {
            fn devices(&self, _: bool) -> Result<Listing, String> {
                Err("boom".into())
            }
            fn details(&self, _: &str) -> Result<Vec<Section>, String> {
                Err("boom".into())
            }
        }
        let mut app = App::new(
            Arc::new(Failing),
            Settings::default(),
            false,
            false,
            Box::new(FakeClipboard::default()),
        );
        app.rescan(true);
        settle(&mut app, |a| !a.toasts.list.is_empty());
        app.rescan(true);
        settle(&mut app, |a| !a.jobs.rescan_running());
        std::thread::sleep(Duration::from_millis(30));
        app.pump();
        assert_eq!(app.toasts.list.len(), 1);
        assert_eq!(app.toasts.list[0].message, "lsblk failed: boom");
    }
}

mod panel {
    use super::*;

    #[test]
    fn space_opens_and_esc_closes_the_panel() {
        // Arrange
        let (mut app, _) = loaded();
        // Act
        ch(&mut app, ' ');
        settle(&mut app, |a| a.details.is_ready());
        let open = text(&mut app, 140, 30);
        press(&mut app, KeyCode::Esc);
        let closed = text(&mut app, 140, 30);
        // Assert
        assert!(open.contains("← back") && open.contains(":: edit ::"));
        assert!(open.contains("Device /dev/sda") && open.contains("Type") && open.contains("disk"));
        assert!(open.contains("Label") && open.contains('—'));
        assert!(!closed.contains(":: edit ::"));
        assert_eq!(app.focus, Focus::Table);
    }

    #[test]
    fn space_again_closes_it() {
        let (mut app, _) = loaded();
        ch(&mut app, ' ');
        assert!(app.panel_open && app.focus == Focus::Back);
        // Focus is on the panel: space presses its focused button (back), which closes it.
        ch(&mut app, ' ');
        assert!(!app.panel_open);
    }

    #[test]
    fn enter_opens_the_panel_too() {
        let (mut app, _) = loaded();
        press(&mut app, KeyCode::Enter);
        assert!(app.panel_open);
    }

    #[test]
    fn up_and_down_pick_the_panel_buttons() {
        let (mut app, _) = loaded();
        ch(&mut app, ' ');
        press(&mut app, KeyCode::Down);
        assert_eq!(app.focus, Focus::Edit);
        press(&mut app, KeyCode::Up);
        assert_eq!(app.focus, Focus::Back);
    }

    #[test]
    fn edit_button_without_drive_facts_says_no_drive() {
        let (mut app, _) = loaded();
        ch(&mut app, ' ');
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Enter);
        assert!(app
            .toasts
            .list
            .iter()
            .any(|t| t.message == "no drive selected"));
    }

    #[test]
    fn moving_the_cursor_reloads_the_open_panel() {
        // Arrange
        let (mut app, _) = loaded();
        ch(&mut app, ' ');
        settle(&mut app, |a| a.details.is_ready());
        press(&mut app, KeyCode::Esc);
        // Act: click row 1 (the table has the focus again), then the panel follows the cursor.
        ch(&mut app, ' ');
        press(&mut app, KeyCode::Esc);
        ch(&mut app, ' ');
        app.focus = Focus::Table;
        press(&mut app, KeyCode::Down);
        settle(&mut app, |a| a.details.is_ready());
        // Assert
        assert!(text(&mut app, 140, 30).contains("Device /dev/sda1"));
    }

    #[test]
    fn narrow_terminal_gives_the_panel_the_whole_width() {
        // Arrange
        let (mut app, _) = loaded();
        let wide_closed = text(&mut app, 100, 30);
        // Act
        ch(&mut app, ' ');
        settle(&mut app, |a| a.details.is_ready());
        let narrow_open = text(&mut app, 100, 30);
        let wide_open = text(&mut app, 220, 30);
        // Assert
        assert!(wide_closed.contains("Mountpoint"));
        assert!(narrow_open.contains(":: edit ::") && !narrow_open.contains("Mountpoint"));
        assert!(wide_open.contains(":: edit ::") && wide_open.contains("Mountpoint"));
    }
}

mod key_bar {
    use super::*;

    #[test]
    fn wide_bar_is_one_line_with_every_key() {
        // Arrange
        let (mut app, _) = loaded();
        // Act
        let rows = draw(&mut app, 220, 30);
        // Assert
        let last = rows.last().unwrap();
        for label in [
            "Details",
            "Mount",
            "Unmount",
            "Encrypt",
            "Container",
            "Format",
            "Wipe",
            "Rescan",
            "Settings",
            "Help",
            "Actions",
            "Quit",
        ] {
            assert!(last.contains(label), "{label} missing from {last:?}");
        }
        assert!(!rows[rows.len() - 2].contains("Mount"));
    }

    #[test]
    fn narrow_bar_wraps_onto_more_lines() {
        let (mut app, _) = loaded();
        let rows = draw(&mut app, 60, 30);
        let bar: Vec<&String> = rows.iter().rev().take(4).collect();
        assert!(
            bar.iter().filter(|r| r.contains('│')).count() >= 3,
            "{bar:?}"
        );
        assert!(bar[0].contains("Quit") || bar[1].contains("Quit") || bar[2].contains("Quit"));
    }

    #[test]
    fn clicking_an_entry_presses_its_key() {
        let (mut app, _) = loaded();
        let _ = text(&mut app, 220, 30);
        let (r, _) = app
            .hits
            .iter()
            .find(|(_, h)| *h == Hit::Bar(KeyCode::Char('l')))
            .copied()
            .or_else(|| {
                app.hits
                    .iter()
                    .find(|(_, h)| *h == Hit::Bar(KeyCode::Char('h')))
                    .copied()
            })
            .unwrap();
        mouse(
            &mut app,
            MouseEventKind::Down(MouseButton::Left),
            r.x + 1,
            r.y,
        );
        assert!(matches!(app.mode, Mode::Help(_)));
    }

    #[test]
    fn drives_key_shows_only_on_a_mac() {
        let (mut linux, _) = loaded();
        let (mut mac, _) = rig(Duration::ZERO, false, true);
        mac.apply_listing(listing(), true);
        assert!(!draw(&mut linux, 220, 30).last().unwrap().contains("Drives"));
        assert!(draw(&mut mac, 220, 30).last().unwrap().contains("Drives"));
    }
}

mod actions_menu {
    use super::*;

    #[test]
    fn dot_opens_a_letter_selects_and_esc_closes() {
        // Arrange
        let (mut app, _) = loaded();
        // Act
        ch(&mut app, '.');
        let open = text(&mut app, 140, 30);
        press(&mut app, KeyCode::Esc);
        let closed_mode = matches!(app.mode, Mode::Main);
        ch(&mut app, '.');
        ch(&mut app, 'm');
        // Assert
        assert!(
            open.contains("Actions")
                && open.contains("Mount")
                && open.contains("Copy details")
                && open.contains("About the Dev")
        );
        assert!(closed_mode);
        assert!(matches!(app.mode, Mode::Main));
        assert!(app
            .toasts
            .list
            .iter()
            .any(|t| t.message == "no drive selected"));
    }

    #[test]
    fn arrows_and_enter_pick_an_item() {
        let (mut app, _) = loaded();
        ch(&mut app, '.');
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Enter);
        assert!(app
            .toasts
            .list
            .iter()
            .any(|t| t.message == "no drive selected"));
    }

    #[test]
    fn menu_items_open_the_app_screens() {
        let (mut app, _) = loaded();
        ch(&mut app, '.');
        ch(&mut app, 'h');
        assert!(matches!(app.mode, Mode::Help(_)));
    }

    #[test]
    fn right_click_selects_the_row_and_opens_the_menu_at_the_pointer() {
        // Arrange
        let (mut app, _) = loaded();
        let _ = text(&mut app, 140, 30);
        let (r, _) = app
            .hits
            .iter()
            .find(|(_, h)| *h == Hit::Row(2))
            .copied()
            .unwrap();
        // Act
        mouse(
            &mut app,
            MouseEventKind::Down(MouseButton::Right),
            r.x + 4,
            r.y,
        );
        // Assert
        assert_eq!(app.cursor, 2);
        let Mode::Menu(menu) = &app.mode else {
            panic!("menu should be open")
        };
        assert_eq!(menu.at, Some((r.x + 4, r.y)));
        assert!(text(&mut app, 140, 30).contains("Actions"));
    }

    #[test]
    fn click_outside_closes_and_click_on_an_item_runs_it() {
        let (mut app, _) = loaded();
        ch(&mut app, '.');
        let _ = text(&mut app, 140, 30);
        mouse(&mut app, MouseEventKind::Down(MouseButton::Left), 0, 1);
        assert!(matches!(app.mode, Mode::Main));
        ch(&mut app, '.');
        let _ = text(&mut app, 140, 30);
        let (r, _) = app
            .hits
            .iter()
            .find(|(_, h)| *h == Hit::MenuItem(1))
            .copied()
            .unwrap();
        mouse(
            &mut app,
            MouseEventKind::Down(MouseButton::Left),
            r.x + 2,
            r.y,
        );
        assert!(app
            .toasts
            .list
            .iter()
            .any(|t| t.message == "no drive selected"));
    }

    #[test]
    fn menu_lists_only_app_items_with_no_drive() {
        let (mut app, _) = rig(Duration::ZERO, false, false);
        ch(&mut app, '.');
        let screen = text(&mut app, 140, 30);
        assert!(screen.contains("Settings") && !screen.contains("Unmount"));
    }
}

mod toasts {
    use super::*;

    #[test]
    fn text_with_brackets_is_drawn_verbatim() {
        // Arrange
        let (mut app, _) = loaded();
        let message = "mount it with [m] or [SWAP] [/] [bad";
        // Act
        app.notify(message, Severity::Warning, Duration::from_secs(5));
        let screen = text(&mut app, 140, 30);
        // Assert
        assert!(screen.contains(message));
    }

    #[test]
    fn clicking_a_toast_copies_it_and_closes_it() {
        // Arrange
        let (mut app, clip) = loaded();
        app.notify(
            "mount it with [m] or [SWAP]",
            Severity::Information,
            Duration::from_secs(5),
        );
        let _ = text(&mut app, 140, 30);
        let r = toast_hit(&app);
        // Act
        mouse(
            &mut app,
            MouseEventKind::Down(MouseButton::Left),
            r.x + 2,
            r.y + 1,
        );
        // Assert
        assert_eq!(clip.all(), vec!["mount it with [m] or [SWAP]".to_string()]);
        assert_eq!(app.toasts.list.len(), 1);
        assert_eq!(app.toasts.list[0].message, "copied the message");
    }

    #[test]
    fn every_toast_is_kept_in_the_log() {
        let (mut app, _) = loaded();
        app.info("hello [there]");
        assert!(app.log_text().contains("hello [there]"));
    }

    #[test]
    fn read_only_start_warns_and_every_action_is_refused() {
        // Arrange
        let (mut app, _) = rig(Duration::ZERO, true, false);
        // Act
        app.start();
        settle(&mut app, |a| !a.rows.is_empty());
        let start = text(&mut app, 140, 30);
        ch(&mut app, 'm');
        // Assert
        assert!(start.contains("read-only mode (not root) — browsing only"));
        assert!(app.toasts.list.iter().any(|t| t.message
            == "needs root — start cryptic-vaults without --no-sudo"
            && t.severity == Severity::Error));
    }

    #[test]
    fn action_with_no_drive_warns() {
        let (mut app, _) = rig(Duration::ZERO, false, false);
        ch(&mut app, 'w');
        assert!(app
            .toasts
            .list
            .iter()
            .any(|t| t.message == "no drive selected" && t.severity == Severity::Warning));
    }

    #[test]
    fn drives_key_off_a_mac_explains() {
        let (mut app, _) = loaded();
        ch(&mut app, 'd');
        assert!(app
            .toasts
            .list
            .iter()
            .any(|t| t.message == "the drives pane is for Cryptic Vaults on macOS"));
    }

    #[test]
    fn rescan_key_toasts_and_reloads() {
        let (mut app, _) = rig(Duration::ZERO, false, false);
        ch(&mut app, 'r');
        assert!(app
            .toasts
            .list
            .iter()
            .any(|t| t.message == "drives rescanned"));
        settle(&mut app, |a| !a.rows.is_empty());
    }
}

mod screens {
    use super::*;

    #[test]
    fn log_shows_lines_and_y_copies_them() {
        // Arrange
        let (mut app, clip) = loaded();
        app.info("first [one]");
        app.notify("second", Severity::Error, Duration::from_secs(5));
        // Act
        ch(&mut app, 'l');
        app.toasts.list.clear(); // toasts draw over the dialog's buttons
        let screen = text(&mut app, 140, 30);
        ch(&mut app, 'y');
        // Assert
        assert!(
            screen.contains("Command log")
                && screen.contains("Copy log")
                && screen.contains("first [one]")
        );
        assert_eq!(clip.all(), vec!["first [one]\nsecond".to_string()]);
        assert!(app
            .toasts
            .list
            .iter()
            .any(|t| t.message == "copied 2 lines"));
        press(&mut app, KeyCode::Esc);
        assert!(matches!(app.mode, Mode::Main));
    }

    #[test]
    fn empty_log_says_nothing_has_run() {
        let (mut app, _) = loaded();
        ch(&mut app, 'l');
        assert!(text(&mut app, 140, 30).contains("nothing has run yet"));
    }

    #[test]
    fn copy_log_button_copies() {
        let (mut app, clip) = loaded();
        app.info("a line");
        ch(&mut app, 'l');
        let _ = text(&mut app, 140, 30);
        let (r, _) = app
            .hits
            .iter()
            .find(|(_, h)| *h == Hit::CopyLog)
            .copied()
            .unwrap();
        mouse(
            &mut app,
            MouseEventKind::Down(MouseButton::Left),
            r.x + 3,
            r.y,
        );
        assert_eq!(clip.all(), vec!["a line".to_string()]);
    }

    #[test]
    fn help_shows_the_new_keys_and_scrolls() {
        // Arrange
        let (mut app, clip) = loaded();
        // Act
        ch(&mut app, 'h');
        let top = text(&mut app, 140, 40);
        press(&mut app, KeyCode::End);
        let end = text(&mut app, 140, 40);
        press(&mut app, KeyCode::Home);
        ch(&mut app, 'y');
        // Assert
        assert!(top.contains("Install") && top.contains("Help"));
        assert!(end.contains("Where things are") && !end.contains("# Install"));
        assert!(clip.all()[0].contains("| `.` |"));
        ch(&mut app, 'q');
        assert!(matches!(app.mode, Mode::Main));
    }

    #[test]
    fn help_keys_table_lists_actions_and_copy_keys() {
        let (mut app, _) = loaded();
        ch(&mut app, '?');
        let t = tui::screens::help::text();
        assert!(t.contains("`s` `-`") && t.contains("`y`") && t.contains("Shift"));
        assert!(text(&mut app, 140, 40).contains("Help"));
    }

    #[test]
    fn about_shows_the_message_and_closes_with_enter() {
        let (mut app, clip) = loaded();
        ch(&mut app, '.');
        press(&mut app, KeyCode::End);
        press(&mut app, KeyCode::Enter);
        assert!(matches!(app.mode, Mode::About(_)));
        app.toasts.list.clear();
        let screen = text(&mut app, 140, 40);
        assert!(
            screen.contains("About the Dev")
                && screen.contains("Be kind to your future self.")
                && screen.contains("💜")
                && screen.contains("Close")
        );
        ch(&mut app, 'y');
        assert!(clip.all()[0].contains("designed by nockesocks"));
        press(&mut app, KeyCode::Enter);
        assert!(matches!(app.mode, Mode::Main));
    }

    #[test]
    fn main_keys_do_nothing_under_a_window() {
        let (mut app, _) = loaded();
        ch(&mut app, 'l');
        ch(&mut app, 'm');
        assert!(app.toasts.list.is_empty());
    }

    #[test]
    fn q_quits_from_the_main_view() {
        let (mut app, _) = loaded();
        ch(&mut app, 'q');
        assert!(app.quit);
    }

    #[test]
    fn y_copies_the_details_when_they_are_loaded() {
        let (mut app, clip) = loaded();
        ch(&mut app, ' ');
        settle(&mut app, |a| a.details.is_ready());
        ch(&mut app, 'y');
        assert_eq!(
            clip.all(),
            vec!["Device /dev/sda\nType: disk\nLabel: —".to_string()]
        );
    }

    #[test]
    fn slash_is_unbound() {
        let (mut app, _) = loaded();
        ch(&mut app, '/');
        assert!(matches!(app.mode, Mode::Main) && app.toasts.list.is_empty());
        assert!(keys::MAIN
            .iter()
            .all(|i| !i.keys.contains(&KeyCode::Char('/'))));
    }
}

mod never_block {
    use super::*;

    #[test]
    fn keys_still_answer_while_a_slow_rescan_runs() {
        // Arrange: rows are shown, then a rescan that takes 2 s starts.
        let (mut app, _) = rig(Duration::from_secs(2), false, false);
        app.apply_listing(listing(), true);
        let start = Instant::now();
        // Act
        app.rescan(true);
        press(&mut app, KeyCode::Down);
        let moved = app.cursor;
        ch(&mut app, '.');
        let menu_open = matches!(app.mode, Mode::Menu(_));
        press(&mut app, KeyCode::Esc);
        let _ = text(&mut app, 140, 30);
        ch(&mut app, ' ');
        // Assert: all of it took far less than the rescan.
        assert!(
            start.elapsed() < Duration::from_millis(1500),
            "the UI waited for the drive source"
        );
        assert_eq!(moved, 1);
        assert!(menu_open);
        assert!(app.panel_open);
        assert!(app.jobs.rescan_running());
        // The result still arrives.
        settle(&mut app, |a| !a.jobs.rescan_running());
    }
}

mod review_fixes {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Counts details calls; each takes `delay`.
    struct CountingSource {
        calls: Arc<AtomicUsize>,
        delay: Duration,
    }

    impl Source for CountingSource {
        fn devices(&self, _show_loops: bool) -> Result<Listing, String> {
            Ok(listing())
        }

        fn details(&self, path: &str) -> Result<Vec<Section>, String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(self.delay);
            Ok(vec![Section {
                title: format!("Device {path}"),
                rows: vec![],
            }])
        }
    }

    fn counting(delay: Duration) -> (App, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let source = Arc::new(CountingSource {
            calls: calls.clone(),
            delay,
        });
        let mut app = App::new(
            source,
            Settings::default(),
            false,
            false,
            Box::new(FakeClipboard::default()),
        );
        app.apply_listing(listing(), true);
        (app, calls)
    }

    #[test]
    fn tiny_terminals_draw_without_panicking_in_every_window() {
        for (w, h) in [
            (1, 1),
            (20, 2),
            (40, 5),
            (80, 6),
            (40, 8),
            (41, 9),
            (60, 12),
        ] {
            for key in [None, Some('l'), Some('h'), Some('a'), Some('.')] {
                // Arrange
                let (mut app, _) = loaded();
                app.info("a toast");
                if let Some(k) = key {
                    ch(&mut app, k);
                }
                // Act + Assert: no panic.
                let _ = draw(&mut app, w, h);
                ch(&mut app, ' ');
                let _ = draw(&mut app, w, h);
            }
        }
    }

    #[test]
    fn below_the_minimum_size_only_a_message_is_drawn() {
        // Arrange
        let (mut app, _) = loaded();
        // Act
        let screen = draw(&mut app, 30, 5);
        // Assert
        assert!(screen[0].starts_with(tui::ui::TOO_SMALL));
        assert!(screen[1..].iter().all(|l| l.trim().is_empty()));
        assert!(app.hits.is_empty());
    }

    #[test]
    fn many_cursor_moves_start_at_most_two_details_loads() {
        // Arrange
        let (mut app, calls) = counting(Duration::from_millis(20));
        ch(&mut app, ' ');
        app.focus = Focus::Table;
        // Act: 30 moves while the first load runs.
        for i in 0..30 {
            press(
                &mut app,
                if i % 2 == 0 {
                    KeyCode::Down
                } else {
                    KeyCode::Up
                },
            );
        }
        settle(&mut app, |a| a.details.is_ready());
        std::thread::sleep(Duration::from_millis(80));
        app.pump();
        // Assert
        assert!(
            calls.load(Ordering::SeqCst) <= 2,
            "{} calls",
            calls.load(Ordering::SeqCst)
        );
        assert!(app.details.is_ready());
    }

    #[test]
    fn a_stale_details_result_is_dropped() {
        // Arrange: open on row 0, move to row 1 before the first load is applied.
        let (mut app, _) = counting(Duration::from_millis(10));
        ch(&mut app, ' ');
        app.focus = Focus::Table;
        press(&mut app, KeyCode::Down);
        // Act
        settle(&mut app, |a| a.details.is_ready());
        // Assert: what is shown belongs to the row under the cursor.
        assert_eq!(app.cursor, 1);
        assert!(
            matches!(&app.details, tui::panel::Details::Ready { path, .. } if path == "/dev/sda1")
        );
    }

    #[test]
    fn keys_still_move_the_cursor_while_details_are_slow() {
        // Arrange
        let (mut app, _) = counting(Duration::from_secs(2));
        ch(&mut app, ' ');
        app.focus = Focus::Table;
        let start = Instant::now();
        // Act
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Down);
        // Assert
        assert_eq!(app.cursor, 2);
        assert!(start.elapsed() < Duration::from_millis(1500));
    }

    #[test]
    fn ctrl_c_quits() {
        let (mut app, _) = loaded();
        app.key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
        assert!(app.quit);
    }

    #[test]
    fn alt_and_super_letters_do_nothing() {
        for m in [KeyModifiers::ALT, KeyModifiers::SUPER, KeyModifiers::META] {
            let (mut app, _) = loaded();
            app.key(KeyEvent::new(KeyCode::Char('q'), m));
            app.key(KeyEvent::new(KeyCode::Char('l'), m));
            assert!(!app.quit && matches!(app.mode, Mode::Main), "{m:?}");
        }
    }

    #[test]
    fn the_copied_toast_counts_what_was_cut() {
        // Arrange: a log far over the 100 KB cap.
        let (mut app, clip) = loaded();
        for _ in 0..2000 {
            app.log_line(&"x".repeat(99), Tone::Text);
        }
        ch(&mut app, 'l');
        // Act
        ch(&mut app, 'y');
        // Assert
        let sent = clip.all().remove(0);
        let n = sent.lines().count();
        assert!(sent.len() <= 100_000 && n < 2000);
        let expect = format!("copied {n} lines (cut: too long for the clipboard)");
        assert!(app.toasts.list.iter().any(|t| t.message == expect));
    }
}
