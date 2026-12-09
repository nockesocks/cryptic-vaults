//! The macOS wiring of the whole app: the `d` key and Drives screen, Release from the details panel, closing the
//! drives before quitting, the wrapper's error toasts, and links through the core. The wrapper's folder is a
//! temporary one, lsblk is scripted, and nothing real is run.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use cryptic_vaults_core::mac::{Bridge, MacPaths};
use cryptic_vaults_core::runner::{FakeRunner, Output, Runner};
use cryptic_vaults_core::settings::Settings;
use cryptic_vaults_core::sys::{FakeSys, RealSys, Sys};
use cryptic_vaults_core::user::User;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::Terminal;
use serde_json::{json, Value};
use tui::adapter::CoreSource;
use tui::app::{App, Hit, Mode};
use tui::clip::FakeClipboard;
use tui::links::{CoreLinks, Links};
use tui::mac_link::{DiskProbe, MacHandle};
use tui::mac_panel::MacControl;
use tui::toast::Severity;

const DENIAL: &str = "macOS denied access to the drive.";

struct Folder(PathBuf);

impl Folder {
    fn new() -> Folder {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "cv-macapp-{}-{}",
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

    /// The requests so far, oldest first, as (op, id).
    fn requests(&self) -> Vec<(String, String)> {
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

struct Idle;

impl DiskProbe for Idle {
    fn busy(&self, _serial: &str) -> Result<bool, String> {
        Ok(false)
    }
}

fn drives() -> Value {
    json!([
        {"id": "AA11", "name": "SanDisk Ultra", "size": 64u64 << 30, "auto": true, "where": "cryptic-vaults"},
        {"id": "BB22", "name": "Kingston Copy", "size": 32u64 << 30, "auto": false, "where": "mac"},
    ])
}

/// One USB disk whose lsblk serial is the Mac drive id `AA11`, with an open, mounted vault when `mounted`.
fn lsblk(mounted: bool) -> String {
    let children = if mounted {
        r#","children":[{"name":"sda1","kname":"sda1","path":"/dev/sda1","type":"part","size":15000000000,"fstype":"crypto_LUKS","fsver":"2","uuid":"abcd1234-00","pkname":"sda","children":[{"name":"cryptic-vaults_sda1","kname":"dm-0","path":"/dev/mapper/cryptic-vaults_sda1","type":"crypt","size":14000000000,"fstype":"ext4","label":"vault","uuid":"11112222-33","mountpoints":["/media/vault"]}]}]"#
    } else {
        ""
    };
    format!(
        r#"{{"blockdevices":[{{"name":"sda","kname":"sda","path":"/dev/sda","type":"disk","size":16000000000,"model":"SanDisk Ultra","serial":"AA11","tran":"usb"{children}}}]}}"#
    )
}

fn ann() -> User {
    User {
        name: "ann".into(),
        uid: 1000,
        gid: 100,
        home: "/home/ann".into(),
    }
}

struct Rig {
    app: App,
    runner: Arc<FakeRunner>,
    folder: Folder,
}

fn rig(runner: FakeRunner, folder: Folder) -> Rig {
    let runner = Arc::new(runner);
    let sys: Arc<dyn Sys> = Arc::new(FakeSys::new());
    let source = CoreSource::new(
        runner.clone(),
        sys,
        ann(),
        true,
        "~/cryptic-vaults".into(),
        "/data/cv".into(),
    );
    let bridge = Bridge::new(Arc::new(RealSys), folder.paths());
    let mut app = App::new(
        Arc::new(source),
        Settings::default(),
        false,
        true,
        Box::new(FakeClipboard::default()),
    )
    .with_mac(MacHandle::start(bridge, Arc::new(Idle)));
    app.start();
    let mut r = Rig {
        app,
        runner,
        folder,
    };
    settle(&mut r.app, |a| !a.rows.is_empty());
    r
}

fn settle(app: &mut App, done: impl Fn(&App) -> bool) {
    let start = Instant::now();
    while !done(app) && start.elapsed() < Duration::from_secs(5) {
        app.pump();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(done(app), "did not settle");
}

fn draw(app: &mut App) -> String {
    let (w, h) = (130, 46);
    let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
    terminal.draw(|f| app.hits = tui::ui::draw(f, app)).unwrap();
    let buf = terminal.backend().buffer();
    (0..h)
        .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

fn ch(app: &mut App, c: char) {
    app.key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
}

fn click(app: &mut App, hit: Hit) {
    let r = app
        .hits
        .iter()
        .rev()
        .find(|(_, h)| *h == hit)
        .map(|(r, _)| *r)
        .expect("that control is drawn");
    app.mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: r.x + 1,
        row: r.y,
        modifiers: KeyModifiers::NONE,
    });
}

fn wait_for_requests(folder: &Folder, n: usize) {
    let start = Instant::now();
    while folder.requests().len() < n && start.elapsed() < Duration::from_secs(3) {
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn plugged() -> Rig {
    let folder = Folder::new();
    folder.set_drives(&drives());
    let mut r = rig(
        FakeRunner::new().always(&["lsblk"], Output::ok(&lsblk(false))),
        folder,
    );
    settle(&mut r.app, |a| {
        a.mac_link.as_ref().is_some_and(|m| m.drives().len() == 2)
    });
    r
}

mod drives_key {
    use super::*;

    #[test]
    fn d_opens_the_drives_screen_with_the_wrappers_list_and_close_rescans() {
        // Arrange
        let mut r = plugged();
        // Act
        ch(&mut r.app, 'd');
        let screen = draw(&mut r.app);
        // Assert
        assert!(matches!(r.app.mode, Mode::Drives(_)));
        for want in ["Drives on this Mac", "SanDisk Ultra", "Kingston Copy"] {
            assert!(screen.contains(want), "missing {want:?}\n{screen}");
        }
        // Act
        ch(&mut r.app, 'd');
        // Assert
        assert!(matches!(r.app.mode, Mode::Main));
    }

    #[test]
    fn the_key_bar_lists_d_on_a_mac() {
        // Arrange
        let mut r = plugged();
        // Act
        let screen = draw(&mut r.app);
        // Assert
        assert!(screen.contains("Drives"));
    }
}

mod release {
    use super::*;

    #[test]
    fn release_in_the_panel_sends_the_request_and_closes_the_panel() {
        // Arrange
        let mut r = plugged();
        ch(&mut r.app, ' ');
        settle(&mut r.app, |a| a.mac_panel.is_some());
        let screen = draw(&mut r.app);
        assert!(screen.contains("Release to Mac"), "{screen}");
        // Act
        click(&mut r.app, Hit::MacCtl(MacControl::Release));
        wait_for_requests(&r.folder, 1);
        settle(&mut r.app, |a| !a.panel_open);
        // Assert
        assert_eq!(r.folder.requests(), [("release".into(), "AA11".into())]);
        assert!(r
            .app
            .log_text()
            .contains("SanDisk Ultra handed back to the Mac"));
    }
}

mod quit {
    use super::*;

    #[test]
    fn with_nothing_open_it_leaves_at_once() {
        // Arrange
        let mut r = plugged();
        // Act
        r.app
            .key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL));
        settle(&mut r.app, |a| a.quit);
        // Assert
        assert!(matches!(r.app.mode, Mode::Main));
    }

    #[test]
    fn a_mounted_drive_is_closed_by_a_task_before_the_app_exits() {
        // Arrange
        let folder = Folder::new();
        folder.set_drives(&drives());
        let runner = FakeRunner::new().always(&["lsblk"], Output::ok(&lsblk(true)));
        let mut r = rig(runner, folder);
        // Act
        r.app
            .key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL));
        settle(&mut r.app, |a| matches!(a.mode, Mode::Task(_)));
        let title = match &r.app.mode {
            Mode::Task(t) => t.title.clone(),
            _ => String::new(),
        };
        assert!(
            !r.app.quit,
            "it does not leave before the drives are closed"
        );
        settle(&mut r.app, |a| a.quit);
        // Assert
        assert_eq!(title, tui::quit_close::TITLE);
        let calls = r.runner.argvs();
        assert!(calls
            .iter()
            .any(|c| c.first().is_some_and(|p| p == "umount")));
        assert!(calls
            .iter()
            .any(|c| c.iter().any(|a| a == "close") && c.iter().any(|a| a == "cryptsetup")));
    }

    #[test]
    fn a_failed_check_toasts_and_stays() {
        // Arrange
        let folder = Folder::new();
        let mut r = rig(
            FakeRunner::new().always(&["lsblk"], Output::ok(&lsblk(false))),
            folder,
        );
        // Act: lsblk now answers with junk
        let broken = Arc::new(FakeRunner::new().always(&["lsblk"], Output::ok("not json")));
        let source = CoreSource::new(
            broken,
            Arc::new(FakeSys::new()),
            ann(),
            true,
            "~/cryptic-vaults".into(),
            "/data/cv".into(),
        );
        r.app.source = Arc::new(source);
        r.app
            .key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL));
        settle(&mut r.app, |a| {
            a.toasts.list.iter().any(|t| t.severity == Severity::Error)
        });
        // Assert
        assert!(!r.app.quit);
        assert!(r.app.log_text().contains("lsblk failed"));
    }
}

