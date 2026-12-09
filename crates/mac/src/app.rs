//! The run: prepare the folders, check disk access, boot the VM, start the container and the bridge, run the TUI
//! in the container, then close up. Also the installer's `--build`.

use std::sync::{Arc, Mutex};

use cryptic_vaults_core::config as core_config;
use cryptic_vaults_core::secret::Secret;

use crate::access;
use crate::bridge::{self, Bridge};
use crate::colima;
use crate::compose;
use crate::config;
use crate::error::Error;
use crate::folder;
use crate::host::{Host, UserCmd};
use crate::ports::Out;
use crate::teardown;

/// The installer's step: build the image once, so the first run starts quickly, then stop the VM again.
pub fn build(host: &Host) -> Result<(), Error> {
    colima::start(host, config::MSG_BUILD_VM)?;
    colima::check_dns(host)?;
    compose::build(host)?;
    host.console.say(config::MSG_IMAGE_BUILT);
    colima::stop(host)
}

/// Creates the config and `ctl` folders as the user, refuses any that is a link or not the user's, and removes the share and request files an earlier run left.
pub fn prepare(host: &Host) -> Result<(), Error> {
    let p = &host.paths;
    for dir in [&p.config, &p.ctl, &p.shares, &p.requests] {
        host.as_user(UserCmd::new(&[config::MKDIR, "-p", &dir.to_string_lossy()]))?;
    }
    // Root works in these folders from here on: each must be a real folder of the user's, not a link to
    // somewhere else (a link would make the clearing below, and later the request handling, act on it).
    let uid = host.session.user.uid;
    for dir in [&p.config, &p.ctl, &p.shares, &p.requests] {
        host.fs
            .check_private_dir(dir, uid)
            .map_err(|e| Error::Other(config::msg_unsafe_folder(dir, &e.to_string())))?;
    }
    for dir in [&p.shares, &p.requests] {
        let names = host
            .fs
            .list(dir)
            .map_err(|e| Error::io(format!("reading {}", dir.display()), e))?;
        for name in names {
            let path = dir.join(name);
            host.fs
                .remove_file(&path)
                .map_err(|e| Error::io(format!("removing {}", path.display()), e))?;
        }
    }
    Ok(())
}

/// The TUI, started inside the container on this terminal. The container is its own little Linux: it runs as
/// the user `cryptic-vaults` and learns where the Mac's mount folder is from its environment.
pub fn tui_command(host: &Host) -> UserCmd {
    let s = &host.session;
    let term = format!("TERM={}", s.term.as_deref().unwrap_or(config::DEFAULT_TERM));
    let colorterm = format!(
        "COLORTERM={}",
        s.colorterm.as_deref().unwrap_or(config::DEFAULT_COLORTERM)
    );
    let shown = folder::display_folder(
        &folder::mount_folder(host.fs.as_ref(), &host.paths),
        &host.paths.home,
    );
    let mac_folder = format!("{}={shown}", config::ENV_MAC_FOLDER);
    let host_kind = format!("{}={}", core_config::ENV_HOST, core_config::ENV_HOST_MAC);
    let sudo_user = format!("{}={}", core_config::ENV_SUDO_USER, config::CONTAINER_USER);
    let argv = host.docker(&[
        "exec",
        "-it",
        "-e",
        &term,
        "-e",
        &colorterm,
        "-e",
        &host_kind,
        "-e",
        &mac_folder,
        "-e",
        &sudo_user,
        config::CONTAINER,
        config::CONTAINER_BINARY,
    ]);
    UserCmd::new(&argv).check(false)
}

/// The whole session. Returns the exit code (1 when the user declined to go on without disk access). A failure
/// before the bridge starts is returned as is; once the TUI has run, the closing-up always happens.
pub fn run(host: &Arc<Host>, smb_password: Secret, root_share: bool) -> Result<i32, Error> {
    prepare(host)?;
    if !access::check_disk_access(host) {
        return Ok(1);
    }
    if let Err(e) = colima::start(host, config::MSG_START_VM) {
        teardown::abort_start(host, false); // the VM may be half up
        return Err(e);
    }
    if root_share {
        host.console.say(config::MSG_ROOT_SHARE);
    }
    if let Err(e) = compose::up(host, &smb_password, root_share) {
        teardown::abort_start(host, true);
        return Err(e);
    }
    let bridge = Arc::new(Mutex::new(Bridge::new(host.clone(), smb_password)));
    let mut handle = bridge::spawn(bridge.clone());
    host.console.ignore_interrupt(); // Ctrl+C belongs to the TUI
    let outcome = host.as_user_tty(tui_command(host), Out::Inherit);
    teardown::teardown(host, &bridge, &mut || {
        handle.stop_and_join(config::BRIDGE_JOIN_TIMEOUT)
    });
    outcome.map(|_| 0)
}

