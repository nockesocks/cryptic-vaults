//! The bridge: every 0.25 s it moves requests, drives and shares between the Mac and the container.
//! This file holds its state, the loop and the drive scan; the rest of the work is in `hotplug`, `requests`
//! and `shares`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use cryptic_vaults_core::secret::Secret;
use serde_json::{json, Value};

use crate::access;
use crate::config;
use crate::diskutil;
use crate::error::Error;
use crate::folder;
use crate::host::{Host, UserCmd};
use crate::identity::{self, Identity};
use crate::prefs::Prefs;

/// A drive on the Mac's USB ports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Drive {
    pub identity: Identity,
    /// Why it could not be handed to the VM (shown by the TUI), cleared by the next successful load.
    pub error: Option<String>,
}

pub struct Bridge {
    pub host: Arc<Host>,
    pub smb_password: Secret,
    /// `diskN` → the drive, for every external drive plugged in.
    pub info: BTreeMap<String, Drive>,
    /// `diskN` handed to the VM.
    pub disks: BTreeSet<String>,
    /// Share names mounted on the Mac.
    pub mounted: BTreeSet<String>,
    /// The mount folder, fixed when the bridge starts.
    pub base: PathBuf,
    pub prefs: Prefs,
    /// `diskN` whose raw node was handed to the user for QEMU and not yet given back to root.
    pub chowned: BTreeSet<String>,
    /// `diskN` whose automatic load failed; it is tried again at the next scan.
    pub plug_failed: BTreeSet<String>,
    /// Request files that could not be deleted (logged once).
    pub undeletable_requests: BTreeSet<PathBuf>,
}

/// Locks, carrying on past a poisoned lock: the state is plain data and teardown must still run.
pub fn lock(bridge: &Mutex<Bridge>) -> MutexGuard<'_, Bridge> {
    bridge.lock().unwrap_or_else(|e| e.into_inner())
}

impl Bridge {
    pub fn new(host: Arc<Host>, smb_password: Secret) -> Self {
        let base = folder::mount_folder(host.fs.as_ref(), &host.paths);
        let prefs = Prefs::load(host.fs.as_ref(), &host.paths.prefs);
        Bridge {
            host,
            smb_password,
            info: BTreeMap::new(),
            disks: BTreeSet::new(),
            mounted: BTreeSet::new(),
            base,
            prefs,
            chowned: BTreeSet::new(),
            plug_failed: BTreeSet::new(),
            undeletable_requests: BTreeSet::new(),
        }
    }

    /// Whether the drive loads into the VM by itself.
    pub fn auto(&self, disk: &str) -> bool {
        self.info
            .get(disk)
            .is_none_or(|d| self.prefs.auto(&d.identity.id))
    }

    /// One round: scan for plugged and pulled drives when it is time, then requests, then shares. The first
    /// failure ends the round (the next one retries).
    pub fn round(&mut self, last_scan: &mut Option<Duration>) -> Result<(), Error> {
        let now = self.host.clock.now();
        if last_scan.is_none_or(|last| now.saturating_sub(last) > config::SCAN_INTERVAL) {
            *last_scan = Some(now);
            self.sync_disks()?;
        }
        self.handle_requests()?;
        self.sync_shares()
    }

    /// Logs a failed round. macOS privacy settings get the Full Disk Access advice; the loop carries on.
    pub fn log_failure(&self, error: &Error) {
        if error.is_permission() {
            let advice = access::denied_message_now(&self.host);
            self.host.log.write(&format!("bridge: {error} — {advice}"));
        } else {
            self.host.log.write(&format!("bridge: {error}"));
        }
    }

