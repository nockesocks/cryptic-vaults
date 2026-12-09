//! Closing up, in this order: reset the terminal, stop the bridge, force-release shares, close what the TUI left
//! open in the VM, detach the disks, remove the container, stop the VM. Each step stands alone: one that fails is
//! logged and the rest still run, because a VM left running holds 4 GB.

use std::sync::Mutex;

use crate::bridge::{lock, Bridge};
use crate::colima;
use crate::compose;
use crate::config;
use crate::error::Error;
use crate::host::{Host, UserCmd};
use crate::ports::Out;

/// Only matters if the TUI died: unmounts and closes what is left in the VM's kernel.
pub fn close_all_in_vm(host: &Host) -> Result<(), Error> {
    let mut argv = host.docker(&["exec", config::CONTAINER, "sh", "-c"]);
    argv.push(config::CLOSE_ALL_SCRIPT.to_string());
    let cmd = UserCmd::new(&argv)
        .check(false)
        .deadline(config::DOCKER_EXEC_DEADLINE);
    host.as_user(cmd).map(drop)
}

fn note(host: &Host, step: &str, result: Result<(), Error>) {
    if let Err(e) = result {
        host.log.write(&format!("closing up: {step}: {e}"));
    }
}

/// The user's terminal back as it was: mouse and paste modes off, main screen, cursor shown.
fn reset_terminal(host: &Host) {
    if host.console.stdout_is_tty() {
        host.console.raw(config::TERM_RESET);
        let result = host.interactive.run(
            &[config::STTY.to_string(), "sane".to_string()],
            Out::Inherit,
        );
        note(
            host,
            "stty",
            result.map(drop).map_err(|e| Error::io("stty sane", e)),
        );
    }
}

/// Closing up after a start that failed: there is no TUI, bridge, share or disk yet, so only what the start may
/// have left behind goes: the container (when it was being started) and the VM.
pub fn abort_start(host: &Host, container_started: bool) {
    reset_terminal(host);
    host.console.say(config::MSG_CLOSING);
    if container_started {
        note(host, "remove container", compose::down(host));
    }
    note(host, "stop VM", colima::stop(host));
    host.console.say(config::MSG_DONE);
}