/// The folder that holds this program: the install puts `docker/` beside it.
pub fn app_dir() -> std::io::Result<std::path::PathBuf> {
    let exe = std::env::current_exe()?.canonicalize()?;
    exe.parent()
        .map(std::path::Path::to_path_buf)
        .ok_or_else(|| std::io::Error::other("this program has no folder"))
}

/// Whether this process is root.
pub fn running_as_root() -> bool {
    rustix::process::geteuid().is_root()
}

#[cfg(test)]
mod tests {
    use cryptic_vaults_core::runner::{FakeRunner, Output};

    use super::*;
    use crate::testkit::{FakeFs, FakeQmp, Kit};

    const CONFIG: &str = "/Users/ann/.config/cryptic-vaults/tui";

    fn pw() -> Secret {
        Secret::from_string("pw".into())
    }

    mod prepare {
        use super::*;

        #[test]
        fn creates_the_four_folders_as_the_user_and_clears_old_files() {
            // Arrange
            let fs = FakeFs::new()
                .with_file(&format!("{CONFIG}/ctl/shares/old"), "")
                .with_file(&format!("{CONFIG}/ctl/requests/1.json"), "{}")
                .with_file(&format!("{CONFIG}/ctl/requests/keep.tmp"), "")
                .with_file(&format!("{CONFIG}/drives.json"), "{}");
            let kit = Kit::with_fs(FakeRunner::new(), fs);
            // Act
            let r = prepare(&kit.host);
            // Assert
            assert!(r.is_ok());
            let mkdirs: Vec<String> = kit
                .runner
                .argvs()
                .iter()
                .map(|a| a[a.len() - 1].clone())
                .collect();
            assert_eq!(
                mkdirs,
                [
                    CONFIG.to_string(),
                    format!("{CONFIG}/ctl"),
                    format!("{CONFIG}/ctl/shares"),
                    format!("{CONFIG}/ctl/requests")
                ]
            );
            assert!(!kit.fs.has_file(&format!("{CONFIG}/ctl/shares/old")));
            assert!(!kit.fs.has_file(&format!("{CONFIG}/ctl/requests/1.json")));
            assert!(!kit.fs.has_file(&format!("{CONFIG}/ctl/requests/keep.tmp")));
            assert!(kit.fs.has_file(&format!("{CONFIG}/drives.json")));
        }

        #[test]
        fn failing_mkdir_is_a_step_error() {
            // Arrange
            let runner = FakeRunner::new()
                .always(&["/usr/bin/sudo"], Output::fail(1, "Read-only file system"));
            let kit = Kit::new(runner);
            // Act
            let r = prepare(&kit.host);
            // Assert
            assert!(matches!(r, Err(Error::Step(ref s)) if s.detail == "Read-only file system"));
        }

        #[test]
        fn a_folder_that_is_a_link_or_not_the_users_stops_the_run_and_deletes_nothing() {
            // Arrange
            for bad in ["", "/ctl", "/ctl/shares", "/ctl/requests"] {
                let path = format!("{CONFIG}{bad}");
                let fs = FakeFs::new()
                    .with_file(&format!("{CONFIG}/ctl/requests/1.json"), "{}")
                    .with_file(&format!("{CONFIG}/ctl/shares/old"), "")
                    .with_bad_dir(&path, "it is a symbolic link");
                let kit = Kit::with_fs(FakeRunner::new(), fs);
                // Act
                let r = prepare(&kit.host);
                // Assert
                let text = r.err().map(|e| e.to_string()).unwrap_or_default();
                assert!(
                    text.contains(&path) && text.contains("symbolic link"),
                    "{text}"
                );
                assert!(kit.fs.ops().is_empty(), "{path}");
            }
        }

        #[test]
        fn file_that_cannot_be_removed_is_an_error() {
            // Arrange
            let fs = FakeFs::new()
                .with_file(&format!("{CONFIG}/ctl/shares/old"), "")
                .failing("remove_file");
            let kit = Kit::with_fs(FakeRunner::new(), fs);
            // Act / Assert
            assert!(prepare(&kit.host).is_err());
        }
    }

    mod tui_command {
        use super::*;

