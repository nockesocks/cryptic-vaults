//! The container, through `docker compose` against the VM's own socket.

use cryptic_vaults_core::secret::Secret;

use crate::config;
use crate::error::Error;
use crate::host::{Host, UserCmd};
use crate::ports::Out;

/// `docker --host … compose -f <compose.yml> <args>` with the config folder in its environment.
pub fn command(host: &Host, args: &[&str]) -> UserCmd {
    let file = host.paths.compose_file.to_string_lossy().into_owned();
    let mut compose_args = vec!["compose", "-f", file.as_str()];
    compose_args.extend(args);
    UserCmd::new(&host.docker(&compose_args))
        .env(config::ENV_CONFIG_DIR, &host.paths.config.to_string_lossy())
}

/// Builds the image (install.sh), showing docker's progress.
pub fn build(host: &Host) -> Result<(), Error> {
    host.as_user_tty(command(host, &["build"]), Out::Inherit)
        .map(drop)
}

/// Creates the container fresh, with this session's SMB password and the root-share choice.
pub fn up(host: &Host, smb_password: &Secret, root_share: bool) -> Result<(), Error> {
    let password =
        zeroize::Zeroizing::new(String::from_utf8_lossy(smb_password.as_bytes()).into_owned());
    let cmd = command(host, &["up", "-d", "--force-recreate"])
        .env(config::ENV_SMB_PASSWORD, &password)
        .env(config::ENV_SMB_ROOT, if root_share { "1" } else { "0" });
    host.as_user_tty(cmd, Out::Null).map(drop)
}

/// Removes the container; a failure is not worth stopping for.
pub fn down(host: &Host) -> Result<(), Error> {
    host.as_user(
        command(host, &["down"])
            .check(false)
            .deadline(config::COMPOSE_DOWN_DEADLINE),
    )
    .map(drop)
}

#[cfg(test)]
mod tests {
    use cryptic_vaults_core::runner::{FakeRunner, Output};

    use super::*;
    use crate::error::StepError;
    use crate::testkit::Kit;

    const PREFIX: [&str; 7] = [
        "/usr/bin/sudo",
        "-u",
        "ann",
        "/usr/bin/env",
        "HOME=/Users/ann",
        "USER=ann",
        "PATH=/opt/homebrew/bin:/usr/bin",
    ];
    const COMPOSE: [&str; 7] = [
        "CRYPTIC_VAULTS_CONFIG=/Users/ann/.config/cryptic-vaults/tui",
        "docker",
        "--host",
        "unix:///Users/ann/.colima/cryptic-vaults/docker.sock",
        "compose",
        "-f",
        "/opt/cv/docker/compose.yml",
    ];

    fn expected(tail: &[&str]) -> Vec<String> {
        PREFIX
            .iter()
            .chain(COMPOSE.iter())
            .chain(tail.iter())
            .map(|s| s.to_string())
            .collect()
    }

    mod build {
        use super::*;

        #[test]
        fn runs_compose_build_with_output_shown() {
            // Arrange
            let kit = Kit::new(FakeRunner::new());
            // Act
            let r = build(&kit.host);
            // Assert
            assert!(r.is_ok());
            assert_eq!(
                kit.interactive.calls(),
                [(expected(&["build"]), Out::Inherit)]
            );
        }

        #[test]
        fn failure_is_a_step_error() {
            // Arrange
            let kit = Kit::new(FakeRunner::new());
            kit.interactive.script(&[17]);
            // Act
            let r = build(&kit.host);
            // Assert
            assert!(matches!(r, Err(Error::Step(StepError { code: 17, .. }))));
        }
    }

    mod up {
        use super::*;

        #[test]
        fn recreates_the_container_with_password_and_root_share_in_the_environment() {
            // Arrange
            let kit = Kit::new(FakeRunner::new());
            let pw = Secret::from_string("pw_X-1".into());
            // Act
            let r = up(&kit.host, &pw, true);
            // Assert
            assert!(r.is_ok());
            let argv = &kit.interactive.calls()[0].0;
            assert!(argv.contains(&"CRYPTIC_VAULTS_SMB_PW=pw_X-1".to_string()));
            assert!(argv.contains(&"CRYPTIC_VAULTS_SMB_ROOT=1".to_string()));
            assert_eq!(argv[argv.len() - 3..], ["up", "-d", "--force-recreate"]);
            assert_eq!(kit.interactive.calls()[0].1, Out::Null);
        }

        #[test]
        fn root_share_off_is_zero() {
            // Arrange
            let kit = Kit::new(FakeRunner::new());
            // Act
            let _ = up(&kit.host, &Secret::from_string("p".into()), false);
            // Assert
            assert!(kit.interactive.calls()[0]
                .0
                .contains(&"CRYPTIC_VAULTS_SMB_ROOT=0".to_string()));
        }
    }

    mod down {
        use super::*;

        #[test]
        fn failure_is_not_an_error() {
            // Arrange
            let runner =
                FakeRunner::new().always(&["/usr/bin/sudo"], Output::fail(1, "no such container"));
            let kit = Kit::new(runner);
            // Act
            let r = down(&kit.host);
            // Assert
            assert!(r.is_ok());
            assert_eq!(kit.runner.argvs(), [expected(&["down"])]);
        }
    }
}