mod wrapper_errors {
    use super::*;

    #[test]
    fn a_denial_from_the_wrapper_becomes_an_error_toast() {
        // Arrange
        let folder = Folder::new();
        folder.set_drives(&json!([
            {"id": "BB22", "name": "Kingston Copy", "size": 1u64 << 30, "auto": false,
             "where": "mac", "error": DENIAL},
        ]));
        let mut r = rig(
            FakeRunner::new().always(&["lsblk"], Output::ok(&lsblk(false))),
            folder,
        );
        // Act
        settle(&mut r.app, |a| !a.toasts.list.is_empty());
        // Assert
        let t = &r.app.toasts.list[0];
        assert_eq!((t.message.as_str(), t.severity), (DENIAL, Severity::Error));
    }
}

mod links {
    use super::*;

    fn links(
        runner: &Arc<FakeRunner>,
        folder: &Folder,
        macos: bool,
        mac: Option<&MacHandle>,
    ) -> CoreLinks {
        let runner: Arc<dyn Runner> = runner.clone();
        CoreLinks {
            runner,
            bridge: Bridge::new(Arc::new(RealSys), folder.paths()),
            user: ann(),
            macos,
            mac: mac.map(|h| (**h).clone()),
        }
    }

    #[test]
    fn on_linux_the_core_starts_xdg_open() {
        // Arrange
        let (runner, folder) = (Arc::new(FakeRunner::new()), Folder::new());
        // Act
        let said = links(&runner, &folder, false, None).open_url("https://example.org/x");
        // Assert
        assert_eq!(said, "opening in your browser");
        let argv = runner.argvs();
        assert_eq!(argv.len(), 1);
        assert_eq!(
            &argv[0][argv[0].len() - 2..],
            ["xdg-open", "https://example.org/x"]
        );
    }

