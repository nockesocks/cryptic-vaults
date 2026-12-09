//! The wrapper's world: the user it works for and every edge it reaches through. One `Host` is shared by the
//! startup code, the bridge thread and the teardown.

use std::sync::Arc;
use std::time::Duration;

use cryptic_vaults_core::runner::{Cmd, Input, Output, Runner};
use cryptic_vaults_core::user::User;

use crate::config::{self, Paths};
use crate::error::{Error, StepError};
use crate::log::Log;
use crate::ports::{Clock, Console, Fs, Interactive, Out};
use crate::qmp::QmpConnector;

/// Who runs this and what the terminal said, captured once at startup.
#[derive(Debug, Clone)]
pub struct Session {
    pub user: User,
    /// Whether this process is root (the normal case after the sudo re-exec); then commands go through
    /// `sudo -u <user>`, because Colima and Docker refuse root.
    pub is_root: bool,
    /// The user's PATH for the programs run as the user (`CRYPTIC_VAULTS_PATH`, else a Homebrew-first default).
    pub path: String,
    pub term: Option<String>,
    pub colorterm: Option<String>,
    /// The app that started this (`__CFBundleIdentifier`), for "open a Terminal window here".
    pub terminal_app: Option<String>,
}

/// One command to run as the Mac user.
pub struct UserCmd {
    pub argv: Vec<String>,
    pub env: Vec<(String, String)>,
    pub input: Option<Vec<u8>>,
    pub check: bool,
    pub deadline: Duration,
}

impl UserCmd {
    pub fn new<S: AsRef<str>>(argv: &[S]) -> Self {
        UserCmd {
            argv: argv.iter().map(|a| a.as_ref().to_string()).collect(),
            env: Vec::new(),
            input: None,
            check: true,
            deadline: config::DEFAULT_DEADLINE,
        }
    }

    pub fn env(mut self, key: &str, value: &str) -> Self {
        self.env.push((key.to_string(), value.to_string()));
        self
    }

    pub fn input(mut self, bytes: Vec<u8>) -> Self {
        self.input = Some(bytes);
        self
    }

    pub fn check(mut self, check: bool) -> Self {
        self.check = check;
        self
    }

    pub fn deadline(mut self, deadline: Duration) -> Self {
        self.deadline = deadline;
        self
    }
}

pub struct Host {
    pub runner: Arc<dyn Runner>,
    pub interactive: Arc<dyn Interactive>,
    pub fs: Arc<dyn Fs>,
    pub qmp: Arc<dyn QmpConnector>,
    pub clock: Arc<dyn Clock>,
    pub console: Arc<dyn Console>,
    pub session: Session,
    pub paths: Paths,
    pub log: Log,
}

impl Host {
    /// The argv that runs `cmd` as the user: `[sudo -u <user>] env HOME=… USER=… PATH=… K=V… <cmd>`. The
    /// variables travel in argv so the runner's own fixed environment stays fixed.
    pub fn user_argv(&self, cmd: &UserCmd) -> Vec<String> {
        let s = &self.session;
        let mut env: Vec<(String, String)> = vec![
            ("HOME".into(), s.user.home.to_string_lossy().into_owned()),
            ("USER".into(), s.user.name.clone()),
            ("PATH".into(), s.path.clone()),
        ];
        for (key, value) in &cmd.env {
            match env.iter_mut().find(|(k, _)| k == key) {
                Some(slot) => slot.1 = value.clone(),
                None => env.push((key.clone(), value.clone())),
            }
        }
        let mut argv = Vec::new();
        if s.is_root {
            argv.extend([config::SUDO.to_string(), "-u".into(), s.user.name.clone()]);
        }
        argv.push(config::ENV_TOOL.to_string());
        argv.extend(env.into_iter().map(|(k, v)| format!("{k}={v}")));
        argv.extend(cmd.argv.iter().cloned());
        argv
    }

    /// Runs a captured command as the user. With `check`, a non-zero exit is an `Error::Step`.
    pub fn as_user(&self, cmd: UserCmd) -> Result<Output, Error> {
        let argv = self.user_argv(&cmd);
        let mut run = Cmd::new(&argv)
            .check(false)
            .deadline(cmd.deadline)
            .max_output(config::MAX_OUTPUT);
        if let Some(bytes) = cmd.input {
            run = run.stdin(Input::bytes(bytes));
        }
        let out = self.runner.run(run)?;
        if cmd.check && out.code != 0 {
            return Err(Error::Step(StepError {
                argv,
                code: out.code,
                detail: out.stderr,
            }));
        }
        Ok(out)
    }

    /// Runs a command as the user on the user's terminal, with no deadline. Returns its exit code; with
    /// `check`, a non-zero code is an `Error::Step`.
    pub fn as_user_tty(&self, cmd: UserCmd, out: Out) -> Result<i32, Error> {
        let argv = self.user_argv(&cmd);
        let code = self.interactive.run(&argv, out).map_err(|e| {
            Error::io(
                format!(
                    "{} could not be started",
                    cmd.argv.first().map_or("", String::as_str)
                ),
                e,
            )
        })?;
        if cmd.check && code != 0 {
            return Err(Error::Step(StepError {
                argv,
                code,
                detail: String::new(),
            }));
        }
        Ok(code)
    }

