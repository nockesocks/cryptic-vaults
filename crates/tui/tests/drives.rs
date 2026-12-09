//! The macOS side of the interface: the wrapper's drive list, the Drives screen, the details panel's Mac rows and
//! the requests they send, against a temporary control folder (the three scenarios of the Python `test_tui.py`).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use cryptic_vaults_core::mac::{Bridge, MacDrive, MacFacts, MacPaths, Where};
use cryptic_vaults_core::sys::RealSys;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::Terminal;
use serde_json::{json, Value};
use tui::clip::{Clipboard, FakeClipboard};
use tui::mac_link::{DiskProbe, MacClipboard, MacEvent, MacHandle};
use tui::mac_panel::{MacControl, MacPanel, PanelEffect};
use tui::screens::drives::{DrivesHit, DrivesView, Outcome};
use tui::theme::THEMES;
use tui::toast::{Severity, Toasts};

const DENIAL: &str = "macOS denied access to the drive.";

/// A fresh folder under cargo's test scratch dir; removed on drop.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Folder {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "cv-drives-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::create_dir_all(dir.join("ctl"));
        Folder(dir)
    }

    fn paths(&self) -> MacPaths {
        MacPaths {
            ctl: self.0.join("ctl"),
            drives: self.0.join("drives.json"),
            shares_conf: self.0.join("shares.conf"),
        }
    }

    fn set_drives(&self, list: &Value) {
        let _ = fs::write(self.0.join("drives.json"), list.to_string());
    }

    /// The requests so far, oldest first, as (op, id, value).
    fn requests(&self) -> Vec<(String, String, Value)> {
        let mut files: Vec<PathBuf> = fs::read_dir(self.0.join("ctl/requests"))
            .map(|d| d.flatten().map(|e| e.path()).collect())
            .unwrap_or_default();
        files.sort();
        files
            .iter()
            .filter(|p| p.extension().is_some_and(|e| e == "json"))
            .filter_map(|p| fs::read_to_string(p).ok())
            .filter_map(|t| serde_json::from_str::<Value>(&t).ok())
            .map(|v| {
                (
                    v["op"].as_str().unwrap_or_default().to_string(),
                    v["id"].as_str().unwrap_or_default().to_string(),
                    v["value"].clone(),
                )
            })
            .collect()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct FakeProbe {
    busy: Vec<&'static str>,
}

impl DiskProbe for FakeProbe {
    fn busy(&self, serial: &str) -> Result<bool, String> {
        Ok(self.busy.contains(&serial))
    }
}

fn two_drives() -> Value {
    json!([
        {"id": "AA11", "name": "SanDisk Ultra", "size": 64u64 << 30, "auto": true, "where": "cryptic-vaults"},
        {"id": "BB22", "name": "Kingston Copy", "size": 32u64 << 30, "auto": false, "where": "mac",
         "error": DENIAL},
    ])
}

fn handle(folder: &Folder, busy: Vec<&'static str>) -> MacHandle {
    let bridge = Bridge::new(Arc::new(RealSys), folder.paths());
    MacHandle::start(bridge, Arc::new(FakeProbe { busy }))
}

/// Pumps the handle (as the app's tick does) until `done` holds for the events so far, at most `limit`.
fn pump_until(
    mac: &mut MacHandle,
    fast: bool,
    limit: Duration,
    done: impl Fn(&[MacEvent]) -> bool,
) -> Vec<MacEvent> {
    let start = Instant::now();
    let mut all = Vec::new();
    while start.elapsed() < limit && !done(&all) {
        all.extend(mac.pump(Instant::now(), fast));
        std::thread::sleep(Duration::from_millis(10));
    }
    all
}

fn toasts(events: &[MacEvent]) -> Vec<(&str, Severity, Duration)> {
    events
        .iter()
        .filter_map(|e| match e {
            MacEvent::Toast {
                text,
                severity,
                timeout,
            } => Some((text.as_str(), *severity, *timeout)),
            _ => None,
        })
        .collect()
}

fn wait_for_requests(folder: &Folder, n: usize) {
    let start = Instant::now();
    while folder.requests().len() < n && start.elapsed() < Duration::from_secs(3) {
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn press(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn screen_of(buffer: &ratatui::buffer::Buffer) -> String {
    let a = buffer.area;
    (0..a.height)
        .map(|y| {
            (0..a.width)
                .map(|x| buffer[(a.x + x, a.y + y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Draws the Drives screen and returns its text and hit rectangles.
fn draw_view(view: &DrivesView) -> (String, Vec<(Rect, DrivesHit)>) {
    let mut terminal = Terminal::new(TestBackend::new(140, 40)).expect("a test terminal");
    let mut hits = Vec::new();
    terminal
        .draw(|f| {
            let area = f.area();
            hits = view.draw(f.buffer_mut(), area, &THEMES[0]);
        })
        .expect("draw");
    (screen_of(terminal.backend().buffer()), hits)
}

/// The topmost rectangle recorded for `hit`, as a click position.
fn click_at(hits: &[(Rect, DrivesHit)], hit: DrivesHit) -> DrivesHit {
    let (r, _) = hits.iter().find(|(_, h)| *h == hit).expect("hit drawn");
    let (x, y) = (r.x + r.width / 2, r.y);
    hits.iter()
        .rev()
        .find(|(r, _)| r.contains(ratatui::layout::Position::new(x, y)))
        .map(|(_, h)| *h)
        .expect("something at the click")
}

mod wrapper_errors {
    use super::*;

    #[test]
    fn a_denial_reaches_the_user_as_one_toast_within_two_and_a_half_seconds() {
        // Arrange
        let folder = Folder::new();
        folder.set_drives(&two_drives());
        let mut mac = handle(&folder, vec![]);
        // Act
        let events = pump_until(&mut mac, false, Duration::from_millis(2500), |e| {
            !toasts(e).is_empty()
        });
        let later = pump_until(&mut mac, true, Duration::from_millis(1300), |_| false);
        // Assert
        assert_eq!(
            toasts(&events),
            [(DENIAL, Severity::Error, Duration::from_secs(60))]
        );
        assert!(
            toasts(&later).is_empty(),
            "the same error is not shown twice"
        );
    }

    #[test]
    fn a_new_error_is_shown_when_it_appears() {
        // Arrange
        let folder = Folder::new();
        folder.set_drives(&json!([]));
        let mut mac = handle(&folder, vec![]);
        pump_until(&mut mac, true, Duration::from_millis(300), |_| false);
        // Act
        folder.set_drives(&two_drives());
        let events = pump_until(&mut mac, true, Duration::from_millis(2500), |e| {
            !toasts(e).is_empty()
        });
        // Assert
        assert_eq!(toasts(&events).len(), 1);
    }
}

mod drives_screen {
    use super::*;

    #[test]
    fn opens_with_both_drives_as_rows() {
        // Arrange
        let folder = Folder::new();
        folder.set_drives(&two_drives());
        let mut mac = handle(&folder, vec![]);
        pump_until(&mut mac, true, Duration::from_secs(2), |e| {
            e.iter().any(|x| matches!(x, MacEvent::Drives(_)))
        });
        // Act
        let view = DrivesView::new(mac.drives().to_vec());
        let (screen, hits) = draw_view(&view);
        // Assert
        assert!(screen.contains("Drives on this Mac"));
        assert!(screen.contains("SanDisk Ultra  64.0G  ·  in Cryptic Vaults"));
        assert!(screen.contains("Kingston Copy  32.0G  ·  macOS denied access"));
        assert_eq!(
            hits.iter()
                .filter(|(_, h)| matches!(h, DrivesHit::Row(_)))
                .count(),
            2
        );
        assert!(screen.contains("Release") && screen.contains("Load"));
    }

    #[test]
    fn load_auto_off_and_release_send_exactly_these_requests_in_order() {
        // Arrange
        let folder = Folder::new();
        folder.set_drives(&two_drives());
        let mut mac = handle(&folder, vec![]);
        pump_until(&mut mac, true, Duration::from_secs(2), |e| {
            e.iter().any(|x| matches!(x, MacEvent::Drives(_)))
        });
        let mut view = DrivesView::new(mac.drives().to_vec());
        let (_, hits) = draw_view(&view);
        // Act
        for hit in [
            DrivesHit::Action(1),
            DrivesHit::Auto(0),
            DrivesHit::Action(0),
        ] {
            let at = click_at(&hits, hit);
            assert_eq!(view.click(at, &mac), Outcome::Stay);
        }
        wait_for_requests(&folder, 3);
        // Assert
        assert_eq!(
            folder.requests(),
            [
                ("load".to_string(), "BB22".to_string(), Value::Null),
                ("auto".to_string(), "AA11".to_string(), json!(false)),
                ("release".to_string(), "AA11".to_string(), Value::Null),
            ]
        );
        let events = pump_until(&mut mac, true, Duration::from_secs(2), |e| {
            toasts(e)
                .iter()
                .any(|t| t.0.starts_with("SanDisk Ultra handed"))
        });
        let said: Vec<&str> = toasts(&events).iter().map(|t| t.0).collect();
        assert!(said.contains(&"loading Kingston Copy into Cryptic Vaults…"));
        assert!(said.contains(&"SanDisk Ultra handed back to the Mac"));
        assert!(events.contains(&MacEvent::Released { id: "AA11".into() }));
        assert!(!view.drives()[0].auto, "the switch shows off at once");
    }

    #[test]
    fn release_of_a_busy_drive_warns_and_sends_nothing() {
        // Arrange
        let folder = Folder::new();
        folder.set_drives(&two_drives());
        let mut mac = handle(&folder, vec!["AA11"]);
        let view = DrivesView::new(vec![MacDrive {
            id: "AA11".into(),
            name: "SanDisk Ultra".into(),
            size: 1,
            auto: true,
            location: Where::Vm,
            error: None,
        }]);
        // Act
        view.act(0, &mac);
        let events = pump_until(&mut mac, true, Duration::from_secs(2), |e| {
            toasts(e).iter().any(|t| t.1 == Severity::Warning)
        });
        // Assert
        assert!(toasts(&events)
            .iter()
            .any(|t| t.0 == "SanDisk Ultra is unlocked or mounted — unmount it with [u] first"));
        assert!(folder.requests().is_empty());
    }

    #[test]
    fn an_empty_list_removes_the_rows() {
        // Arrange
        let folder = Folder::new();
        folder.set_drives(&two_drives());
        let mut mac = handle(&folder, vec![]);
        pump_until(&mut mac, true, Duration::from_secs(2), |e| {
            e.iter().any(|x| matches!(x, MacEvent::Drives(_)))
        });
        let mut view = DrivesView::new(mac.drives().to_vec());
        // Act
        folder.set_drives(&json!([]));
        pump_until(&mut mac, true, Duration::from_secs(3), |e| {
            e.iter().any(|x| *x == MacEvent::Drives(vec![]))
        });
        view.sync(mac.drives());
        let (screen, hits) = draw_view(&view);
        // Assert
        assert!(screen.contains("No external drives plugged in."));
        assert!(!screen.contains("SanDisk") && !screen.contains("Kingston"));
        assert!(!hits.iter().any(|(_, h)| matches!(h, DrivesHit::Row(_))));
    }

    #[test]
    fn escape_d_and_q_close_and_arrows_move() {
        // Arrange
        let folder = Folder::new();
        let mac = handle(&folder, vec![]);
        let drives = tui::mac_link::MacHandle::drives(&mac).to_vec();
        let mut view = DrivesView::new(drives);
        view.sync(&[
            MacDrive {
                id: "A".into(),
                name: "a".into(),
                size: 1,
                auto: false,
                location: Where::Mac,
                error: None,
            },
            MacDrive {
                id: "B".into(),
                name: "b".into(),
                size: 1,
                auto: false,
                location: Where::Mac,
                error: None,
            },
        ]);
        // Act
        view.key(press(KeyCode::Down), &mac);
        view.key(press(KeyCode::Down), &mac);
        let at_end = view.cursor;
        view.key(press(KeyCode::Up), &mac);
        let closes: Vec<Outcome> = [KeyCode::Esc, KeyCode::Char('d'), KeyCode::Char('q')]
            .iter()
            .map(|k| view.key(press(*k), &mac))
            .collect();
        // Assert
        assert_eq!((at_end, view.cursor), (1, 0));
        assert_eq!(closes, [Outcome::Close; 3]);
    }
}

mod clipboard {
    use super::*;

    #[test]
    fn a_clicked_toast_is_copied_and_sent_to_the_wrapper_as_a_clip_request() {
        // Arrange
        let folder = Folder::new();
        let mac = handle(&folder, vec![]);
        let fake = FakeClipboard::default();
        let mut clip = MacClipboard {
            inner: Box::new(fake.clone()),
            mac: (*mac).clone(),
        };
        let mut toasts = Toasts::default();
        let msg = "remove [kitty] from Full Disk Access";
        toasts.push(msg, Severity::Error, Duration::from_secs(60));
        let id = toasts.list[0].id;
        // Act
        let text = toasts.take(id).map(|t| t.copy_text()).unwrap_or_default();
        clip.copy(&text);
        wait_for_requests(&folder, 1);
        // Assert
        assert_eq!(fake.all(), [msg]);
        assert_eq!(
            folder.requests(),
            [("clip".to_string(), String::new(), json!(msg))]
        );
    }
}

mod panel {
    use super::*;

    fn facts(share: Option<&str>, drive: bool) -> MacFacts {
        MacFacts {
            drive: drive.then(|| MacDrive {
                id: "AA11".into(),
                name: "SanDisk Ultra".into(),
                size: 1,
                auto: true,
                location: Where::Vm,
                error: None,
            }),
            share: share.map(str::to_string),
        }
    }

    fn draw_panel(panel: &MacPanel) -> (String, Vec<(Rect, MacControl)>) {
        let mut terminal = Terminal::new(TestBackend::new(70, 4)).expect("a test terminal");
        let mut hits = Vec::new();
        terminal
            .draw(|f| {
                let area = f.area();
                hits = panel.draw(f.buffer_mut(), area, &THEMES[0]);
            })
            .expect("draw");
        (screen_of(terminal.backend().buffer()), hits)
    }

    #[test]
    fn rows_show_only_what_applies_to_the_disk() {
        // Arrange
        let both = MacPanel::with_folder(facts(Some("CTEST"), true), "~/cryptic-vaults".into());
        let drive_only = MacPanel::with_folder(facts(None, true), String::new());
        let share_only = MacPanel::with_folder(facts(Some("X"), false), String::new());
        let neither = MacPanel::with_folder(facts(None, false), String::new());
        // Act
        let (text, _) = draw_panel(&both);
        // Assert
        assert!(text.contains("Auto-load") && text.contains("Release to Mac"));
        assert!(text.contains("Open in Finder") && text.contains("Terminal here"));
        assert_eq!(
            [&both, &drive_only, &share_only, &neither].map(|p| p.height()),
            [2, 1, 1, 0]
        );
        assert_eq!(
            drive_only.controls(),
            [MacControl::Auto, MacControl::Release]
        );
        assert_eq!(neither.controls(), []);
    }

    #[test]
    fn open_buttons_send_the_share_name_and_say_where_the_mac_shows_it() {
        // Arrange
        let folder = Folder::new();
        let mut mac = handle(&folder, vec![]);
        let mut panel = MacPanel::with_folder(facts(Some("CTEST"), false), "~/vaults".into());
        // Act
        for c in [
            MacControl::Finder,
            MacControl::Terminal,
            MacControl::CopyPath,
        ] {
            assert_eq!(panel.press(c, &mac), PanelEffect::None);
        }
        wait_for_requests(&folder, 3);
        let events = pump_until(&mut mac, true, Duration::from_secs(2), |e| {
            toasts(e).len() >= 3
        });
        // Assert
        let ops: Vec<String> = folder
            .requests()
            .into_iter()
            .map(|r| format!("{} {}", r.0, r.1))
            .collect();
        assert_eq!(ops, ["finder CTEST", "terminal CTEST", "copy CTEST"]);
        let said: Vec<&str> = toasts(&events).iter().map(|t| t.0).collect();
        assert_eq!(
            said,
            [
                "opening ~/vaults/CTEST in Finder",
                "opening a terminal in ~/vaults/CTEST",
                "copied ~/vaults/CTEST",
            ]
        );
    }

    #[test]
    fn auto_switch_asks_only_when_it_differs_from_the_wrappers_value() {
        // Arrange
        let folder = Folder::new();
        let mac = handle(&folder, vec![]);
        let mut panel = MacPanel::with_folder(facts(None, true), String::new());
        // Act
        panel.press(MacControl::Auto, &mac); // on -> off: differs
        panel.press(MacControl::Auto, &mac); // off -> on: differs from the new value
        wait_for_requests(&folder, 2);
        // Assert
        assert_eq!(
            folder.requests(),
            [
                ("auto".to_string(), "AA11".to_string(), json!(false)),
                ("auto".to_string(), "AA11".to_string(), json!(true)),
            ]
        );
        assert!(panel.auto);
    }

    #[test]
    fn release_goes_through_the_busy_check_and_reports_the_release() {
        // Arrange
        let folder = Folder::new();
        let mut mac = handle(&folder, vec![]);
        let mut panel = MacPanel::with_folder(facts(None, true), String::new());
        // Act
        panel.press(MacControl::Release, &mac);
        let events = pump_until(&mut mac, true, Duration::from_secs(2), |e| {
            e.contains(&MacEvent::Released { id: "AA11".into() })
        });
        // Assert
        assert!(events.contains(&MacEvent::Released { id: "AA11".into() }));
        assert_eq!(folder.requests().len(), 1);
    }

    #[test]
    fn a_control_the_disk_does_not_have_warns_instead_of_sending() {
        // Arrange
        let folder = Folder::new();
        let mac = handle(&folder, vec![]);
        let mut panel = MacPanel::with_folder(facts(None, false), String::new());
        // Act
        let release = panel.press(MacControl::Release, &mac);
        let finder = panel.press(MacControl::Finder, &mac);
        // Assert
        assert_eq!(
            release,
            PanelEffect::Warn("this isn't a drive from the Mac".into())
        );
        assert_eq!(finder, PanelEffect::Warn("mount the drive first".into()));
        assert!(folder.requests().is_empty());
    }

    #[test]
    fn focus_walks_the_controls_and_wraps() {
        // Arrange
        let mut panel = MacPanel::with_folder(facts(Some("X"), true), String::new());
        // Act
        let mut seen = Vec::new();
        for _ in 0..6 {
            panel.focus_next();
            seen.push(panel.focus);
        }
        panel.focus = None;
        panel.focus_prev();
        // Assert
        assert_eq!(seen[0], Some(MacControl::Auto));
        assert_eq!(seen[4], Some(MacControl::CopyPath));
        assert_eq!(seen[5], Some(MacControl::Auto));
        assert_eq!(panel.focus, Some(MacControl::CopyPath));
    }
}

mod quit {
    use cryptic_vaults_core::error::TaskError;
    use cryptic_vaults_core::runner::{FakeRunner, Output};
    use tui::quit_close::{after, check, After, Next};

    fn lsblk(mounted: bool) -> Output {
        let mounts = if mounted {
            r#","mountpoints":["/media/A"]"#
        } else {
            ""
        };
        Output::ok(&format!(
            r#"{{"blockdevices":[{{"name":"sdb","kname":"sdb","path":"/dev/sdb","type":"disk","size":1{mounts}}}]}}"#
        ))
    }

    #[test]
    fn nothing_open_exits_at_once_and_something_open_closes_first() {
        // Arrange
        let idle = FakeRunner::new().always(&["lsblk"], lsblk(false));
        let open = FakeRunner::new().always(&["lsblk"], lsblk(true));
        // Act / Assert
        assert_eq!(
            check(&idle, &cryptic_vaults_core::sys::FakeSys::new(), true),
            Ok(Next::Exit)
        );
        assert_eq!(
            check(&open, &cryptic_vaults_core::sys::FakeSys::new(), true),
            Ok(Next::Close)
        );
    }

    #[test]
    fn a_failed_lsblk_is_an_error_message() {
        // Arrange
        let runner = FakeRunner::new().always(&["lsblk"], Output::fail(1, "boom"));
        // Act
        let r = check(&runner, &cryptic_vaults_core::sys::FakeSys::new(), true);
        // Assert
        assert_eq!(r, Err("lsblk failed: lsblk failed (exit 1)".to_string()));
    }

    #[test]
    fn only_a_clean_close_exits() {
        // Arrange / Act / Assert
        assert_eq!(after(&Ok::<(), TaskError>(())), After::Exit);
        assert_eq!(after(&Err::<(), _>(TaskError::Cancelled)), After::Rescan);
    }
}