        #[test]
        fn execs_the_rust_binary_with_terminal_host_and_folder_variables() {
            // Arrange
            let kit = Kit::with_session(FakeRunner::new(), |s| {
                s.term = Some("screen-256color".into());
                s.colorterm = Some("24bit".into());
            });
            // Act
            let cmd = tui_command(&kit.host);
            // Assert
            assert!(!cmd.check);
            let argv = kit.host.user_argv(&cmd);
            let from = argv.iter().position(|w| w == "exec").unwrap_or(0);
            assert_eq!(
                argv[from..],
                [
                    "exec",
                    "-it",
                    "-e",
                    "TERM=screen-256color",
                    "-e",
                    "COLORTERM=24bit",
                    "-e",
                    "CRYPTIC_VAULTS_HOST=macos",
                    "-e",
                    "CRYPTIC_VAULTS_MAC_FOLDER=~/cryptic-vaults",
                    "-e",
                    "SUDO_USER=cryptic-vaults",
                    "cryptic-vaults",
                    "/app/cryptic-vaults"
                ]
            );
            assert!(!argv.iter().any(|w| w.contains("python")));
        }

        #[test]
        fn terminal_defaults_apply_when_the_environment_said_nothing() {
            // Arrange
            let kit = Kit::new(FakeRunner::new());
            // Act
            let argv = kit.host.user_argv(&tui_command(&kit.host));
            // Assert
            assert!(argv.contains(&"TERM=xterm-256color".to_string()));
            assert!(argv.contains(&"COLORTERM=truecolor".to_string()));
        }

        #[test]
        fn the_mount_folder_from_mac_json_is_shown_with_a_tilde() {
            // Arrange
            let fs = FakeFs::new().with_file(
                &format!("{CONFIG}/mac.json"),
                r#"{"mount_folder": "~/Drives"}"#,
            );
            let kit = Kit::with_fs(FakeRunner::new(), fs);
            // Act
            let argv = kit.host.user_argv(&tui_command(&kit.host));
            // Assert
            assert!(argv.contains(&"CRYPTIC_VAULTS_MAC_FOLDER=~/Drives".to_string()));
        }
    }

    mod build {
        use super::*;

        #[test]
        fn starts_the_vm_builds_the_image_and_stops_the_vm() {
            // Arrange
            let kit = Kit::new(FakeRunner::new());
            // Act
            let r = build(&kit.host);
            // Assert
            assert!(r.is_ok());
            let events = kit.rec.events();
            assert_eq!(
                events[0],
                "say: building the Cryptic Vaults image in its VM; this doesn't start the app"
            );
            assert!(events[1].contains("colima start cryptic-vaults"));
            assert!(events[2].contains("getent hosts registry-1.docker.io"));
            assert!(events[3].ends_with("compose -f /opt/cv/docker/compose.yml build"));
            assert_eq!(events[4], "say: image built; stopping the VM");
            assert!(events[5].ends_with("colima stop cryptic-vaults"));
        }

        #[test]
        fn a_vm_that_cannot_resolve_names_never_reaches_compose_build() {
            let runner = FakeRunner::new().always(
                &[
                    "/usr/bin/sudo",
                    "-u",
                    "ann",
                    "/usr/bin/env",
                    "HOME=/Users/ann",
                    "USER=ann",
                    "PATH=/opt/homebrew/bin:/usr/bin",
                    "colima",
                    "ssh",
                ],
                Output::fail(2, ""),
            );
            let kit = Kit::new(runner);
            let r = build(&kit.host);
            assert!(matches!(r, Err(Error::Other(_))));
            let events = kit.rec.events();
            assert!(!events.iter().any(|e| e.contains("compose")));
            assert!(events
                .last()
                .unwrap()
                .ends_with("colima stop cryptic-vaults"));
        }

        #[test]
        fn a_failed_build_stops_there_without_stopping_the_vm_message() {
            // Arrange
            let kit = Kit::new(FakeRunner::new());
            kit.interactive.script(&[0, 3]);
            // Act
            let r = build(&kit.host);
            // Assert
            assert!(matches!(r, Err(Error::Step(ref s)) if s.code == 3));
            assert!(!kit
                .rec
                .events()
                .iter()
                .any(|e| e.starts_with("say: image built")));
        }
    }

    mod run {
        use super::*;

        fn key_events(kit: &Kit) -> Vec<String> {
            kit.rec
                .events()
                .into_iter()
                .filter(|e| {
                    e.starts_with("say:")
                        || e.starts_with("ignore")
                        || e.starts_with("tty:")
                        || e.ends_with("compose -f /opt/cv/docker/compose.yml down")
                        || e.ends_with("colima stop cryptic-vaults")
                        || e.contains("cryptsetup close")
                })
                .map(|e| {
                    if e.contains("/app/cryptic-vaults") {
                        "tui".to_string()
                    } else if e.contains("colima start") {
                        "colima start".to_string()
                    } else if e.contains("--force-recreate") {
                        "compose up".to_string()
                    } else if e.contains("cryptsetup close") {
                        "close in vm".to_string()
                    } else if e.contains(" down") {
                        "compose down".to_string()
                    } else if e.contains("colima stop") {
                        "colima stop".to_string()
                    } else {
                        e
                    }
                })
                .collect()
        }