    #[test]
    fn on_a_mac_the_request_is_written_by_the_worker_and_nothing_is_started() {
        // Arrange
        let (runner, folder) = (Arc::new(FakeRunner::new()), Folder::new());
        let handle = MacHandle::start(
            Bridge::new(Arc::new(RealSys), folder.paths()),
            Arc::new(Idle),
        );
        // Act: the call itself only queues the request
        let said = links(&runner, &folder, true, Some(&handle)).open_url("https://example.org/x");
        let start = Instant::now();
        while folder.requests().is_empty() && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(5));
        }
        // Assert
        assert_eq!(said, "opening in your browser");
        assert!(runner.argvs().is_empty());
        assert_eq!(
            folder.requests(),
            [("url".into(), "https://example.org/x".into())]
        );
    }

    #[test]
    fn on_a_mac_a_request_that_cannot_be_written_toasts_where_to_go_by_hand() {
        // Arrange
        let (runner, folder) = (Arc::new(FakeRunner::new()), Folder::new());
        let failing = FakeSys::new().failing("write_atomic", std::io::ErrorKind::PermissionDenied);
        let mut handle = MacHandle::start(
            Bridge::new(Arc::new(failing), folder.paths()),
            Arc::new(Idle),
        );
        // Act
        links(&runner, &folder, true, Some(&handle)).open_url("https://example.org/x");
        let start = Instant::now();
        let mut seen = Vec::new();
        while seen.is_empty() && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(5));
            seen = handle
                .pump(Instant::now(), false)
                .into_iter()
                .filter(|e| matches!(e, tui::mac_link::MacEvent::Toast { .. }))
                .collect();
        }
        // Assert
        assert!(matches!(
            seen.first(),
            Some(tui::mac_link::MacEvent::Toast { text, severity: Severity::Warning, .. })
                if text == "open this in your browser: https://example.org/x"
        ));
    }
}
