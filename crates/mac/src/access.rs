//! Full Disk Access: macOS lets a program open the raw disks only if the app it runs under was granted it.
//! macOS offers no way to grant it from a script, so the wrapper checks and says exactly what to do.

use std::path::Path;

use crate::config;
use crate::host::Host;
use crate::ports::Fs;

/// Whether macOS lets this process open the internal disk read-only. As root, only its privacy policy can
/// refuse that. Nothing is read. Any other failure says nothing about the grant, so it counts as access.
pub fn has_disk_access(fs: &dyn Fs) -> bool {
    match fs.probe_open(Path::new(config::FDA_PROBE_DEVICE)) {
        Err(e) => e.kind() != std::io::ErrorKind::PermissionDenied,
        Ok(()) => true,
    }
}

/// The executable named by the first `n` line of `lsof -Fn` output.
fn first_name_line(lsof: &str) -> &str {
    lsof.lines()
        .find_map(|line| line.strip_prefix('n'))
        .unwrap_or("")
}

/// The app that owns an executable path: its `.app` bundle, else the path itself. System programs are none.
fn app_of(path: &str) -> Option<String> {
    if path.is_empty()
        || config::SYSTEM_PROGRAM_PREFIXES
            .iter()
            .any(|p| path.starts_with(p))
    {
        return None;
    }
    Some(match path.split_once(".app/") {
        Some((bundle, _)) => format!("{bundle}.app"),
        None => path.to_string(),
    })
}

/// The non-system programs above this one, nearest first: macOS may hold any of them responsible for raw disk
/// access. Starts at `parent_pid`. Best effort: a command that fails or says nothing ends that step's answer.
pub fn ancestor_apps(host: &Host, parent_pid: u32) -> Vec<String> {
    let mut apps: Vec<String> = Vec::new();
    let mut pid = parent_pid;
    for _ in 0..config::ANCESTOR_MAX_DEPTH {
        if pid <= 1 {
            break;
        }
        let pid_text = pid.to_string();
        let ps = host.as_root(
            &[config::PS, "-o", "ppid=", "-p", &pid_text],
            config::SCAN_DEADLINE,
            config::MAX_OUTPUT,
        );
        let lsof = host.as_root(
            &[config::LSOF, "-a", "-p", &pid_text, "-d", "txt", "-Fn"],
            config::SCAN_DEADLINE,
            config::PLIST_MAX_OUTPUT,
        );
        if let Some(app) = lsof.ok().and_then(|o| app_of(first_name_line(&o.stdout))) {
            if !apps.contains(&app) {
                apps.push(app);
            }
        }
        pid = ps
            .ok()
            .and_then(|o| o.stdout.trim().parse::<u32>().ok())
            .unwrap_or(1);
    }
    apps
}

