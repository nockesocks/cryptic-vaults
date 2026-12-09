//! The wrapper's one error type, and the message for a command that failed.

use std::fmt;
use std::io;

use cryptic_vaults_core::runner::RunError;

use crate::config;
use crate::qmp::QmpError;

/// A command that had to succeed and did not: its full argv (for the message only), its exit code and, when the
/// command's output was captured, the tail of its stderr.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepError {
    pub argv: Vec<String>,
    pub code: i32,
    pub detail: String,
}

#[derive(Debug)]
pub enum Error {
    Step(StepError),
    Io { context: String, source: io::Error },
    Qmp(QmpError),
    Run(RunError),
    Other(String),
}

impl Error {
    pub fn io(context: impl Into<String>, source: io::Error) -> Self {
        Error::Io {
            context: context.into(),
            source,
        }
    }

    /// macOS privacy settings (not file permissions) show up as "permission denied" on a raw disk or file.
    pub fn is_permission(&self) -> bool {
        match self {
            Error::Io { source, .. } | Error::Qmp(QmpError::Io(source)) => {
                source.kind() == io::ErrorKind::PermissionDenied
            }
            _ => false,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Step(s) => write!(f, "{} failed (exit {})", step_words(&s.argv, &[]), s.code),
            Error::Io { context, source } => write!(f, "{context}: {source}"),
            Error::Qmp(e) => e.fmt(f),
            Error::Run(e) => e.fmt(f),
            Error::Other(text) => f.write_str(text),
        }
    }
}

impl std::error::Error for Error {}

impl From<QmpError> for Error {
    fn from(e: QmpError) -> Self {
        Error::Qmp(e)
    }
}

impl From<RunError> for Error {
    fn from(e: RunError) -> Self {
        Error::Run(e)
    }
}

/// Whether `word` looks like `KEY=value` (upper-case letters and underscores, then `=`).
fn is_env_assignment(word: &str) -> bool {
    match word.split_once('=') {
        Some((key, _)) => {
            !key.is_empty() && key.chars().all(|c| c.is_ascii_uppercase() || c == '_')
        }
        None => false,
    }
}

/// Whether `word` is an address with `user:password@` in it (the SMB mount address), whatever the password.
fn has_url_credentials(word: &str) -> bool {
    word.strip_prefix("//")
        .or_else(|| word.split_once("://").map(|(_, rest)| rest))
        .and_then(|rest| rest.split('/').next())
        .is_some_and(|authority| authority.contains(':') && authority.contains('@'))
}

/// The command without the `sudo -u … env K=V…` prefix, without any `KEY=value` word and without the
/// `--host <socket>` pair of docker, and without any word that holds one of `secrets`.
fn step_words(argv: &[String], secrets: &[&str]) -> String {
    let mut words: Vec<&str> = argv.iter().map(String::as_str).collect();
    if let Some(at) = words.iter().position(|w| *w == config::ENV_TOOL) {
        words.drain(..=at);
    }
    words.retain(|w| !is_env_assignment(w));
    words.retain(|w| secrets.iter().all(|s| s.is_empty() || !w.contains(s)));
    words.retain(|w| !has_url_credentials(w));
    if words.get(1) == Some(&"--host") {
        words.drain(1..3.min(words.len()));
    }
    words.truncate(4);
    words.join(" ")
}

/// The line printed for a fatal failed command. The sudo/env prefix of `as_user` carries the session's Samba
/// password, so it never appears here.
pub fn failed_step(step: &StepError, secrets: &[&str]) -> String {
    format!(
        "cryptic-vaults: {} failed (exit {}); details are above",
        step_words(&step.argv, secrets),
        step.code
    )
}

/// The lines to print for a fatal error, each free of `secrets`: the command's own output first, then the
/// message.
pub fn report_lines(error: &Error, secrets: &[&str]) -> Vec<String> {
    match error {
        Error::Step(step) => {
            let mut lines = Vec::new();
            if !step.detail.is_empty() {
                lines.push(scrub(&step.detail, secrets));
            }
            lines.push(failed_step(step, secrets));
            lines
        }
        other => vec![scrub(&format!("cryptic-vaults: {other}"), secrets)],
    }
}