    /// Runs a captured command as this process (root), never failing on its exit code.
    /// `max_output` bounds each stream (the tail is kept).
    pub fn as_root(
        &self,
        argv: &[&str],
        deadline: Duration,
        max_output: usize,
    ) -> Result<Output, Error> {
        Ok(self.runner.run(
            Cmd::new(argv)
                .check(false)
                .deadline(deadline)
                .max_output(max_output),
        )?)
    }

    /// `docker --host unix://<the VM's socket> <args>`: the VM's own socket, because `colima stop` deletes its
    /// docker context and the user's active context is never touched.
    pub fn docker(&self, args: &[&str]) -> Vec<String> {
        let mut argv = vec![
            config::DOCKER.to_string(),
            "--host".to_string(),
            format!("unix://{}", self.paths.docker_socket.display()),
        ];
        argv.extend(args.iter().map(|a| a.to_string()));
        argv
    }
}

#[cfg(test)]
mod tests {
    use cryptic_vaults_core::runner::FakeRunner;

    use super::*;
    use crate::testkit::Kit;

    mod user_argv {
        use super::*;

        #[test]
        fn as_root_goes_through_sudo_and_env_with_the_user_environment() {
            // Arrange
            let kit = Kit::new(FakeRunner::new());
            // Act
            let argv = kit.host.user_argv(&UserCmd::new(&["mkdir", "-p", "/x"]));
            // Assert
            assert_eq!(
                argv,
                [
                    "/usr/bin/sudo",
                    "-u",
                    "ann",
                    "/usr/bin/env",
                    "HOME=/Users/ann",
                    "USER=ann",
                    "PATH=/opt/homebrew/bin:/usr/bin",
                    "mkdir",
                    "-p",
                    "/x"
                ]
            );
        }

        #[test]
        fn not_root_skips_sudo() {
            // Arrange
            let kit = Kit::with_session(FakeRunner::new(), |s| s.is_root = false);
            // Act
            let argv = kit.host.user_argv(&UserCmd::new(&["colima", "stop"]));
            // Assert
            assert_eq!(argv[0], "/usr/bin/env");
            assert!(!argv.contains(&"sudo".to_string()));
        }

        #[test]
        fn extra_env_is_added_and_overrides_a_base_key() {
            // Arrange
            let kit = Kit::new(FakeRunner::new());
            let cmd = UserCmd::new(&["x"]).env("A_B", "1").env("PATH", "/p");
            // Act
            let argv = kit.host.user_argv(&cmd);
            // Assert
            assert!(argv.contains(&"A_B=1".to_string()));
            assert!(argv.contains(&"PATH=/p".to_string()));
            assert!(!argv.contains(&"PATH=/opt/homebrew/bin:/usr/bin".to_string()));
        }
    }

    mod as_user {
        use super::*;

        #[test]
        fn checked_failure_is_a_step_error_with_stderr() {
            // Arrange
            let runner =
                FakeRunner::new().always(&["/usr/bin/sudo"], Output::fail(1, "no such dir"));
            let kit = Kit::new(runner);
            // Act
            let r = kit.host.as_user(UserCmd::new(&["mkdir", "-p", "/x"]));
            // Assert
            match r {
                Err(Error::Step(s)) => {
                    assert_eq!((s.code, s.detail.as_str()), (1, "no such dir"));
                    assert_eq!(s.argv.last().map(String::as_str), Some("/x"));
                }
                other => panic!("expected a step error, got {other:?}"),
            }
        }

        #[test]
        fn unchecked_failure_returns_the_output() {
            // Arrange
            let runner = FakeRunner::new().always(&["/usr/bin/sudo"], Output::fail(3, ""));
            let kit = Kit::new(runner);
            // Act
            let r = kit.host.as_user(UserCmd::new(&["x"]).check(false));
            // Assert
            assert_eq!(r.map(|o| o.code).ok(), Some(3));
        }

        #[test]
        fn input_reaches_stdin() {
            // Arrange
            let kit = Kit::new(FakeRunner::new());
            // Act
            let _ = kit
                .host
                .as_user(UserCmd::new(&["/usr/bin/pbcopy"]).input(b"hi".to_vec()));
            // Assert
            assert!(kit.runner.calls()[0].stdin_is(b"hi"));
        }
    }

    mod as_user_tty {
        use super::*;

        #[test]
        fn checked_nonzero_is_a_step_error() {
            // Arrange
            let kit = Kit::new(FakeRunner::new());
            kit.interactive.script(&[7]);
            // Act
            let r = kit
                .host
                .as_user_tty(UserCmd::new(&["colima", "start"]), Out::Null);
            // Assert
            assert!(matches!(r, Err(Error::Step(StepError { code: 7, .. }))));
        }

        #[test]
        fn unchecked_returns_the_code() {
            // Arrange
            let kit = Kit::new(FakeRunner::new());
            kit.interactive.script(&[5]);
            // Act
            let r = kit
                .host
                .as_user_tty(UserCmd::new(&["x"]).check(false), Out::Inherit);
            // Assert
            assert_eq!(r.ok(), Some(5));
        }
    }

    mod docker {
        use super::*;

        #[test]
        fn addresses_the_vm_socket() {
            // Arrange
            let kit = Kit::new(FakeRunner::new());
            // Act
            let argv = kit.host.docker(&["exec", "-i"]);
            // Assert
            assert_eq!(
                argv,
                [
                    "docker",
                    "--host",
                    "unix:///Users/ann/.colima/cryptic-vaults/docker.sock",
                    "exec",
                    "-i"
                ]
            );
        }
    }
}
