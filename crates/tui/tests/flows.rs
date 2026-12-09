//! Every action flow end to end: keys and clicks drive the app, a scripted runner stands in for lsblk and
//! cryptsetup, a fake filesystem for the disk, and the screens render to a TestBackend. Nothing real is run,
//! mounted or written, and the real clipboard and browser are never touched.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cryptic_vaults_core::error::TaskError;
use cryptic_vaults_core::runner::{FakeRunner, Output};
use cryptic_vaults_core::settings::Settings;
use cryptic_vaults_core::sys::FakeSys;
use cryptic_vaults_core::user::User;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::Terminal;
use tui::adapter::CoreSource;
use tui::app::{App, Hit, Mode};
use tui::clip::FakeClipboard;
use tui::form::Slot;
use tui::links::FakeLinks;
use tui::source::{HostInfo, Listing, Section, Source, TaskChannel, TaskJob};

const PW: &str = "correct horse battery";
const NEW_PW: &str = "another long phrase";

#[derive(Clone, Copy, PartialEq)]
enum State {
    Locked,
    Open,
    Mounted,
}

fn lsblk(state: State) -> String {
    let mapper = |mounts: &str| {
        format!(
            r#","children":[{{"name":"cryptic-vaults_sda1","kname":"dm-0","path":"/dev/mapper/cryptic-vaults_sda1","type":"crypt","size":14000000000,"fstype":"ext4","fsver":"1.0","label":"vault","uuid":"11112222-33","mountpoints":[{mounts}]}}]"#
        )
    };
    let child = match state {
        State::Locked => String::new(),
        State::Open => mapper("null"),
        State::Mounted => mapper(r#""/run/media/ann/vault""#),
    };
    format!(
        r#"{{"blockdevices":[
 {{"name":"sda","kname":"sda","path":"/dev/sda","type":"disk","size":16000000000,"model":"Acme Stick","tran":"usb","pttype":"gpt","children":[
   {{"name":"sda1","kname":"sda1","path":"/dev/sda1","type":"part","size":15000000000,"fstype":"crypto_LUKS","fsver":"2","uuid":"abcd1234-00","pkname":"sda"{child}}}]}},
 {{"name":"sdb","kname":"sdb","path":"/dev/sdb","type":"disk","size":8000000000,"model":"Other","tran":"usb","children":[
   {{"name":"sdb1","kname":"sdb1","path":"/dev/sdb1","type":"part","size":7000000000,"fstype":"ext4","fsver":"1.0","label":"plain","uuid":"ffff0000-11","mountpoints":["/run/media/ann/plain"],"pkname":"sdb"}}]}},
 {{"name":"sdc","kname":"sdc","path":"/dev/sdc","type":"disk","size":4000000000,"model":"Empty","tran":"usb"}},
 {{"name":"nvme0n1","kname":"nvme0n1","path":"/dev/nvme0n1","type":"disk","size":500000000000,"model":"Internal","children":[
   {{"name":"nvme0n1p3","kname":"nvme0n1p3","path":"/dev/nvme0n1p3","type":"part","size":400000000000,"fstype":"ext4","fsver":"1.0","label":"root","mountpoints":["/"],"pkname":"nvme0n1"}}]}}
]}}"#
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

fn sys() -> FakeSys {
    FakeSys::new()
        .with_file("/usr/sbin/mkfs.ext4", "")
        .with_file("/usr/sbin/mkfs.xfs", "")
        .with_file("/usr/sbin/e2label", "")
        .with_file("/sys/class/block/sda1/partition", "1")
        .with_file("/home/ann/vault.luks", "x")
        .with_free("/run/media/ann/plain", 5 << 30)
}

struct Rig {
    app: App,
    runner: Arc<FakeRunner>,
    sys: Arc<FakeSys>,
    clip: FakeClipboard,
    links: FakeLinks,
}

fn rig_with(
    runner: FakeRunner,
    mac: bool,
    source: impl FnOnce(CoreSource) -> Arc<dyn Source>,
) -> Rig {
    let runner = Arc::new(runner);
    let sys = Arc::new(sys());
    let core = CoreSource::new(
        runner.clone(),
        sys.clone(),
        ann(),
        mac,
        "~/cryptic-vaults".into(),
        "/data/cv".into(),
    );
    let clip = FakeClipboard::default();
    let links = FakeLinks::default();
    let mut app = App::new(
        source(core),
        Settings::default(),
        false,
        mac,
        Box::new(clip.clone()),
    )
    .with_links(Box::new(links.clone()));
    app.start();
    settle(&mut app, |a| !a.rows.is_empty());
    Rig {
        app,
        runner,
        sys,
        clip,
        links,
    }
}

fn rig(runner: FakeRunner, mac: bool) -> Rig {
    rig_with(runner, mac, |c| Arc::new(c))
}