    /// Plugs in new drives (loading them unless the user said no) and forgets pulled ones. A scan that fails
    /// changes nothing: the drives known so far stay as they are. A drive that fails to load keeps its error
    /// for the TUI and is tried again at the next scan.
    pub fn sync_disks(&mut self) -> Result<(), Error> {
        let now = diskutil::external_disks(&self.host)?;
        let before = self.state_json();
        let retry: Vec<String> = self
            .plug_failed
            .iter()
            .filter(|d| now.contains(*d) && !self.disks.contains(*d) && self.auto(d))
            .cloned()
            .collect();
        let new: Vec<String> = now
            .iter()
            .filter(|d| !self.info.contains_key(*d))
            .cloned()
            .collect();
        for disk in new {
            let identity = identity::usb_identity(&self.host, &disk)?;
            self.prefs.see(&identity.id, &identity.name);
            self.info.insert(
                disk.clone(),
                Drive {
                    identity,
                    error: None,
                },
            );
            if self.auto(&disk) {
                self.auto_plug(&disk);
            }
        }
        for disk in retry {
            self.auto_plug(&disk);
        }
        let gone: Vec<String> = self
            .info
            .keys()
            .filter(|d| !now.contains(*d))
            .cloned()
            .collect();
        for disk in gone {
            if self.disks.contains(&disk) {
                self.unplug(&disk)?;
            }
            self.info.remove(&disk);
            self.plug_failed.remove(&disk);
        }
        if self.state_json() != before {
            self.push_state()?;
        }
        Ok(())
    }

    /// Loads a drive by itself. A failure is logged and shown on the drive (the log hears of each new
    /// message once), and the drive is tried again at the next scan.
    fn auto_plug(&mut self, disk: &str) {
        let previous = self.info.get(disk).and_then(|d| d.error.clone());
        match self.plug(disk) {
            Ok(()) => {
                self.plug_failed.remove(disk);
            }
            Err(e) => {
                let text = e.to_string();
                self.plug_failed.insert(disk.to_string());
                if let Some(drive) = self.info.get_mut(disk) {
                    if previous.as_deref() != Some(text.as_str()) {
                        self.host
                            .log
                            .write(&format!("bridge: loading {disk}: {text}"));
                    }
                    drive.error = Some(text);
                }
            }
        }
    }

    /// The list the TUI shows: one object per drive, in disk order.
    pub fn state_json(&self) -> Value {
        Value::Array(
            self.info
                .iter()
                .map(|(disk, drive)| {
                    json!({
                        "id": drive.identity.id,
                        "name": drive.identity.name,
                        "size": drive.identity.size,
                        "auto": self.prefs.auto(&drive.identity.id),
                        "where": if self.disks.contains(disk) { config::WHERE_VM } else { config::WHERE_MAC },
                        "error": drive.error,
                    })
                })
                .collect(),
        )
    }

    /// Saves the choices and tells the container what is plugged in and where it is.
    pub fn push_state(&self) -> Result<(), Error> {
        self.prefs.save(&self.host)?;
        let mut argv = self
            .host
            .docker(&["exec", "-i", config::CONTAINER, "sh", "-c"]);
        argv.push(config::PUSH_STATE_SCRIPT.to_string());
        let cmd = UserCmd::new(&argv)
            .input(self.state_json().to_string().into_bytes())
            .check(false)
            .deadline(config::DOCKER_EXEC_DEADLINE);
        self.host.as_user(cmd).map(drop)
    }
}

/// The running bridge thread: stop it, and wait (a little) for it to finish.
pub struct BridgeHandle {
    stop: Sender<()>,
    done: Receiver<()>,
    thread: Option<JoinHandle<()>>,
}