        #[test]
        fn a_whole_session_goes_prepare_boot_up_tui_then_closes_up_in_order() {
            // Arrange
            let kit = Kit::with_fs_qmp(FakeRunner::new(), FakeFs::new(), FakeQmp::new());
            // Act
            let r = run(&kit.host, pw(), true);
            // Assert
            assert_eq!(r.ok(), Some(0));
            assert_eq!(
                key_events(&kit),
                [
                    "say: starting the Cryptic Vaults VM", "colima start",
                    "say: root share on: anything running as you can read and change every file on a mounted drive",
                    "compose up", "ignore interrupt", "tui",
                    "say: closing up", "close in vm", "compose down", "colima stop", "say: done",
                ]
            );
        }

        #[test]
        fn declining_to_go_on_without_disk_access_stops_before_the_vm_with_exit_one() {
            // Arrange
            let fs = FakeFs::new().probing(Some(std::io::ErrorKind::PermissionDenied));
            let kit = Kit::with_fs(FakeRunner::new(), fs);
            kit.console.tty(true, true);
            kit.console.answer("n\n");
            // Act
            let r = run(&kit.host, pw(), false);
            // Assert
            assert_eq!(r.ok(), Some(1));
            assert!(kit.interactive.calls().is_empty());
        }

        #[test]
        fn failure_to_boot_the_vm_is_returned_and_nothing_else_starts() {
            // Arrange
            let kit = Kit::new(FakeRunner::new());
            kit.interactive.script(&[1]);
            // Act
            let r = run(&kit.host, pw(), false);
            // Assert
            assert!(matches!(r, Err(Error::Step(ref s)) if s.code == 1));
            assert_eq!(kit.interactive.calls().len(), 1);
        }

        #[test]
        fn a_failed_vm_start_still_stops_the_vm() {
            // Arrange
            let kit = Kit::new(FakeRunner::new());
            kit.interactive.script(&[1]);
            // Act
            let r = run(&kit.host, pw(), false);
            // Assert
            assert!(r.is_err());
            let keys = key_events(&kit);
            assert!(keys.contains(&"colima stop".to_string()), "{keys:?}");
            assert!(!keys.contains(&"compose down".to_string()));
            assert_eq!(keys.last().map(String::as_str), Some("say: done"));
        }

        #[test]
        fn a_failed_container_start_removes_the_container_and_stops_the_vm() {
            // Arrange
            let kit = Kit::new(FakeRunner::new());
            kit.interactive.script(&[0, 1]);
            // Act
            let r = run(&kit.host, pw(), false);
            // Assert
            let keys = key_events(&kit);
            assert!(r.is_err(), "{keys:?}");
            let down = keys.iter().position(|k| k == "compose down");
            let stop = keys.iter().position(|k| k == "colima stop");
            assert!(down.is_some() && down < stop, "{keys:?}");
            assert!(!keys.contains(&"tui".to_string()));
        }

        #[test]
        fn root_share_message_is_not_said_without_the_flag() {
            // Arrange
            let kit = Kit::new(FakeRunner::new());
            // Act
            let _ = run(&kit.host, pw(), false);
            // Assert
            assert!(!kit.rec.events().iter().any(|e| e.contains("root share on")));
            assert!(kit
                .rec
                .events()
                .iter()
                .any(|e| e.contains("CRYPTIC_VAULTS_SMB_ROOT=0")));
        }

        #[test]
        fn the_closing_up_happens_even_when_the_tui_could_not_start() {
            // Arrange
            struct Failing;
            impl crate::ports::Interactive for Failing {
                fn run(&self, argv: &[String], _: Out) -> std::io::Result<i32> {
                    if argv.iter().any(|w| w == "exec") {
                        Err(std::io::Error::from(std::io::ErrorKind::NotFound))
                    } else {
                        Ok(0)
                    }
                }
            }
            let kit = Kit::new(FakeRunner::new());
            let mut host = crate::host::Host {
                runner: kit.runner.clone(),
                interactive: Arc::new(Failing),
                fs: kit.fs.clone(),
                qmp: kit.qmp.clone(),
                clock: kit.clock.clone(),
                console: kit.console.clone(),
                session: kit.host.session.clone(),
                paths: kit.host.paths.clone(),
                log: crate::log::Log::new(
                    kit.fs.clone(),
                    kit.clock.clone(),
                    kit.host.paths.log.clone(),
                ),
            };
            host.session.is_root = true;
            let host = Arc::new(host);
            // Act
            let r = run(&host, pw(), false);
            // Assert
            assert!(r.is_err());
            assert!(kit.rec.events().iter().any(|e| e == "say: done"));
        }
    }
}