/// What to tell the user, naming the apps to grant (and any that were upgraded or deleted while still running).
pub fn access_denied_message(fs: &dyn Fs, apps: &[String]) -> String {
    let (gone, present): (Vec<&String>, Vec<&String>) =
        apps.iter().partition(|a| !fs.exists(Path::new(a.as_str())));
    let named = if present.is_empty() {
        config::FDA_NO_APPS.to_string()
    } else {
        present
            .iter()
            .map(|a| a.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut msg = format!(
        "macOS denied access to the drive. In System Settings ▸ Privacy & Security ▸ Full Disk Access, remove any old entries and add: {named}. Then quit them completely and reopen."
    );
    if !gone.is_empty() {
        msg.push_str(&format!(
            " Still running, but upgraded or deleted on disk, so it must be stopped first: {}.",
            gone.iter()
                .map(|a| a.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    msg
}

/// The message for the current process: asks who is above it.
pub fn denied_message_now(host: &Host) -> String {
    let parent = rustix::process::getppid().map_or(1, |p| p.as_raw_nonzero().get() as u32);
    access_denied_message(host.fs.as_ref(), &ancestor_apps(host, parent))
}

/// Before the VM boots, every run, so an upgraded terminal or multiplexer is caught first. Returns whether to
/// go on: with access always; without, only when the user answers `y` (or nobody is there to ask).
pub fn check_disk_access(host: &Host) -> bool {
    if has_disk_access(host.fs.as_ref()) {
        return true;
    }
    let msg = denied_message_now(host);
    host.log.write(&format!("startup: {msg}"));
    host.console
        .line(&format!("\n{msg}\n{}\n", config::MSG_FDA_WARNING));
    if host.console.stdin_is_tty() {
        let answer = host.console.prompt(config::MSG_CONTINUE_PROMPT);
        return answer.trim().eq_ignore_ascii_case("y");
    }
    true
}

#[cfg(test)]
mod tests {
    use std::io::ErrorKind;

    use cryptic_vaults_core::runner::{FakeRunner, Output};

    use super::*;
    use crate::testkit::{FakeFs, Kit};

    const SYSTEM_SETTINGS: &str = "macOS denied access to the drive. In System Settings ▸ Privacy & Security ▸ Full Disk Access, remove any old entries and add: ";

    mod has_disk_access {
        use super::*;

        #[test]
        fn permission_denied_is_no_access() {
            // Arrange
            let fs = FakeFs::new().probing(Some(ErrorKind::PermissionDenied));
            // Act / Assert
            assert!(!has_disk_access(&fs));
        }

        #[test]
        fn opening_works_is_access() {
            // Arrange / Act / Assert
            assert!(has_disk_access(&FakeFs::new()));
        }

        #[test]
        fn any_other_failure_counts_as_access() {
            // Arrange
            let fs = FakeFs::new().probing(Some(ErrorKind::NotFound));
            // Act / Assert
            assert!(has_disk_access(&fs));
        }
    }

    mod access_denied_message {
        use super::*;

        #[test]
        fn names_the_apps_to_grant() {
            // Arrange
            let fs = FakeFs::new()
                .with_dir("/Applications/iTerm.app")
                .with_dir("/opt/homebrew/bin/tmux");
            let apps = vec![
                "/Applications/iTerm.app".to_string(),
                "/opt/homebrew/bin/tmux".to_string(),
            ];
            // Act
            let msg = access_denied_message(&fs, &apps);
            // Assert
            assert_eq!(
                msg,
                format!("{SYSTEM_SETTINGS}/Applications/iTerm.app, /opt/homebrew/bin/tmux. Then quit them completely and reopen.")
            );
        }

        #[test]
        fn no_apps_names_the_terminal_and_multiplexers() {
            // Arrange / Act
            let msg = access_denied_message(&FakeFs::new(), &[]);
            // Assert
            assert_eq!(
                msg,
                format!("{SYSTEM_SETTINGS}your terminal and any multiplexer in it. Then quit them completely and reopen.")
            );
        }

        #[test]
        fn apps_gone_from_disk_are_flagged_and_not_offered() {
            // Arrange
            let fs = FakeFs::new().with_dir("/Applications/Ghostty.app");
            let apps = vec![
                "/Applications/Ghostty.app".to_string(),
                "/opt/old/tmux".to_string(),
            ];
            // Act
            let msg = access_denied_message(&fs, &apps);
            // Assert
            assert_eq!(
                msg,
                format!("{SYSTEM_SETTINGS}/Applications/Ghostty.app. Then quit them completely and reopen. Still running, but upgraded or deleted on disk, so it must be stopped first: /opt/old/tmux.")
            );
        }

        #[test]
        fn only_gone_apps_still_fall_back_to_the_generic_name() {
            // Arrange
            let apps = vec!["/old/tmux".to_string()];
            // Act
            let msg = access_denied_message(&FakeFs::new(), &apps);
            // Assert
            assert!(msg.contains("add: your terminal and any multiplexer in it."));
            assert!(msg.ends_with("stopped first: /old/tmux."));
        }
    }

    mod ancestor_apps {
        use super::*;

        fn lsof(path: &str) -> Output {
            Output::ok(&format!("p1\nn{path}\n"))
        }

        #[test]
        fn walks_up_naming_apps_and_skipping_system_programs() {
            // Arrange
            let runner = FakeRunner::new()
                .on(
                    &[config::PS, "-o", "ppid=", "-p", "300"],
                    vec![Ok(Output::ok(" 200\n"))],
                )
                .on(
                    &[config::PS, "-o", "ppid=", "-p", "200"],
                    vec![Ok(Output::ok("100\n"))],
                )
                .on(
                    &[config::PS, "-o", "ppid=", "-p", "100"],
                    vec![Ok(Output::ok("1\n"))],
                )
                .always(&[config::LSOF, "-a", "-p", "300"], lsof("/usr/bin/sudo"))
                .always(
                    &[config::LSOF, "-a", "-p", "200"],
                    lsof("/opt/homebrew/Cellar/tmux/3.5/bin/tmux"),
                )
                .always(
                    &[config::LSOF, "-a", "-p", "100"],
                    lsof("/Applications/iTerm.app/Contents/MacOS/iTerm2"),
                );
            let kit = Kit::new(runner);
            // Act
            let apps = ancestor_apps(&kit.host, 300);
            // Assert
            assert_eq!(
                apps,
                [
                    "/opt/homebrew/Cellar/tmux/3.5/bin/tmux",
                    "/Applications/iTerm.app"
                ]
            );
        }

        #[test]
        fn the_same_app_twice_is_named_once() {
            // Arrange
            let runner = FakeRunner::new()
                .on(
                    &[config::PS, "-o", "ppid=", "-p", "30"],
                    vec![Ok(Output::ok("20"))],
                )
                .on(
                    &[config::PS, "-o", "ppid=", "-p", "20"],
                    vec![Ok(Output::ok("1"))],
                )
                .always(
                    &[config::LSOF],
                    lsof("/Applications/Ghostty.app/Contents/MacOS/ghostty"),
                );
            let kit = Kit::new(runner);
            // Act
            let apps = ancestor_apps(&kit.host, 30);
            // Assert
            assert_eq!(apps, ["/Applications/Ghostty.app"]);
        }

        #[test]
        fn a_parent_that_is_not_a_number_ends_the_walk() {
            // Arrange
            let runner = FakeRunner::new()
                .always(&[config::PS], Output::ok("garbage"))
                .always(
                    &[config::LSOF],
                    lsof("/Applications/X.app/Contents/MacOS/x"),
                );
            let kit = Kit::new(runner);
            // Act
            let apps = ancestor_apps(&kit.host, 50);
            // Assert
            assert_eq!(apps, ["/Applications/X.app"]);
            assert_eq!(kit.runner.argvs().len(), 2);
        }

        #[test]
        fn pid_one_or_less_has_nothing_to_ask() {
            // Arrange
            let kit = Kit::new(FakeRunner::new());
            // Act / Assert
            assert!(ancestor_apps(&kit.host, 1).is_empty());
            assert!(kit.runner.argvs().is_empty());
        }

        #[test]
        fn a_loop_of_parents_stops_at_the_depth_limit() {
            // Arrange
            let runner = FakeRunner::new()
                .always(&[config::PS], Output::ok("77"))
                .always(&[config::LSOF], Output::ok(""));
            let kit = Kit::new(runner);
            // Act
            let apps = ancestor_apps(&kit.host, 77);
            // Assert
            assert!(apps.is_empty());
            assert_eq!(kit.runner.argvs().len(), 2 * config::ANCESTOR_MAX_DEPTH);
        }

        #[test]
        fn failing_commands_give_no_apps() {
            // Arrange
            let runner = FakeRunner::new()
                .always(&[config::LSOF], Output::fail(1, ""))
                .always(&[config::PS], Output::fail(1, ""));
            let kit = Kit::new(runner);
            // Act / Assert
            assert!(ancestor_apps(&kit.host, 9).is_empty());
        }
    }

    mod check_disk_access {
        use super::*;

        fn denied_kit(stdin_tty: bool) -> Kit {
            let fs = FakeFs::new().probing(Some(ErrorKind::PermissionDenied));
            let kit = Kit::with_fs(FakeRunner::new(), fs);
            kit.console.tty(stdin_tty, true);
            kit
        }

        #[test]
        fn with_access_says_nothing_and_goes_on() {
            // Arrange
            let kit = Kit::new(FakeRunner::new());
            // Act
            let go = check_disk_access(&kit.host);
            // Assert
            assert!(go);
            assert!(kit.rec.events().is_empty());
        }

        #[test]
        fn denied_logs_prints_and_asks_when_a_person_is_there() {
            // Arrange
            let kit = denied_kit(true);
            kit.console.answer("y\n");
            // Act
            let go = check_disk_access(&kit.host);
            // Assert
            assert!(go);
            assert!(kit
                .log_text()
                .contains("startup: macOS denied access to the drive."));
            let events = kit.rec.events();
            assert!(events
                .iter()
                .any(|e| e.starts_with("line: \nmacOS denied access")
                    && e.ends_with("\nDrives won't show up until this is fixed.\n")));
            assert!(events
                .iter()
                .any(|e| e == "prompt: Continue anyway? [y/N] "));
        }

        #[test]
        fn any_answer_but_y_stops() {
            // Arrange
            for answer in ["n\n", "\n", "yes please\n", ""] {
                let kit = denied_kit(true);
                kit.console.answer(answer);
                // Act / Assert
                assert!(!check_disk_access(&kit.host), "{answer:?}");
            }
        }

        #[test]
        fn capital_y_goes_on() {
            // Arrange
            let kit = denied_kit(true);
            kit.console.answer(" Y \n");
            // Act / Assert
            assert!(check_disk_access(&kit.host));
        }

        #[test]
        fn without_a_terminal_it_goes_on_without_asking() {
            // Arrange
            let kit = denied_kit(false);
            // Act
            let go = check_disk_access(&kit.host);
            // Assert
            assert!(go);
            assert!(!kit.rec.events().iter().any(|e| e.starts_with("prompt:")));
        }
    }
}