fn locked() -> FakeRunner {
    FakeRunner::new().always(&["lsblk"], Output::ok(&lsblk(State::Locked)))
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

fn press(app: &mut App, code: KeyCode) {
    app.key(KeyEvent::new(code, KeyModifiers::NONE));
}

fn ch(app: &mut App, c: char) {
    press(app, KeyCode::Char(c));
}

fn type_str(app: &mut App, s: &str) {
    for c in s.chars() {
        ch(app, c);
    }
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

fn select(app: &mut App, path: &str) {
    app.cursor = app.rows.iter().position(|r| r.path == path).unwrap();
}

fn form(app: &App) -> &tui::form::Form {
    match &app.mode {
        Mode::Form(f) => f,
        _ => panic!("no form is open"),
    }
}

fn is_form(app: &App) -> bool {
    matches!(app.mode, Mode::Form(_))
}

fn focus_field(app: &mut App, key: &str) {
    for _ in 0..20 {
        let at = {
            let f = form(app);
            matches!(f.focused(), Slot::Field(i) if f.fields[i].key == key)
        };
        if at {
            return;
        }
        press(app, KeyCode::Tab);
    }
    panic!("no field {key}");
}

fn task_done(app: &App) -> bool {
    matches!(&app.mode, Mode::Task(t) if t.done)
}

fn back_to_main(app: &mut App) {
    settle(app, |a| matches!(a.mode, Mode::Main));
}

fn no_secret_anywhere(r: &mut Rig, secret: &str) {
    let screen = draw(&mut r.app);
    assert!(!screen.contains(secret), "the screen shows a passphrase");
    assert!(
        !r.app.log_text().contains(secret),
        "the log has a passphrase"
    );
    assert!(
        r.clip.all().iter().all(|c| !c.contains(secret)),
        "a copy has a passphrase"
    );
    if let Mode::Task(t) = &r.app.mode {
        assert!(!t.copy_text().contains(secret));
    }
}

mod forms {
    use super::*;

    #[test]
    fn mount_form_for_a_locked_drive_asks_for_the_passphrase_and_a_folder() {
        // Arrange
        let mut r = rig(locked(), false);
        select(&mut r.app, "/dev/sda1");
        // Act
        ch(&mut r.app, 'm');
        let screen = draw(&mut r.app);
        // Assert
        for want in [
            "Unlock & mount /dev/sda1",
            "Passphrase for /dev/sda1",
            "Mount at (folder is created if missing)",
            "/run/media/ann/abcd1234",
            "Mount",
            "Cancel",
        ] {
            assert!(screen.contains(want), "missing {want:?}\n{screen}");
        }
        assert!(!screen.contains("≈"), "the mount form has no meter");
    }

    #[test]
    fn encrypt_form_shows_the_warning_every_field_and_gates_ok_on_the_typed_path() {
        // Arrange
        let mut r = rig(locked(), false);
        select(&mut r.app, "/dev/sdb");
        // Act
        ch(&mut r.app, 'e');
        let screen = draw(&mut r.app);
        // Assert
        for want in [
            "Encrypt /dev/sdb",
            "Encrypt the WHOLE drive: new partition table + one LUKS2 partition",
            "Drive : /dev/sdb  (7.5G, Other)",
            "Contains: sdb1 ext4",
            "Will unmount: /run/media/ann/plain",
            "ALL DATA ON IT WILL BE PERMANENTLY DESTROYED.",
            "New passphrase (LUKS2 · aes-xts-512 · argon2id)",
            "Repeat passphrase",
            "Filesystem inside",
            "Name / label",
            "Leave it unlocked & mounted when done",
            "Type  /dev/sdb  below to confirm",
        ] {
            assert!(screen.contains(want), "missing {want:?}\n{screen}");
        }
        assert!(!form(&r.app).ok_enabled());
        // Act: type the path in the confirm field
        press(&mut r.app, KeyCode::Down);
        for _ in 0..4 {
            press(&mut r.app, KeyCode::Tab);
        }
        assert_eq!(form(&r.app).focused(), Slot::Confirm);
        type_str(&mut r.app, "/dev/sdb");
        // Assert
        assert!(form(&r.app).ok_enabled());
    }

    #[test]
    fn encrypt_form_checks_the_passphrase_inside_the_form() {
        // Arrange
        let mut r = rig(locked(), false);
        select(&mut r.app, "/dev/sdb");
        ch(&mut r.app, 'e');
        focus_field(&mut r.app, "pw");
        type_str(&mut r.app, "short");
        focus_field(&mut r.app, "label");
        press(&mut r.app, KeyCode::Tab);
        press(&mut r.app, KeyCode::Tab);
        type_str(&mut r.app, "/dev/sdb");
        // Act
        press(&mut r.app, KeyCode::Enter);
        let screen = draw(&mut r.app);
        // Assert
        assert!(is_form(&r.app), "the form stays open");
        assert!(screen.contains("⚠ passphrase must be at least 8 characters"));
        assert!(!screen.contains("short"), "the passphrase is masked");
    }

    #[test]
    fn strength_meter_shows_the_bar_the_verdict_and_the_bits() {
        // Arrange
        let mut r = rig(locked(), false);
        select(&mut r.app, "/dev/sdb");
        ch(&mut r.app, 'e');
        // Act
        type_str(&mut r.app, "abcdefgh");
        let weak = draw(&mut r.app);
        for _ in 0..22 {
            ch(&mut r.app, 'Z');
        }
        let strong = draw(&mut r.app);
        // Assert
        assert!(weak.contains("████░░░░░░░░░░░░ weak ≈37 bits"), "{weak}");
        assert!(strong.contains("strong"), "{strong}");
    }

    #[test]
    fn container_form_has_its_fields_and_the_free_space() {
        // Arrange
        let mut r = rig(locked(), false);
        select(&mut r.app, "/dev/sdb1");
        // Act
        ch(&mut r.app, 'c');
        let opened = draw(&mut r.app);
        // the free space is read off the UI thread and arrives after the form is open
        settle(&mut r.app, |a| {
            form(a)
                .fields
                .iter()
                .any(|f| f.label.contains("(free: 5.0G)"))
        });
        let screen = draw(&mut r.app);
        // Assert
        assert!(opened.contains("(free: …)"), "{opened}");
        for want in [
            "New encrypted container on /run/media/ann/plain",
            "File name (in /run/media/ann/plain)",
            "vault.luks",
            "Size, e.g. 1G or 500M  (free: 5.0G)",
            "New passphrase",
            "Repeat passphrase",
            "Filesystem inside",
            "Pre-fill with random data (slower, hides how full it is)",
            "Create",
        ] {
            assert!(screen.contains(want), "missing {want:?}\n{screen}");
        }
    }

    #[test]
    fn container_without_a_mount_says_to_mount_first() {
        // Arrange
        let mut r = rig(locked(), false);
        select(&mut r.app, "/dev/sda1");
        // Act
        ch(&mut r.app, 'c');
        // Assert
        assert!(r.app.toasts.list.iter().any(
            |t| t.message == "mount the drive first with [m], then create the container on it"
        ));
    }

    fn submit_container(r: &mut Rig, name: &str, size: &str) {
        select(&mut r.app, "/dev/sdb1");
        ch(&mut r.app, 'c');
        focus_field(&mut r.app, "file");
        for _ in 0..20 {
            press(&mut r.app, KeyCode::Backspace);
        }
        type_str(&mut r.app, name);
        focus_field(&mut r.app, "size");
        for _ in 0..5 {
            press(&mut r.app, KeyCode::Backspace);
        }
        type_str(&mut r.app, size);
        focus_field(&mut r.app, "pw");
        type_str(&mut r.app, PW);
        focus_field(&mut r.app, "pw2");
        type_str(&mut r.app, PW);
        press(&mut r.app, KeyCode::Enter);
    }

    #[test]
    fn container_checks_the_size_and_the_name_with_toasts() {
        // Arrange
        let cases = [
            ("a.luks", "lots", "bad size: 'lots' (use e.g. 512M, 10G)"),
            ("a.luks", "16M", "container must be at least 32M"),
            ("a/b", "64M", "give a plain file name"),
            ("  ", "64M", "give a plain file name"),
        ];
        for (name, size, want) in cases {
            let mut r = rig(locked(), false);
            // Act
            submit_container(&mut r, name, size);
            // Assert
            assert!(matches!(r.app.mode, Mode::Main), "{want}");
            assert!(
                r.app.toasts.list.iter().any(|t| t.message == want),
                "{want:?} not toasted"
            );
        }
    }

    #[test]
    fn format_form_has_the_filesystem_the_label_and_the_confirmation() {
        // Arrange
        let mut r = rig(locked(), false);
        select(&mut r.app, "/dev/sdb1");
        // Act
        ch(&mut r.app, 'f');
        let screen = draw(&mut r.app);
        // Assert
        for want in [
            "Format /dev/sdb1",
            "Format partition",
            "Filesystem",
            "Name / label",
            "plain",
            "Type  /dev/sdb1  below to confirm",
            "Format",
        ] {
            assert!(screen.contains(want), "missing {want:?}\n{screen}");
        }
    }

    #[test]
    fn wipe_form_offers_four_methods_and_the_choice_reaches_the_task() {
        // Arrange
        let mut r = rig(locked(), false);
        select(&mut r.app, "/dev/sdb");
        ch(&mut r.app, 'w');
        let first = draw(&mut r.app);
        assert!(first.contains("Quick — erase signatures + first/last 32 MiB"));
        // Act: Discard is the fourth method; the confirm field has the focus first
        press(&mut r.app, KeyCode::BackTab);
        for _ in 0..3 {
            press(&mut r.app, KeyCode::Right);
        }
        let discard = draw(&mut r.app);
        press(&mut r.app, KeyCode::Tab);
        type_str(&mut r.app, "/dev/sdb");
        press(&mut r.app, KeyCode::Enter);
        // Assert
        assert!(discard.contains("Discard — TRIM all blocks (SSD, fast, not forensic)"));
        match &r.app.mode {
            Mode::Task(t) => assert_eq!(t.title, "Wiping /dev/sdb (discard)"),
            _ => panic!("no task"),
        }
        settle(&mut r.app, task_done);
        assert!(r
            .runner
            .argvs()
            .iter()
            .any(|a| a == &["blkdiscard", "-f", "/dev/sdb"]));
    }

    #[test]
    fn attach_form_has_the_file_and_the_passphrase() {
        // Arrange
        let mut r = rig(locked(), false);
        select(&mut r.app, "/dev/sdb1");
        // Act
        ch(&mut r.app, 'a');
        let screen = draw(&mut r.app);
        // Assert
        for want in [
            "Open encrypted container file",
            "Container file",
            "/run/media/ann/plain/vault.luks",
            "Passphrase",
            "Open",
        ] {
            assert!(screen.contains(want), "missing {want:?}\n{screen}");
        }
    }

    #[test]
    fn edit_form_lists_the_names_and_the_passphrase_fields() {
        // Arrange
        let mut r = rig(locked(), false);
        select(&mut r.app, "/dev/sda1");
        // Act
        click_edit_from_the_menu(&mut r.app);
        let screen = draw(&mut r.app);
        // Assert
        for want in [
            "Edit /dev/sda1",
            "Partition name (GPT)",
            "Encrypted volume label (LUKS)",
            "Current passphrase (only to change it)",
            "New passphrase",
            "Repeat new passphrase",
            "Unlock it with m first to rename the filesystem inside.",
            "Save",
        ] {
            assert!(screen.contains(want), "missing {want:?}\n{screen}");
        }
    }

    fn click_edit_from_the_menu(app: &mut App) {
        ch(app, '.');
        let n = tui::keys::menu_items(false, true)
            .iter()
            .position(|i| i.label == "Edit")
            .unwrap();
        for _ in 0..n {
            press(app, KeyCode::Down);
        }
        press(app, KeyCode::Enter);
    }

    #[test]
    fn edit_from_the_panel_button_opens_the_same_form() {
        // Arrange
        let mut r = rig(locked(), false);
        select(&mut r.app, "/dev/sda1");
        ch(&mut r.app, ' ');
        let _ = draw(&mut r.app);
        // Act
        click(&mut r.app, Hit::PanelEdit);
        // Assert
        assert_eq!(form(&r.app).title, "Edit /dev/sda1");
    }

    #[test]
    fn whole_drive_has_nothing_to_edit() {
        // Arrange
        let mut r = rig(locked(), false);
        select(&mut r.app, "/dev/sdc");
        // Act
        ch(&mut r.app, ' ');
        press(&mut r.app, KeyCode::Down);
        press(&mut r.app, KeyCode::Enter);
        // Assert
        assert!(r
            .app
            .toasts
            .list
            .iter()
            .any(|t| t.message
                == "nothing editable here (whole drives have no name; pick a partition)"));
    }

    #[test]
    fn escape_cancels_a_form_and_changes_nothing() {
        // Arrange
        let mut r = rig(locked(), false);
        select(&mut r.app, "/dev/sda1");
        ch(&mut r.app, 'm');
        // Act
        press(&mut r.app, KeyCode::Esc);
        // Assert
        assert!(matches!(r.app.mode, Mode::Main));
        assert!(!r.runner.argvs().iter().any(|a| a[0] == "cryptsetup"));
    }

    #[test]
    fn mouse_presses_buttons_and_toggles_checkboxes() {
        // Arrange
        let mut r = rig(locked(), false);
        select(&mut r.app, "/dev/sdb");
        ch(&mut r.app, 'e');
        let _ = draw(&mut r.app);
        // Act
        click(&mut r.app, Hit::FormSlot(Slot::Field(4)));
        let unchecked = draw(&mut r.app);
        click(&mut r.app, Hit::FormSlot(Slot::Cancel));
        // Assert
        assert!(unchecked.contains("[ ] Leave it unlocked"));
        assert!(matches!(r.app.mode, Mode::Main));
    }

    #[test]
    fn guard_refusals_are_toasts_with_the_python_messages() {
        // Arrange
        let mut r = rig(locked(), false);
        select(&mut r.app, "/dev/nvme0n1p3");
        // Act
        ch(&mut r.app, 'w');
        ch(&mut r.app, 'u');
        // Assert
        let texts: Vec<&str> = r
            .app
            .toasts
            .list
            .iter()
            .map(|t| t.message.as_str())
            .collect();
        assert!(texts.contains(&"/dev/nvme0n1 is your system disk — refusing"));
        assert!(texts.contains(&"refusing to unmount a system volume"));
    }

    #[test]
    fn read_only_mode_refuses_every_action_with_needs_root() {
        // Arrange
        let mut r = rig(locked(), false);
        r.app.readonly = true;
        select(&mut r.app, "/dev/sdb1");
        // Act
        for k in ['m', 'u', 'e', 'c', 'f', 'w', 'a'] {
            ch(&mut r.app, k);
        }
        // Assert
        assert!(matches!(r.app.mode, Mode::Main));
        assert!(r
            .app
            .toasts
            .list
            .iter()
            .all(|t| t.message == "needs root — start cryptic-vaults without --no-sudo"));
    }

    #[test]
    fn already_mounted_and_nothing_to_mount_are_toasts() {
        // Arrange
        let mut r = rig(locked(), false);
        select(&mut r.app, "/dev/sdb1");
        // Act
        ch(&mut r.app, 'm');
        select(&mut r.app, "/dev/sdb");
        ch(&mut r.app, 'u');
        // Assert
        let texts: Vec<&str> = r
            .app
            .toasts
            .list
            .iter()
            .map(|t| t.message.as_str())
            .collect();
        assert!(texts.contains(&"already mounted at /run/media/ann/plain"));
    }
}

mod mount {
    use super::*;

    fn ready_mount(r: &mut Rig) {
        select(&mut r.app, "/dev/sda1");
        ch(&mut r.app, 'm');
        type_str(&mut r.app, PW);
        press(&mut r.app, KeyCode::Enter);
    }

    #[test]
    fn full_flow_form_task_done_close_and_rescan() {
        // Arrange
        let runner = FakeRunner::new().on(
            &["lsblk"],
            vec![
                Ok(Output::ok(&lsblk(State::Locked))),
                // the task reads the drives again before it acts
                Ok(Output::ok(&lsblk(State::Locked))),
                Ok(Output::ok(&lsblk(State::Open))),
                Ok(Output::ok(&lsblk(State::Mounted))),
            ],
        );
        let mut r = rig(runner, false);
        // Act
        ready_mount(&mut r);
        settle(&mut r.app, task_done);
        let screen = draw(&mut r.app);
        back_to_main(&mut r.app);
        settle(&mut r.app, |a| {
            a.rows
                .iter()
                .any(|row| row.cells[7].text.contains("/run/media/ann/vault"))
        });
        // Assert
        assert!(screen.contains("Mounting /dev/sda1"));
        assert!(screen.contains("done"), "{screen}");
        let calls = r.runner.calls();
        let open = calls
            .iter()
            .find(|c| c.argv.get(1).map(String::as_str) == Some("open"))
            .expect("cryptsetup open ran");
        assert!(open.stdin_is(PW.as_bytes()));
        assert!(r.runner.argvs().iter().any(|a| a
            == &[
                "mount",
                "/dev/mapper/cryptic-vaults_sda1",
                "/run/media/ann/abcd1234"
            ]));
        no_secret_anywhere(&mut r, PW);
    }

    #[test]
    fn wrong_passphrase_reopens_the_form_for_the_same_drive_and_counts_attempts() {
        // Arrange
        let runner = locked().on(
            &["cryptsetup", "open"],
            vec![Ok(Output::fail(2, "")), Ok(Output::fail(2, ""))],
        );
        let mut r = rig(runner, false);
        ready_mount(&mut r);
        // The cursor moves away while the task runs.
        select(&mut r.app, "/dev/sdb1");
        // Act
        settle(&mut r.app, is_form);
        let first = draw(&mut r.app);
        type_str(&mut r.app, PW);
        press(&mut r.app, KeyCode::Enter);
        settle(&mut r.app, |a| {
            is_form(a) && !form(a).error.contains("attempt 1")
        });
        let second = draw(&mut r.app);
        // Assert
        assert!(first.contains("Unlock & mount /dev/sda1"), "{first}");
        assert!(first.contains("⚠ Wrong passphrase (attempt 1) — try again"));
        assert!(second.contains("⚠ Wrong passphrase (attempt 2) — try again"));
        assert!(second.contains("Unlock & mount /dev/sda1"));
        no_secret_anywhere(&mut r, PW);
    }

    #[test]
    fn wrong_passphrase_retry_keeps_the_folder_the_user_typed() {
        // Arrange
        let runner = locked().on(&["cryptsetup", "open"], vec![Ok(Output::fail(2, ""))]);
        let mut r = rig(runner, false);
        select(&mut r.app, "/dev/sda1");
        ch(&mut r.app, 'm');
        type_str(&mut r.app, PW);
        focus_field(&mut r.app, "mountpoint");
        for _ in 0..40 {
            press(&mut r.app, KeyCode::Backspace);
        }
        type_str(&mut r.app, "/mnt/my-folder");
        // Act
        press(&mut r.app, KeyCode::Enter);
        settle(&mut r.app, is_form);
        // Assert
        let text = form(&r.app)
            .fields
            .iter()
            .find(|f| f.key == "mountpoint")
            .map(|f| f.edit.text().to_string());
        assert_eq!(text.as_deref(), Some("/mnt/my-folder"));
        assert!(form(&r.app).error.contains("attempt 1"));
    }

    #[test]
    fn mac_wrong_passphrase_retry_keeps_the_mac_note_and_does_not_crash() {
        // Arrange
        let runner = locked().on(&["cryptsetup", "open"], vec![Ok(Output::fail(2, ""))]);
        let mut r = rig(runner, true);
        select(&mut r.app, "/dev/sda1");
        ch(&mut r.app, 'm');
        let first = draw(&mut r.app);
        type_str(&mut r.app, PW);
        // Act
        press(&mut r.app, KeyCode::Enter);
        settle(&mut r.app, is_form);
        let again = draw(&mut r.app);
        // Assert
        assert!(
            first.contains("Appears on the Mac in ~/cryptic-vaults/abcd1234"),
            "{first}"
        );
        assert!(again.contains("Appears on the Mac in ~/cryptic-vaults/abcd1234"));
        assert!(again.contains("Wrong passphrase (attempt 1)"));
        assert!(!again.contains("Mount at"), "no folder field on a Mac");
    }

    #[test]
    fn other_failures_stay_on_the_task_screen_with_the_error() {
        // Arrange
        let runner = locked().on(&["cryptsetup", "open"], vec![Ok(Output::fail(5, "boom"))]);
        let mut r = rig(runner, false);
        // Act
        ready_mount(&mut r);
        settle(&mut r.app, task_done);
        let screen = draw(&mut r.app);
        // Assert
        assert!(
            screen.contains("✘ cryptsetup open failed (exit 5)"),
            "{screen}"
        );
        assert!(screen.contains("failed — see log above"));
        press(&mut r.app, KeyCode::Esc);
        assert!(matches!(r.app.mode, Mode::Main));
    }

    #[test]
    fn escape_does_nothing_until_the_task_is_done() {
        // Arrange
        let (tx, rx) = channel();
        let mut r = rig_with(locked(), false, |c| {
            Arc::new(Gate {
                inner: c,
                gate: Mutex::new(rx),
            })
        });
        ready_mount(&mut r);
        // Act
        press(&mut r.app, KeyCode::Esc);
        let still = matches!(&r.app.mode, Mode::Task(t) if !t.done);
        tx.send(()).unwrap();
        settle(&mut r.app, task_done);
        // Assert
        assert!(still);
    }
}

/// A source whose tasks wait for a signal: a slow cryptsetup.
struct Gate {
    inner: CoreSource,
    gate: Mutex<Receiver<()>>,
}

impl Source for Gate {
    fn devices(&self, show_loops: bool) -> Result<Listing, String> {
        self.inner.devices(show_loops)
    }
    fn details(&self, path: &str) -> Result<Vec<Section>, String> {
        self.inner.details(path)
    }
    fn host(&self) -> HostInfo {
        self.inner.host()
    }
    fn run_task(
        &self,
        job: TaskJob,
        settings: &Settings,
        io: TaskChannel,
    ) -> Result<(), TaskError> {
        if let Ok(g) = self.gate.lock() {
            let _ = g.recv_timeout(Duration::from_secs(10));
        }
        self.inner.run_task(job, settings, io)
    }
}

/// The drives as they were when a form opened, then different when its task reads them again.
mod fresh_drive {
    use super::*;

    const TOUCHING: &[&str] = &[
        "wipefs",
        "blkdiscard",
        "dd",
        "sgdisk",
        "parted",
        "mkfs.ext4",
        "cryptsetup",
        "umount",
    ];
    const CHANGED: &str = "/dev/sdb changed since the form was opened — not touching it";

    /// `lsblk(Locked)` with the first occurrence of `from` replaced by `to`.
    fn edited(from: &str, to: &str) -> Output {
        Output::ok(&lsblk(State::Locked).replacen(from, to, 1))
    }

    fn touched(r: &Rig) -> bool {
        r.runner
            .argvs()
            .iter()
            .any(|a| a.first().is_some_and(|p| TOUCHING.contains(&p.as_str())))
    }

    /// Opens the wipe form for /dev/sdb, confirms it and waits for the task to end.
    fn wipe_sdb(r: &mut Rig) -> String {
        select(&mut r.app, "/dev/sdb");
        ch(&mut r.app, 'w');
        type_str(&mut r.app, "/dev/sdb");
        press(&mut r.app, KeyCode::Enter);
        settle(&mut r.app, task_done);
        draw(&mut r.app)
    }

    #[test]
    fn a_drive_of_another_size_at_the_same_path_fails_the_task_and_runs_nothing() {
        // Arrange
        let runner = FakeRunner::new().on(
            &["lsblk"],
            vec![
                Ok(Output::ok(&lsblk(State::Locked))),
                Ok(edited(
                    r#""size":8000000000,"model":"Other""#,
                    r#""size":9000000000,"model":"Other""#,
                )),
            ],
        );
        let mut r = rig(runner, false);
        // Act
        let screen = wipe_sdb(&mut r);
        // Assert
        assert!(screen.contains(CHANGED), "{screen}");
        assert!(!touched(&r));
    }

    #[test]
    fn a_drive_with_another_serial_fails_the_task_and_runs_nothing() {
        // Arrange
        let with = |serial: &str| {
            edited(
                r#""model":"Other""#,
                &format!(r#""model":"Other","serial":"{serial}""#),
            )
        };
        let runner = FakeRunner::new().on(&["lsblk"], vec![Ok(with("AAA")), Ok(with("BBB"))]);
        let mut r = rig(runner, false);
        // Act
        let screen = wipe_sdb(&mut r);
        // Assert
        assert!(screen.contains(CHANGED), "{screen}");
        assert!(!touched(&r));
    }

    #[test]
    fn a_drive_that_is_gone_fails_the_task_and_runs_nothing() {
        // Arrange
        let gone = Output::ok(r#"{"blockdevices":[]}"#);
        let runner = FakeRunner::new().on(
            &["lsblk"],
            vec![Ok(Output::ok(&lsblk(State::Locked))), Ok(gone)],
        );
        let mut r = rig(runner, false);
        // Act
        let screen = wipe_sdb(&mut r);
        // Assert
        assert!(screen.contains(CHANGED), "{screen}");
        assert!(!touched(&r));
    }

    #[test]
    fn a_drive_that_became_read_only_is_refused_by_the_guard_again() {
        // Arrange
        let runner = FakeRunner::new().on(
            &["lsblk"],
            vec![
                Ok(Output::ok(&lsblk(State::Locked))),
                Ok(edited(r#""model":"Other""#, r#""model":"Other","ro":true"#)),
            ],
        );
        let mut r = rig(runner, false);
        // Act
        let screen = wipe_sdb(&mut r);
        // Assert
        assert!(screen.contains("drive is read-only"), "{screen}");
        assert!(!touched(&r));
    }

    #[test]
    fn a_swapped_partition_is_not_mounted_either() {
        // Arrange
        let runner = FakeRunner::new().on(
            &["lsblk"],
            vec![
                Ok(Output::ok(&lsblk(State::Locked))),
                Ok(edited(r#""size":15000000000"#, r#""size":15000000001"#)),
            ],
        );
        let mut r = rig(runner, false);
        select(&mut r.app, "/dev/sda1");
        ch(&mut r.app, 'm');
        type_str(&mut r.app, PW);
        // Act
        press(&mut r.app, KeyCode::Enter);
        settle(&mut r.app, task_done);
        let screen = draw(&mut r.app);
        // Assert
        assert!(
            screen.contains("/dev/sda1 changed since the form was opened"),
            "{screen}"
        );
        assert!(!touched(&r));
    }

    #[test]
    fn an_unchanged_drive_still_runs_the_task() {
        // Arrange
        let mut r = rig(locked(), false);
        // Act
        let screen = wipe_sdb(&mut r);
        // Assert
        assert!(!screen.contains("changed since the form was opened"));
        assert!(touched(&r));
    }
}

mod never_block {
    use super::*;

    #[test]
    fn keys_still_answer_while_a_slow_task_runs() {
        // Arrange
        let (tx, rx) = channel();
        let mut r = rig_with(locked(), false, |c| {
            Arc::new(Gate {
                inner: c,
                gate: Mutex::new(rx),
            })
        });
        select(&mut r.app, "/dev/sda1");
        ch(&mut r.app, 'm');
        type_str(&mut r.app, PW);
        // Act
        let began = Instant::now();
        press(&mut r.app, KeyCode::Enter);
        ch(&mut r.app, 'y');
        press(&mut r.app, KeyCode::Up);
        ch(&mut r.app, 'c');
        let screen = draw(&mut r.app);
        // Assert: the keys were handled at once, while the task still waits
        assert!(began.elapsed() < Duration::from_secs(1));
        assert!(matches!(&r.app.mode, Mode::Task(t) if !t.done && t.cancelling));
        assert!(screen.contains("cancelling…"));
        assert_eq!(r.clip.all().len(), 1, "y copied the log");
        tx.send(()).unwrap();
        settle(&mut r.app, task_done);
    }
}

mod edit {
    use super::*;

    fn open_edit(r: &mut Rig) {
        select(&mut r.app, "/dev/sda1");
        ch(&mut r.app, ' ');
        press(&mut r.app, KeyCode::Down);
        press(&mut r.app, KeyCode::Enter);
        assert!(is_form(&r.app));
    }

    fn replace(app: &mut App, key: &str, text: &str) {
        focus_field(app, key);
        for _ in 0..40 {
            press(app, KeyCode::Backspace);
        }
        type_str(app, text);
    }

    #[test]
    fn rename_only_closes_by_itself() {
        // Arrange
        let mut r = rig(locked(), false);
        open_edit(&mut r);
        replace(&mut r.app, "partname", "My Stick");
        // Act
        press(&mut r.app, KeyCode::Enter);
        settle(&mut r.app, task_done);
        back_to_main(&mut r.app);
        // Assert
        assert!(r
            .runner
            .argvs()
            .iter()
            .any(|a| a == &["sfdisk", "--part-label", "/dev/sda", "1", "My Stick"]));
    }

    #[test]
    fn passphrase_change_stays_open_after_it_is_done() {
        // Arrange
        let mut r = rig(locked(), false);
        open_edit(&mut r);
        focus_field(&mut r.app, "curpw");
        type_str(&mut r.app, PW);
        focus_field(&mut r.app, "newpw");
        type_str(&mut r.app, NEW_PW);
        focus_field(&mut r.app, "newpw2");
        type_str(&mut r.app, NEW_PW);
        // Act
        press(&mut r.app, KeyCode::Enter);
        settle(&mut r.app, task_done);
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(1100) {
            r.app.pump();
            std::thread::sleep(Duration::from_millis(10));
        }
        // Assert
        assert!(
            matches!(r.app.mode, Mode::Task(_)),
            "it must wait for Close"
        );
        let calls = r.runner.calls();
        let change = calls
            .iter()
            .find(|c| c.argv.get(1).map(String::as_str) == Some("luksChangeKey"))
            .unwrap();
        assert!(change.stdin_is(PW.as_bytes()));
        assert!(change.extra_fd_is(NEW_PW.as_bytes()));
        no_secret_anywhere(&mut r, PW);
        no_secret_anywhere(&mut r, NEW_PW);
    }

    #[test]
    fn wrong_current_passphrase_reopens_the_edit_form() {
        // Arrange
        let runner = locked().on(
            &["cryptsetup", "luksChangeKey"],
            vec![Ok(Output::fail(2, ""))],
        );
        let mut r = rig(runner, false);
        open_edit(&mut r);
        focus_field(&mut r.app, "curpw");
        type_str(&mut r.app, "wrong wrong wrong");
        focus_field(&mut r.app, "newpw");
        type_str(&mut r.app, NEW_PW);
        focus_field(&mut r.app, "newpw2");
        type_str(&mut r.app, NEW_PW);
        // Act
        press(&mut r.app, KeyCode::Enter);
        settle(&mut r.app, is_form);
        let screen = draw(&mut r.app);
        // Assert
        assert!(
            screen.contains("⚠ Current passphrase was wrong — try again"),
            "{screen}"
        );
        assert!(screen.contains("Edit /dev/sda1"));
    }

    #[test]
    fn mismatch_short_and_unchanged_are_toasts() {
        // Arrange
        let mut cases: Vec<(Vec<(&str, &str)>, &str)> = Vec::new();
        cases.push((
            vec![
                ("curpw", PW),
                ("newpw", NEW_PW),
                ("newpw2", "different one"),
            ],
            "new passphrases do not match",
        ));
        cases.push((
            vec![("curpw", PW), ("newpw", "short"), ("newpw2", "short")],
            "enter the current passphrase and a new one of 8+ characters",
        ));
        cases.push((
            vec![("newpw", NEW_PW), ("newpw2", NEW_PW)],
            "enter the current passphrase and a new one of 8+ characters",
        ));
        cases.push((vec![], "nothing changed"));
        for (fills, want) in cases {
            let mut r = rig(locked(), false);
            open_edit(&mut r);
            for (k, v) in fills {
                focus_field(&mut r.app, k);
                type_str(&mut r.app, v);
            }
            // Act
            focus_field(&mut r.app, "curpw");
            press(&mut r.app, KeyCode::Enter);
            // Assert
            assert!(matches!(r.app.mode, Mode::Main), "{want}");
            assert!(
                r.app.toasts.list.iter().any(|t| t.message == want),
                "{want}"
            );
        }
    }
}

mod attach {
    use super::*;

    #[test]
    fn missing_file_fails_the_task_and_a_good_one_opens_with_a_retry() {
        // Arrange
        let runner = locked().on(&["cryptsetup", "open"], vec![Ok(Output::fail(2, ""))]);
        let mut r = rig(runner, false);
        ch(&mut r.app, 'a');
        for _ in 0..10 {
            press(&mut r.app, KeyCode::Backspace);
        }
        type_str(&mut r.app, "/nope.luks");
        focus_field(&mut r.app, "pw");
        type_str(&mut r.app, PW);
        press(&mut r.app, KeyCode::Enter);
        settle(&mut r.app, task_done);
        let missing = draw(&mut r.app).contains("no such file: /nope.luks");
        let no_command = !r
            .runner
            .argvs()
            .iter()
            .any(|a| a.iter().any(|x| x == "cryptsetup"));
        press(&mut r.app, KeyCode::Esc);
        back_to_main(&mut r.app);
        // Act: a real one, written with `~`
        ch(&mut r.app, 'a');
        type_str(&mut r.app, "~/vault.luks");
        focus_field(&mut r.app, "pw");
        type_str(&mut r.app, PW);
        press(&mut r.app, KeyCode::Enter);
        settle(&mut r.app, is_form);
        let screen = draw(&mut r.app);
        // Assert
        assert!(missing && no_command);
        assert!(
            screen.contains("/home/ann/vault.luks"),
            "~ is the user's home\n{screen}"
        );
        assert!(screen.contains("⚠ Wrong passphrase (attempt 1) — try again"));
    }
}

mod attach_off_the_ui_thread {
    use super::*;

    #[test]
    fn a_missing_file_is_found_out_by_the_task_not_while_the_form_submits() {
        // Arrange
        let (tx, rx) = channel();
        let mut r = rig_with(locked(), false, |c| {
            Arc::new(Gate {
                inner: c,
                gate: Mutex::new(rx),
            })
        });
        ch(&mut r.app, 'a');
        for _ in 0..10 {
            press(&mut r.app, KeyCode::Backspace);
        }
        type_str(&mut r.app, "/nope.luks");
        focus_field(&mut r.app, "pw");
        type_str(&mut r.app, PW);
        // Act
        press(&mut r.app, KeyCode::Enter);
        // Assert: a running task screen at once, the answer only when the task has run
        assert!(matches!(&r.app.mode, Mode::Task(t) if !t.done && t.title == "Opening /nope.luks"));
        tx.send(()).unwrap();
        settle(&mut r.app, task_done);
        assert!(draw(&mut r.app).contains("no such file: /nope.luks"));
    }
}

/// Quit asked on a Mac, a task started while the check was still running.
mod quit_during_task {
    use super::*;

    struct Slow {
        inner: CoreSource,
        task_gate: Mutex<Receiver<()>>,
        quit_gate: Mutex<Receiver<()>>,
        quit_checks: AtomicU32,
        tasks: AtomicU32,
    }

    impl Source for Slow {
        fn devices(&self, show_loops: bool) -> Result<Listing, String> {
            self.inner.devices(show_loops)
        }
        fn details(&self, path: &str) -> Result<Vec<Section>, String> {
            self.inner.details(path)
        }
        fn host(&self) -> HostInfo {
            self.inner.host()
        }
        fn quit_check(&self) -> Result<tui::quit_close::Next, String> {
            // Only the first check is slow.
            if self.quit_checks.fetch_add(1, Ordering::SeqCst) == 0 {
                if let Ok(g) = self.quit_gate.lock() {
                    let _ = g.recv_timeout(Duration::from_secs(10));
                }
            }
            self.inner.quit_check()
        }
        fn run_task(
            &self,
            job: TaskJob,
            settings: &Settings,
            io: TaskChannel,
        ) -> Result<(), TaskError> {
            // Only the first task is slow (the later one closes the drives before the app leaves).
            if self.tasks.fetch_add(1, Ordering::SeqCst) == 0 {
                if let Ok(g) = self.task_gate.lock() {
                    let _ = g.recv_timeout(Duration::from_secs(10));
                }
            }
            self.inner.run_task(job, settings, io)
        }
    }

    #[test]
    fn an_answer_that_arrives_mid_task_waits_and_leaves_when_the_task_is_closed() {
        // Arrange: the task fails with a wrong passphrase, so nothing is shared with the Mac
        let (task_tx, task_rx) = channel();
        let (quit_tx, quit_rx) = channel();
        let runner = locked().on(&["cryptsetup", "open"], vec![Ok(Output::fail(2, ""))]);
        let mut r = rig_with(runner, true, |c| {
            Arc::new(Slow {
                inner: c,
                task_gate: Mutex::new(task_rx),
                quit_gate: Mutex::new(quit_rx),
                quit_checks: AtomicU32::new(0),
                tasks: AtomicU32::new(0),
            })
        });
        r.app
            .key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL));
        select(&mut r.app, "/dev/sda1");
        ch(&mut r.app, 'm');
        type_str(&mut r.app, PW);
        press(&mut r.app, KeyCode::Enter);
        // Act: the check answers while the task is still running
        quit_tx.send(()).unwrap();
        settle(&mut r.app, |a| {
            a.toasts
                .list
                .iter()
                .any(|t| t.message.contains("quitting when it's done"))
        });
        // Assert: the running task is still there and the app has not left
        assert!(matches!(&r.app.mode, Mode::Task(t) if !t.done && t.title == "Mounting /dev/sda1"));
        assert!(!r.app.quit);
        task_tx.send(()).unwrap();
        settle(&mut r.app, |a| a.quit);
    }
}

mod paste {
    use super::*;

    fn open_mount_form(r: &mut Rig) {
        select(&mut r.app, "/dev/sda1");
        ch(&mut r.app, 'm');
    }

    #[test]
    fn a_paste_event_goes_into_the_focused_passphrase_box() {
        // Arrange
        let mut r = rig(locked(), false);
        open_mount_form(&mut r);
        // Act
        r.app.paste_event(format!("{PW}\n"));
        // Assert
        assert_eq!(form(&r.app).fields[0].edit.text(), PW);
        assert!(form(&r.app).error.is_empty());
    }

    #[test]
    fn a_paste_longer_than_the_passphrase_room_shows_the_error_and_adds_nothing() {
        // Arrange
        let mut r = rig(locked(), false);
        open_mount_form(&mut r);
        // Act
        r.app.paste_event("x".repeat(2000));
        let screen = draw(&mut r.app);
        // Assert
        assert!(form(&r.app).fields[0].edit.is_empty());
        assert!(
            screen.contains("passphrase too long (max 1024 bytes)"),
            "{screen}"
        );
    }
}

mod settings {
    use super::*;

    fn control(app: &mut App, hit_index: usize) {
        click(app, Hit::Setting(hit_index));
    }

    fn open(r: &mut Rig) {
        ch(&mut r.app, 's');
        assert!(matches!(r.app.mode, Mode::Settings(_)));
    }

    fn index_of(app: &App, c: tui::screens::settings::Control) -> usize {
        match &app.mode {
            Mode::Settings(v) => v.controls.iter().position(|x| *x == c).unwrap(),
            _ => panic!(),
        }
    }

    #[test]
    fn screen_has_every_section() {
        // Arrange
        let mut r = rig(locked(), false);
        // Act
        open(&mut r);
        let mut all = String::new();
        for _ in 0..60 {
            all.push_str(&draw(&mut r.app));
            press(&mut r.app, KeyCode::PageDown);
        }
        // Assert
        for want in [
            "Cryptic Vaults · settings",
            "Check for updates",
            "View Help",
            "Appearance",
            "Theme",
            "Transparent background",
            "Mounting",
            "Default mount folder",
            "{user} is replaced with your user name",
            "Default filesystem",
            "Device list",
            "Show loop devices / containers",
            "Auto-rescan every (seconds, 0 = off)",
            "Saved to /data/cv/settings.json",
            "Back",
            "Save",
            "Security is a right, not a privilege.",
            "The Cryptic™ family",
            "All Cryptic apps",
            "Cryptic Vaults for Android",
            "Buy the dev a coffee!",
            "$1  ",
            "$3  ",
            "$5  ",
            "Apache 2.0 + Commons Clause",
        ] {
            assert!(all.contains(want), "missing {want:?}");
        }
    }

    #[test]
    fn mount_folder_is_hidden_on_a_mac() {
        // Arrange
        let mut r = rig(locked(), true);
        // Act
        open(&mut r);
        let screen = draw(&mut r.app);
        // Assert
        assert!(!screen.contains("Default mount folder"));
        assert!(screen.contains("On a Mac, drives appear in the folder you chose at install"));
    }

    #[test]
    fn save_writes_the_json_and_applies_it() {
        // Arrange
        let mut r = rig(locked(), false);
        open(&mut r);
        let loops = index_of(&r.app, tui::screens::settings::Control::ShowLoops);
        let rescan = index_of(&r.app, tui::screens::settings::Control::Rescan);
        let _ = draw(&mut r.app);
        control(&mut r.app, loops);
        control(&mut r.app, rescan);
        for _ in 0..3 {
            press(&mut r.app, KeyCode::Backspace);
        }
        type_str(&mut r.app, "9");
        // Act
        r.app
            .key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
        settle(&mut r.app, |a| {
            a.toasts.list.iter().any(|t| t.message == "settings saved")
        });
        // Assert
        let json = String::from_utf8(r.sys.written("/data/cv/settings.json").unwrap()).unwrap();
        assert!(json.contains("\"rescan_seconds\": 9"), "{json}");
        assert!(json.contains("\"show_loops\": false"), "{json}");
        assert!(matches!(r.app.mode, Mode::Main));
        assert_eq!(r.app.settings.rescan_seconds, 9);
        assert!(!r.app.settings.show_loops);
    }

    #[test]
    fn back_writes_nothing_but_keeps_the_theme_preview() {
        // Arrange
        let mut r = rig(locked(), false);
        open(&mut r);
        let theme = index_of(&r.app, tui::screens::settings::Control::Theme);
        let _ = draw(&mut r.app);
        // Act
        control(&mut r.app, theme);
        press(&mut r.app, KeyCode::Esc);
        // Assert
        assert!(r.sys.written("/data/cv/settings.json").is_none());
        assert_eq!(r.app.settings.theme, "cryptic-vaults-mocha");
        assert_ne!(
            r.app.theme().name,
            "cryptic-vaults-mocha",
            "the preview stays"
        );
    }

    #[test]
    fn links_open_through_the_links_object_with_the_python_toasts() {
        // Arrange
        let mut r = rig(locked(), false);
        open(&mut r);
        let _ = draw(&mut r.app);
        let updates = index_of(&r.app, tui::screens::settings::Control::Updates);
        // Act
        control(&mut r.app, updates);
        if let Mode::Settings(v) = &mut r.app.mode {
            v.focus_control(tui::screens::settings::Control::Tip(3));
        }
        press(&mut r.app, KeyCode::Enter);
        // Assert
        let opened = r.links.all();
        assert_eq!(
            opened[0],
            "https://github.com/nockesocks/cryptic-vaults/releases/latest"
        );
        assert_eq!(
            opened[1],
            "https://nockesocks.github.io/tip/?amount=3&app=cryptic-vaults"
        );
        let texts: Vec<&str> = r
            .app
            .toasts
            .list
            .iter()
            .map(|t| t.message.as_str())
            .collect();
        assert!(texts.contains(&"opening in your browser — https://github.com/nockesocks/cryptic-vaults/releases/latest"));
        assert!(texts.contains(&"opening in your browser — thank you!"));
    }

    #[test]
    fn help_opens_over_the_settings_and_gives_them_back() {
        // Arrange
        let mut r = rig(locked(), false);
        open(&mut r);
        let _ = draw(&mut r.app);
        let help = index_of(&r.app, tui::screens::settings::Control::Help);
        // Act
        control(&mut r.app, help);
        let in_help = matches!(r.app.mode, Mode::Help(_));
        press(&mut r.app, KeyCode::Esc);
        // Assert
        assert!(in_help);
        assert!(matches!(r.app.mode, Mode::Settings(_)));
    }

    #[test]
    fn gear_click_goes_back() {
        // Arrange
        let mut r = rig(locked(), false);
        open(&mut r);
        let _ = draw(&mut r.app);
        // Act
        click(&mut r.app, Hit::Gear);
        // Assert
        assert!(matches!(r.app.mode, Mode::Main));
    }
}

mod secrets {
    use super::*;

    #[test]
    fn a_passphrase_typed_into_a_form_is_never_drawn_logged_or_copied() {
        // Arrange
        let mut r = rig(locked(), false);
        select(&mut r.app, "/dev/sda1");
        ch(&mut r.app, 'm');
        type_str(&mut r.app, PW);
        // Act
        let screen = draw(&mut r.app);
        ch(&mut r.app, 'y');
        // Assert
        assert!(!screen.contains(PW));
        assert!(screen.contains("•••••••••••••••••••••"));
        assert!(
            r.clip.all().is_empty(),
            "y types into the field, it does not copy"
        );
        no_secret_anywhere(&mut r, PW);
    }
}
