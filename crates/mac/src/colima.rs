//! The Colima VM (profile `cryptic-vaults`, QEMU).

use crate::config;
use crate::error::Error;
use crate::host::{Host, UserCmd};
use crate::ports::Out;

/// Starts the VM (not made the active docker context). Its progress goes to stderr, on the terminal.
pub fn start(host: &Host, message: &str) -> Result<(), Error> {
    host.console.say(message);
    let mut argv = vec![config::COLIMA, "start", config::PROFILE];
    argv.extend(config::COLIMA_START_ARGS);
    host.as_user_tty(UserCmd::new(&argv), Out::Null).map(drop)
}

/// Stops the VM; a failure is not worth stopping for.
pub fn stop(host: &Host) -> Result<(), Error> {
    let cmd = UserCmd::new(&[config::COLIMA, "stop", config::PROFILE])
        .check(false)
        .deadline(config::COLIMA_STOP_DEADLINE);
    host.as_user(cmd).map(drop)
}

/// Checks that the VM can resolve the registry's name; otherwise stops the VM and explains the likely cause.
pub fn check_dns(host: &Host) -> Result<(), Error> {
    let cmd = UserCmd::new(&[
        config::COLIMA,
        "ssh",
        "-p",
        config::PROFILE,
        "--",
        "getent",
        "hosts",
        config::DNS_CHECK_HOST,
    ])
    .check(false)
    .deadline(config::DNS_CHECK_DEADLINE);
    // A lookup that can't even run counts as failed.
    if matches!(host.as_user(cmd), Ok(out) if out.code == 0) {
        return Ok(());
    }
    let resolver = host
        .as_root(
            &[config::SCUTIL, "--dns"],
            config::SCUTIL_DEADLINE,
            config::MAX_OUTPUT,
        )
        .ok()
        .and_then(|o| first_resolver(&o.stdout));
    stop(host)?;
    Err(Error::Other(config::msg_vm_dns(resolver.as_deref())))
}

/// The address on the first `nameserver[0] : <ip>` line of `scutil --dns`.
fn first_resolver(text: &str) -> Option<String> {
    text.lines()
        .find_map(|l| {
            let (k, v) = l.trim().split_once(':')?;
            (k.trim() == "nameserver[0]").then(|| v.trim().to_string())
        })
        .filter(|v| !v.is_empty())
}

#[cfg(test)]
mod tests {
    use cryptic_vaults_core::runner::{FakeRunner, Output};

    use super::*;
    use crate::testkit::Kit;

    mod start {
        use super::*;

        #[test]
        fn says_why_then_starts_a_qemu_vm_with_its_own_profile_and_no_stdout() {
            // Arrange
            let kit = Kit::new(FakeRunner::new());
            // Act
            let r = start(&kit.host, "starting the Cryptic Vaults VM");
            // Assert
            assert!(r.is_ok());
            let calls = kit.interactive.calls();
            assert_eq!(
                calls[0].0[3..],
                [
                    "/usr/bin/env",
                    "HOME=/Users/ann",
                    "USER=ann",
                    "PATH=/opt/homebrew/bin:/usr/bin",
                    "colima",
                    "start",
                    "cryptic-vaults",
                    "--vm-type",
                    "qemu",
                    "--cpus",
                    "2",
                    "--memory",
                    "4",
                    "--disk",
                    "10",
                    "--activate=false"
                ]
            );
            assert_eq!(calls[0].1, Out::Null);
            assert_eq!(kit.rec.events()[0], "say: starting the Cryptic Vaults VM");
        }

        #[test]
        fn failure_is_a_step_error_with_the_exit_code() {
            // Arrange
            let kit = Kit::new(FakeRunner::new());
            kit.interactive.script(&[1]);
            // Act
            let r = start(&kit.host, "x");
            // Assert
            assert!(matches!(r, Err(Error::Step(ref s)) if s.code == 1));
        }
    }

    mod stop {
        use super::*;

        #[test]
        fn failure_is_not_an_error() {
            // Arrange
            let runner =
                FakeRunner::new().always(&["/usr/bin/sudo"], Output::fail(1, "not running"));
            let kit = Kit::new(runner);
            // Act
            let r = stop(&kit.host);
            // Assert
            assert!(r.is_ok());
            assert_eq!(kit.runner.lines_with("stop").len(), 1);
        }
    }

    mod check_dns {
        use super::*;

        fn failing(scutil: &str) -> Kit {
            Kit::new(
                FakeRunner::new()
                    .always(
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
                    )
                    .always(&["/usr/sbin/scutil"], Output::ok(scutil)),
            )
        }

        #[test]
        fn a_working_lookup_passes_without_stopping() {
            let kit = Kit::new(FakeRunner::new());
            assert!(check_dns(&kit.host).is_ok());
            assert!(kit.runner.lines_with("stop").is_empty());
        }

        #[test]
        fn a_failed_lookup_stops_the_vm_and_names_the_resolver() {
            let kit = failing("resolver #1\n  nameserver[0] : 10.1.2.3\n");
            let r = check_dns(&kit.host);
            assert!(
                matches!(r, Err(Error::Other(ref m)) if m.contains("10.1.2.3") && !m.contains("127.x"))
            );
            assert_eq!(kit.runner.lines_with("stop").len(), 1);
        }

        #[test]
        fn a_loopback_resolver_adds_the_sentence() {
            let kit = failing("  nameserver[0] : 127.0.0.1\n");
            let r = check_dns(&kit.host);
            assert!(
                matches!(r, Err(Error::Other(ref m)) if m.contains("127.0.0.1") && m.contains("127.x"))
            );
        }

        #[test]
        fn no_nameserver_gives_the_message_without_an_ip() {
            let kit = failing("DNS configuration\n");
            let r = check_dns(&kit.host);
            assert!(
                matches!(r, Err(Error::Other(ref m)) if !m.contains("Your Mac uses") && m.contains("Fix:"))
            );
        }
    }
}