/// Runs the whole sequence. `stop_bridge` asks the loop to end and waits for it (up to 5 s).
pub fn teardown(host: &Host, bridge: &Mutex<Bridge>, stop_bridge: &mut dyn FnMut()) {
    reset_terminal(host);
    host.console.say(config::MSG_CLOSING);
    stop_bridge();
    {
        let mut b = lock(bridge);
        let left: Vec<String> = b.mounted.iter().cloned().collect(); // only left over if the TUI died
        for name in left {
            note(host, "release", b.release(&name, true).map(drop));
        }
    }
    note(host, "close in VM", close_all_in_vm(host));
    {
        let mut b = lock(bridge);
        let attached: Vec<String> = b.disks.iter().cloned().collect(); // detached, so the next run sees it without a replug
        for disk in attached {
            note(host, "unplug", b.unplug(&disk));
        }
        let left: Vec<String> = b.chowned.iter().cloned().collect(); // handed over, never detached
        for disk in left {
            note(host, "give back", b.give_back(&disk));
        }
    }
    note(host, "remove container", compose::down(host));
    note(host, "stop VM", colima::stop(host));
    host.console.say(config::MSG_DONE);
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use cryptic_vaults_core::runner::{FakeRunner, Output};
    use cryptic_vaults_core::secret::Secret;

    use super::*;
    use crate::testkit::{FakeFs, FakeQmp, Kit};

    const BASE: &str = "/Users/ann/cryptic-vaults";

    /// A bridge that still holds a share (b) and two disks, as after the TUI died.
    fn leftover(kit: &Kit) -> Mutex<Bridge> {
        let mut b = Bridge::new(kit.host.clone(), Secret::from_string("pw".into()));
        b.mounted.insert("b".into());
        b.mounted.insert("a".into());
        b.disks.insert("disk5".into());
        b.disks.insert("disk4".into());
        Mutex::new(b)
    }

    fn kit_with_mounts() -> Kit {
        let fs = FakeFs::new()
            .with_mount(&format!("{BASE}/a"))
            .with_mount(&format!("{BASE}/b"));
        Kit::with_fs_qmp(FakeRunner::new(), fs, FakeQmp::new())
    }

    /// The events of the teardown, shortened to what the order test cares about.
    fn steps(kit: &Kit) -> Vec<String> {
        kit.rec
            .events()
            .into_iter()
            .filter_map(|e| {
                if let Some(msg) = e.strip_prefix("say: ") {
                    return Some(format!("say {msg}"));
                }
                if e.starts_with("raw: ") {
                    return Some("terminal reset".into());
                }
                if e.contains("/sbin/umount -f") {
                    return Some(format!("umount -f {}", e.rsplit('/').next().unwrap_or("")));
                }
                if e.contains("cryptsetup close") {
                    return Some("close in vm".into());
                }
                if e.starts_with("qmp: device_del") {
                    return Some("device_del".into());
                }
                if e.ends_with("compose -f /opt/cv/docker/compose.yml down") {
                    return Some("compose down".into());
                }
                if e.ends_with("colima stop cryptic-vaults") {
                    return Some("colima stop".into());
                }
                if e.starts_with("tty: /bin/stty") {
                    return Some("stty sane".into());
                }
                if e == "stop bridge" {
                    return Some(e);
                }
                None
            })
            .collect()
    }

    mod teardown {
        use super::*;

        #[test]
        fn runs_every_step_in_the_documented_order() {
            // Arrange
            let kit = kit_with_mounts();
            kit.console.tty(true, true);
            let bridge = leftover(&kit);
            let rec = kit.rec.clone();
            // Act
            teardown(&kit.host, &bridge, &mut || rec.push("stop bridge".into()));
            // Assert
            assert_eq!(
                steps(&kit),
                [
                    "terminal reset",
                    "stty sane",
                    "say closing up",
                    "stop bridge",
                    "umount -f a",
                    "umount -f b",
                    "close in vm",
                    "device_del",
                    "device_del",
                    "compose down",
                    "colima stop",
                    "say done",
                ]
            );
            let b = lock(&bridge);
            assert!(b.mounted.is_empty() && b.disks.is_empty());
        }

        #[test]
        fn terminal_is_left_alone_when_stdout_is_not_a_terminal() {
            // Arrange
            let kit = Kit::new(FakeRunner::new());
            let bridge = leftover(&kit);
            // Act
            teardown(&kit.host, &bridge, &mut || {});
            // Assert
            let s = steps(&kit);
            assert!(
                !s.contains(&"terminal reset".to_string()) && !s.contains(&"stty sane".to_string())
            );
            assert_eq!(s.first().map(String::as_str), Some("say closing up"));
        }

        #[test]
        fn the_terminal_reset_text_is_the_python_one() {
            // Arrange
            let kit = Kit::new(FakeRunner::new());
            kit.console.tty(true, true);
            let bridge = leftover(&kit);
            // Act
            teardown(&kit.host, &bridge, &mut || {});
            // Assert
            assert!(kit.rec.events().contains(&"raw: \x1b[?1000l\x1b[?1003l\x1b[?1015l\x1b[?1006l\x1b[?1004l\x1b[?2004l\x1b[?1049l\x1b[?25h".to_string()));
        }

        #[test]
        fn a_failing_step_is_logged_and_the_rest_still_run() {
            // Arrange
            let qmp = FakeQmp::new().refusing(std::io::ErrorKind::ConnectionRefused);
            let kit = Kit::with_fs_qmp(FakeRunner::new(), FakeFs::new(), qmp);
            let bridge = leftover(&kit);
            // Act
            teardown(&kit.host, &bridge, &mut || {});
            // Assert
            let s = steps(&kit);
            assert!(s.ends_with(&[
                "compose down".to_string(),
                "colima stop".to_string(),
                "say done".to_string()
            ]));
            assert_eq!(kit.log_text().matches("closing up: unplug").count(), 2);
        }

        #[test]
        fn a_busy_share_stays_and_the_rest_still_runs() {
            // Arrange
            let runner = FakeRunner::new().always(
                &[
                    "/usr/bin/sudo",
                    "-u",
                    "ann",
                    "/usr/bin/env",
                    "HOME=/Users/ann",
                    "USER=ann",
                    "PATH=/opt/homebrew/bin:/usr/bin",
                    "/sbin/umount",
                ],
                Output::fail(1, "busy"),
            );
            let fs = FakeFs::new().with_mount(&format!("{BASE}/a"));
            let kit = Kit::with_fs_qmp(runner, fs, FakeQmp::new());
            let bridge = leftover(&kit);
            // Act
            teardown(&kit.host, &bridge, &mut || {});
            // Assert
            assert!(lock(&bridge).mounted.contains("a"));
            assert!(steps(&kit).contains(&"colima stop".to_string()));
        }

        #[test]
        fn a_disk_handed_over_but_never_attached_is_given_back() {
            // Arrange
            let fs = FakeFs::new().with_file("/dev/rdisk7", "");
            let kit = Kit::with_fs_qmp(FakeRunner::new(), fs, FakeQmp::new());
            let mut b = Bridge::new(kit.host.clone(), Secret::from_string("pw".into()));
            b.chowned.insert("disk7".into());
            let bridge = Mutex::new(b);
            // Act
            teardown(&kit.host, &bridge, &mut || {});
            // Assert
            assert_eq!(kit.fs.ops(), ["chown /dev/rdisk7 Some(0) None"]);
            assert!(lock(&bridge).chowned.is_empty());
        }

        #[test]
        fn abort_start_removes_the_container_only_when_it_was_started_and_stops_the_vm() {
            // Arrange
            let a = Kit::new(FakeRunner::new());
            let b = Kit::new(FakeRunner::new());
            // Act
            abort_start(&a.host, false);
            abort_start(&b.host, true);
            // Assert
            assert_eq!(steps(&a), ["say closing up", "colima stop", "say done"]);
            assert_eq!(
                steps(&b),
                ["say closing up", "compose down", "colima stop", "say done"]
            );
        }

        #[test]
        fn no_leftovers_is_just_the_container_and_the_vm() {
            // Arrange
            let kit = Kit::new(FakeRunner::new());
            let bridge = Mutex::new(Bridge::new(
                kit.host.clone(),
                Secret::from_string("pw".into()),
            ));
            // Act
            teardown(&kit.host, &bridge, &mut || {});
            // Assert
            assert_eq!(
                steps(&kit),
                [
                    "say closing up",
                    "close in vm",
                    "compose down",
                    "colima stop",
                    "say done"
                ]
            );
            assert_eq!(kit.qmp.connections(), 0);
            let _ = Arc::strong_count(&kit.host);
        }
    }

    mod close_all_in_vm {
        use super::*;

        #[test]
        fn execs_the_cleanup_script_in_the_container_without_failing_on_its_exit() {
            // Arrange
            let runner = FakeRunner::new().always(&["/usr/bin/sudo"], Output::fail(1, ""));
            let kit = Kit::new(runner);
            // Act
            let r = close_all_in_vm(&kit.host);
            // Assert
            assert!(r.is_ok());
            let argv = &kit.runner.argvs()[0];
            assert!(argv
                .windows(4)
                .any(|w| w == ["exec", "cryptic-vaults", "sh", "-c"]));
            assert_eq!(
                argv.last().map(String::as_str),
                Some(config::CLOSE_ALL_SCRIPT)
            );
            assert!(config::CLOSE_ALL_SCRIPT.starts_with("for m in /media/*; do mountpoint -q \"$m\" && umount \"$m\"; done; for d in /dev/mapper/cryptic-vaults_*;"));
            assert!(config::CLOSE_ALL_SCRIPT.ends_with("cryptsetup close \"${d##*/}\"; done; true"));
        }
    }
}