/// `text` with every non-empty secret replaced.
fn scrub(text: &str, secrets: &[&str]) -> String {
    secrets
        .iter()
        .filter(|s| !s.is_empty())
        .fold(text.to_string(), |t, s| t.replace(s, "…"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(argv: &[&str], code: i32) -> StepError {
        StepError {
            argv: argv.iter().map(|a| a.to_string()).collect(),
            code,
            detail: String::new(),
        }
    }

    mod failed_step {
        use super::*;

        #[test]
        fn strips_sudo_env_prefix_key_words_and_host_pair() {
            // Arrange
            let s = step(
                &[
                    "/usr/bin/sudo",
                    "-u",
                    "ann",
                    "/usr/bin/env",
                    "HOME=/Users/ann",
                    "USER=ann",
                    "PATH=/opt/homebrew/bin",
                    "CRYPTIC_VAULTS_SMB_PW=s3cr3t",
                    "docker",
                    "--host",
                    "unix:///Users/ann/.colima/cryptic-vaults/docker.sock",
                    "compose",
                    "-f",
                    "/x/compose.yml",
                    "up",
                ],
                1,
            );
            // Act
            let msg = failed_step(&s, &[]);
            // Assert
            assert_eq!(
                msg,
                "cryptic-vaults: docker compose -f /x/compose.yml failed (exit 1); details are above"
            );
            assert!(!msg.contains("s3cr3t") && !msg.contains("sudo"));
        }

        #[test]
        fn colima_start_shows_the_first_four_words() {
            // Arrange
            let s = step(
                &[
                    "/usr/bin/env",
                    "HOME=/h",
                    "colima",
                    "start",
                    "cryptic-vaults",
                    "--vm-type",
                    "qemu",
                ],
                2,
            );
            // Act / Assert
            assert_eq!(
                failed_step(&s, &[]),
                "cryptic-vaults: colima start cryptic-vaults --vm-type failed (exit 2); details are above"
            );
        }

        #[test]
        fn drops_a_word_holding_the_smb_password() {
            // Arrange
            let s = step(
                &[
                    "/sbin/mount_smbfs",
                    "-N",
                    "//cryptic-vaults:pw123@127.0.0.1:4450/usb",
                    "/m/usb",
                ],
                64,
            );
            // Act
            let msg = failed_step(&s, &["pw123"]);
            // Assert
            assert_eq!(
                msg,
                "cryptic-vaults: /sbin/mount_smbfs -N /m/usb failed (exit 64); details are above"
            );
        }

        #[test]
        fn without_prefix_or_env_words_keeps_the_command() {
            // Arrange
            let s = step(&["colima", "stop", "cryptic-vaults"], -9);
            // Act / Assert
            assert_eq!(
                failed_step(&s, &[]),
                "cryptic-vaults: colima stop cryptic-vaults failed (exit -9); details are above"
            );
        }

        #[test]
        fn lower_case_equals_words_stay() {
            // Arrange
            let s = step(&["colima", "start", "--activate=false"], 1);
            // Act / Assert
            assert!(failed_step(&s, &[]).contains("--activate=false"));
        }
    }

    mod report_lines {
        use super::*;

        #[test]
        fn step_failure_hides_the_password_in_words_and_detail() {
            // Arrange
            let mut s = step(&["/sbin/mount_smbfs", "//u:pw123@h/x", "/m"], 64);
            s.detail = "bad pw123".into();
            // Act
            let lines = report_lines(&Error::Step(s), &["pw123"]);
            // Assert
            assert_eq!(lines[0], "bad …");
            assert_eq!(
                lines[1],
                "cryptic-vaults: /sbin/mount_smbfs /m failed (exit 64); details are above"
            );
        }

        #[test]
        fn other_errors_are_prefixed_and_scrubbed() {
            // Arrange
            let e = Error::Other("boom pw123".into());
            // Act / Assert
            assert_eq!(report_lines(&e, &["pw123"]), ["cryptic-vaults: boom …"]);
        }

        #[test]
        fn a_url_with_credentials_is_dropped_even_without_the_secret() {
            // Arrange
            let s = step(&["/sbin/mount_smbfs", "-N", "//u:other@h/x", "/m"], 1);
            // Act / Assert
            assert!(!failed_step(&s, &[]).contains("other"));
            assert!(!Error::Step(s).to_string().contains("other"));
        }
    }

    mod error {
        use super::*;

        #[test]
        fn permission_denied_io_and_qmp_io_are_permission() {
            // Arrange
            let denied = || io::Error::from(io::ErrorKind::PermissionDenied);
            // Act / Assert
            assert!(Error::io("x", denied()).is_permission());
            assert!(Error::Qmp(QmpError::Io(denied())).is_permission());
            assert!(!Error::io("x", io::Error::from(io::ErrorKind::NotFound)).is_permission());
            assert!(!Error::Other("x".into()).is_permission());
        }

        #[test]
        fn display_of_a_step_hides_the_prefix() {
            // Arrange
            let e = Error::Step(step(&["/usr/bin/env", "A=b", "mkdir", "-p", "/x"], 1));
            // Act / Assert
            assert_eq!(e.to_string(), "mkdir -p /x failed (exit 1)");
        }
    }
}