impl BridgeHandle {
    /// Asks the loop to end and waits up to `timeout` for it. A loop stuck in a slow command is left behind: the
    /// teardown then waits for the state lock instead.
    pub fn stop_and_join(&mut self, timeout: Duration) {
        let _ = self.stop.send(());
        if self.done.recv_timeout(timeout).is_ok() {
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }
}

/// Runs the loop on its own thread.
pub fn spawn(bridge: Arc<Mutex<Bridge>>) -> BridgeHandle {
    let (stop_tx, stop_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    let thread = thread::spawn(move || {
        run_loop(&bridge, &stop_rx);
        let _ = done_tx.send(());
    });
    BridgeHandle {
        stop: stop_tx,
        done: done_rx,
        thread: Some(thread),
    }
}

fn run_loop(bridge: &Mutex<Bridge>, stop: &Receiver<()>) {
    let mut last_scan = None;
    loop {
        if !matches!(stop.try_recv(), Err(TryRecvError::Empty)) {
            return;
        }
        {
            let mut b = lock(bridge);
            if let Err(e) = b.round(&mut last_scan) {
                b.log_failure(&e); // keep the TUI alive; the next round retries
            }
        }
        match stop.recv_timeout(config::LOOP_INTERVAL) {
            Err(RecvTimeoutError::Timeout) => {}
            _ => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use cryptic_vaults_core::runner::{FakeRunner, Output};

    use super::*;
    use crate::diskutil::fixtures;
    use crate::testkit::{FakeFs, FakeQmp, Kit};

    const STATE_PATH: &str = "/Users/ann/.config/cryptic-vaults/tui/drives.json";

    pub(crate) fn runner_with_stick(disk: &str, serial: &str) -> FakeRunner {
        FakeRunner::new()
            .always(
                &[config::DISKUTIL, "list"],
                Output::ok(&fixtures::list(&[disk])),
            )
            .always(
                &[config::DISKUTIL, "info"],
                Output::ok(&fixtures::info("Flash Drive", 64_000, 512)),
            )
            .always(
                &[config::IOREG],
                Output::ok(&fixtures::ioreg(Some(serial), Some("SanDisk"), disk)),
            )
    }

    pub(crate) fn bridge_for(kit: &Kit) -> Bridge {
        Bridge::new(kit.host.clone(), Secret::from_string("pw".into()))
    }

    mod new {
        use super::*;

        #[test]
        fn reads_the_mount_folder_and_the_saved_choices() {
            // Arrange
            let fs = FakeFs::new()
                .with_file(
                    "/Users/ann/.config/cryptic-vaults/tui/mac.json",
                    r#"{"mount_folder": "~/V"}"#,
                )
                .with_file(STATE_PATH, r#"{"S1": {"auto": false}}"#);
            let kit = Kit::with_fs(FakeRunner::new(), fs);
            // Act
            let b = bridge_for(&kit);
            // Assert
            assert_eq!(b.base, std::path::Path::new("/Users/ann/V"));
            assert!(!b.prefs.auto("S1"));
        }
    }

    mod sync_disks {
        use super::*;

        #[test]
        fn new_stick_is_identified_loaded_and_announced() {
            // Arrange
            let kit = Kit::new(runner_with_stick("disk4", "SER1"));
            let mut b = bridge_for(&kit);
            // Act
            let r = b.sync_disks();
            // Assert
            assert!(r.is_ok(), "{r:?}");
            assert_eq!(b.info["disk4"].identity.id, "SER1");
            assert!(b.disks.contains("disk4"));
            assert_eq!(
                kit.qmp.commands(),
                ["qmp_capabilities", "blockdev-add", "device_add"]
            );
            let push = kit.runner.lines_with("sh").pop().unwrap_or_default();
            assert!(push.contains("exec -i cryptic-vaults sh -c mkdir -p /run/cryptic-vaults"));
            assert!(kit.runner.calls().last().is_some_and(|c| c.stdin_is(
                br#"[{"auto":true,"error":null,"id":"SER1","name":"SanDisk Flash Drive","size":64000,"where":"cryptic-vaults"}]"#
            )));
            assert_eq!(
                b.prefs.0["SER1"].name.as_deref(),
                Some("SanDisk Flash Drive")
            );
        }

        #[test]
        fn drive_the_user_turned_off_stays_on_the_mac() {
            // Arrange
            let fs = FakeFs::new().with_file(STATE_PATH, r#"{"SER1": {"auto": false}}"#);
            let kit = Kit::with_fs(runner_with_stick("disk4", "SER1"), fs);
            let mut b = bridge_for(&kit);
            // Act
            let r = b.sync_disks();
            // Assert
            assert!(r.is_ok());
            assert!(b.disks.is_empty());
            assert_eq!(kit.qmp.connections(), 0);
            assert!(kit.runner.calls().last().is_some_and(|c| c.stdin_is(
                br#"[{"auto":false,"error":null,"id":"SER1","name":"SanDisk Flash Drive","size":64000,"where":"mac"}]"#
            )));
        }

        #[test]
        fn pulled_stick_is_unplugged_and_forgotten() {
            // Arrange
            let kit = Kit::new(runner_with_stick("disk4", "SER1"));
            let mut b = bridge_for(&kit);
            let _ = b.sync_disks();
            let gone = FakeRunner::new().always(
                &[config::DISKUTIL, "list"],
                Output::ok(&fixtures::list(&[])),
            );
            let kit2 = Kit::with_fs_qmp(gone, FakeFs::new(), FakeQmp::new());
            let mut b2 = bridge_for(&kit2);
            b2.info = b.info.clone();
            b2.disks = b.disks.clone();
            // Act
            let r = b2.sync_disks();
            // Assert
            assert!(r.is_ok(), "{r:?}");
            assert!(b2.info.is_empty() && b2.disks.is_empty());
            assert_eq!(kit2.qmp.commands()[1], "device_del");
            assert!(kit2
                .runner
                .calls()
                .last()
                .is_some_and(|c| c.stdin_is(b"[]")));
        }

        #[test]
        fn failing_diskutil_keeps_the_known_drives_and_unplugs_nothing() {
            // Arrange
            let kit = Kit::new(runner_with_stick("disk4", "SER1"));
            let mut b = bridge_for(&kit);
            let _ = b.sync_disks();
            let broken =
                FakeRunner::new().always(&[config::DISKUTIL, "list"], Output::fail(1, "x"));
            let kit2 = Kit::with_fs_qmp(broken, FakeFs::new(), FakeQmp::new());
            let mut b2 = bridge_for(&kit2);
            b2.info = b.info.clone();
            b2.disks = b.disks.clone();
            // Act
            let r = b2.sync_disks();
            // Assert
            assert!(r.is_err());
            assert!(b2.info.contains_key("disk4") && b2.disks.contains("disk4"));
            assert_eq!(kit2.qmp.connections(), 0);
        }

        #[test]
        fn failed_load_keeps_the_error_on_the_drive_and_is_retried_at_the_next_scan() {
            // Arrange
            let qmp = FakeQmp::new().failing("device_add", "Bus not found");
            let kit = Kit::with_fs_qmp(runner_with_stick("disk4", "SER1"), FakeFs::new(), qmp);
            let mut b = bridge_for(&kit);
            // Act
            let first = b.sync_disks();
            let second = b.sync_disks();
            // Assert
            assert!(first.is_ok() && second.is_ok(), "{first:?} {second:?}");
            assert!(b.disks.is_empty());
            assert_eq!(
                b.info["disk4"].error.as_deref(),
                Some("device_add: Bus not found")
            );
            let adds = kit
                .qmp
                .commands()
                .iter()
                .filter(|c| *c == "device_add")
                .count();
            assert_eq!(adds, 2);
            assert_eq!(kit.log_text().matches("Bus not found").count(), 1);
            assert!(kit.runner.calls().iter().any(|c| c.stdin_is(
                br#"[{"auto":true,"error":"device_add: Bus not found","id":"SER1","name":"SanDisk Flash Drive","size":64000,"where":"mac"}]"#
            )));
        }

        #[test]
        fn nothing_changed_pushes_nothing() {
            // Arrange
            let kit = Kit::new(runner_with_stick("disk4", "SER1"));
            let mut b = bridge_for(&kit);
            let _ = b.sync_disks();
            let before = kit.runner.argvs().len();
            // Act
            let r = b.sync_disks();
            // Assert
            assert!(r.is_ok());
            // only the diskutil scan ran again
            assert_eq!(kit.runner.argvs().len(), before + 1);
        }
    }

    mod state_json {
        use super::*;

        #[test]
        fn lists_drives_in_disk_order_with_where_auto_and_error() {
            // Arrange
            let kit = Kit::new(FakeRunner::new());
            let mut b = bridge_for(&kit);
            let id = |i: &str| Identity {
                id: i.into(),
                name: format!("n{i}"),
                size: 5,
                qemu: crate::identity::build_identity(&crate::diskutil::DiskInfo::default(), None)
                    .qemu,
            };
            b.info.insert(
                "disk9".into(),
                Drive {
                    identity: id("B"),
                    error: Some("macOS denied".into()),
                },
            );
            b.info.insert(
                "disk4".into(),
                Drive {
                    identity: id("A"),
                    error: None,
                },
            );
            b.disks.insert("disk4".into());
            b.prefs.set_auto("B", false);
            // Act
            let state = b.state_json();
            // Assert
            assert_eq!(
                state,
                json!([
                    {"id": "A", "name": "nA", "size": 5, "auto": true, "where": "cryptic-vaults", "error": null},
                    {"id": "B", "name": "nB", "size": 5, "auto": false, "where": "mac", "error": "macOS denied"}
                ])
            );
        }
    }

    mod push_state {
        use super::*;

        #[test]
        fn saves_prefs_before_pushing_and_a_failed_push_is_not_an_error() {
            // Arrange
            let runner =
                FakeRunner::new().always(&["/usr/bin/sudo"], Output::fail(1, "no container"));
            let kit = Kit::new(runner);
            let b = bridge_for(&kit);
            // Act
            let r = b.push_state();
            // Assert
            assert!(r.is_ok());
            assert!(kit.fs.has_file(STATE_PATH));
        }

        #[test]
        fn unwritable_prefs_stop_with_the_error_before_any_command() {
            // Arrange
            let fs = FakeFs::new().failing_kind("write", std::io::ErrorKind::PermissionDenied);
            let kit = Kit::with_fs(FakeRunner::new(), fs);
            let b = bridge_for(&kit);
            // Act
            let r = b.push_state();
            // Assert
            assert!(matches!(r, Err(ref e) if e.is_permission()));
            assert!(kit.runner.argvs().is_empty());
        }
    }

    mod round {
        use super::*;

        #[test]
        fn scans_at_most_every_two_seconds_but_handles_requests_every_time() {
            // Arrange
            let kit = Kit::new(FakeRunner::new());
            let mut b = bridge_for(&kit);
            let mut last = None;
            // Act
            let first = b.round(&mut last);
            let again = b.round(&mut last);
            kit.clock.advance(Duration::from_millis(2100));
            let later = b.round(&mut last);
            // Assert
            assert!(first.is_ok() && again.is_ok() && later.is_ok());
            let scans = kit.runner.lines_with("list").len();
            assert_eq!(scans, 2);
        }

        #[test]
        fn a_failing_scan_skips_requests_and_shares_for_that_round() {
            // Arrange
            let fs =
                FakeFs::new().with_file("/Users/ann/.config/cryptic-vaults/tui/ctl/shares/usb", "");
            let runner = FakeRunner::new().always(&[config::DISKUTIL, "list"], Output::ok("junk"));
            let kit = Kit::with_fs(runner, fs);
            let mut b = bridge_for(&kit);
            // Act
            let r = b.round(&mut None);
            // Assert
            assert!(r.is_err());
            assert!(kit.runner.lines_with("mount_smbfs").is_empty());
        }
    }

    mod log_failure {
        use super::*;

        #[test]
        fn plain_error_is_logged_with_a_bridge_prefix() {
            // Arrange
            let kit = Kit::new(FakeRunner::new());
            let b = bridge_for(&kit);
            // Act
            b.log_failure(&Error::Other("boom".into()));
            // Assert
            assert_eq!(kit.log_text(), "2026-01-02 03:04:05 bridge: boom\n");
        }

        #[test]
        fn permission_error_adds_the_full_disk_access_advice() {
            // Arrange
            let kit = Kit::new(FakeRunner::new());
            let b = bridge_for(&kit);
            let e = Error::io(
                "write",
                std::io::Error::from(std::io::ErrorKind::PermissionDenied),
            );
            // Act
            b.log_failure(&e);
            // Assert
            let log = kit.log_text();
            assert!(
                log.contains("bridge: write: ")
                    && log.contains(" — macOS denied access to the drive.")
            );
        }
    }

    mod spawn {
        use super::*;

        #[test]
        fn loop_runs_rounds_and_stops_when_asked() {
            // Arrange
            let kit = Kit::new(FakeRunner::new());
            let bridge = Arc::new(Mutex::new(bridge_for(&kit)));
            // Act
            let mut handle = spawn(bridge.clone());
            std::thread::sleep(Duration::from_millis(60));
            handle.stop_and_join(Duration::from_secs(5));
            // Assert
            assert!(handle.thread.is_none(), "the thread was joined");
            assert!(!kit.runner.lines_with("list").is_empty());
        }
    }
}
