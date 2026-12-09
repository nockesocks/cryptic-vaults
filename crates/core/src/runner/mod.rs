//! Running outside programs. Everything the app starts goes through `Runner`, so tests script the answers.

use std::fmt;
use std::time::Duration;

use zeroize::Zeroizing;

use crate::config;
use crate::error::OpError;
use crate::secret::Secret;

#[cfg(any(test, feature = "fake"))]
pub mod fake;
pub mod system;

#[cfg(any(test, feature = "fake"))]
pub use fake::FakeRunner;
pub use system::SystemRunner;

/// What the child reads on stdin. `Null` (the default) is `/dev/null`, so a tool can never wait for a terminal.
#[derive(Default)]
pub enum Input {
    #[default]
    Null,
    Secret(Secret),
    /// Plain bytes (a script for sfdisk); wiped after the write like a secret, because it may hold one.
    Bytes(Zeroizing<Vec<u8>>),
}

impl Input {
    pub fn bytes(bytes: Vec<u8>) -> Self {
        Input::Bytes(Zeroizing::new(bytes))
    }
}

impl fmt::Debug for Input {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Input::Null => "Null",
            Input::Secret(_) => "Secret(..)",
            Input::Bytes(_) => "Bytes(..)",
        })
    }
}

/// One command: an argument list (never a shell string) and how to run it.
pub struct Cmd {
    pub argv: Vec<String>,
    pub stdin: Input,
    /// A secret handed to the child as file descriptor 3; the argv names it as `/dev/fd/3`.
    pub extra_fd: Option<Secret>,
    pub deadline: Duration,
    pub max_output: usize,
    /// A non-zero exit becomes `RunError::Exit`.
    pub check: bool,
    /// Variables added to the fixed environment (HOME only where a tool needs it).
    pub env: Vec<(String, String)>,
    /// The first variable name `env` refused; `run` then fails with `RunError::Io` (see `Cmd::validate`).
    refused_env: Option<String>,
}

impl Cmd {
    pub fn new<S: AsRef<str>>(argv: &[S]) -> Self {
        Cmd {
            argv: argv.iter().map(|a| a.as_ref().to_string()).collect(),
            stdin: Input::Null,
            extra_fd: None,
            deadline: config::DEFAULT_DEADLINE,
            max_output: config::DEFAULT_MAX_OUTPUT,
            check: true,
            env: Vec::new(),
            refused_env: None,
        }
    }

    pub fn stdin(mut self, input: Input) -> Self {
        self.stdin = input;
        self
    }

    pub fn extra_fd(mut self, secret: Secret) -> Self {
        self.extra_fd = Some(secret);
        self
    }

    pub fn deadline(mut self, deadline: Duration) -> Self {
        self.deadline = deadline;
        self
    }

    pub fn max_output(mut self, bytes: usize) -> Self {
        self.max_output = bytes;
        self
    }

    pub fn check(mut self, check: bool) -> Self {
        self.check = check;
        self
    }

    /// Adds a variable. The runner fixes `PATH`, `LC_ALL` and `LANG`, and loader variables (`LD_*`, `DYLD_*`)
    /// would change what a tool runs; an empty name or one holding `=` is no variable at all. Such a key is
    /// not added: the builder stays chainable and `run` fails with `RunError::Io` (`InvalidInput`).
    pub fn env(mut self, key: &str, value: &str) -> Self {
        if env_key_allowed(key) {
            self.env.push((key.to_string(), value.to_string()));
        } else if self.refused_env.is_none() {
            self.refused_env = Some(key.to_string());
        }
        self
    }

    /// What a runner checks before starting anything: no refused environment key, and an `argv0` with a slash
    /// must be an absolute path (a relative one would run whatever sits in the current folder).
    pub fn validate(&self) -> Result<(), RunError> {
        let invalid = |what: String| RunError::Io {
            argv0: self.argv0().to_string(),
            source: std::io::Error::new(std::io::ErrorKind::InvalidInput, what),
        };
        if let Some(key) = &self.refused_env {
            return Err(invalid(format!(
                "environment variable {key:?} is not allowed"
            )));
        }
        let argv0 = self.argv0();
        if argv0.contains('/') && !argv0.starts_with('/') {
            return Err(invalid(format!(
                "{argv0:?} must be an absolute path or a bare name"
            )));
        }
        Ok(())
    }

    /// The program name, or empty for an empty argv.
    pub fn argv0(&self) -> &str {
        self.argv.first().map_or("", String::as_str)
    }
}

impl fmt::Debug for Cmd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Cmd")
            .field("argv", &self.argv)
            .field("stdin", &self.stdin)
            .field("extra_fd", &self.extra_fd.as_ref().map(|_| "Secret(..)"))
            .field("deadline", &self.deadline)
            .field("max_output", &self.max_output)
            .field("check", &self.check)
            .finish_non_exhaustive()
    }
}

fn env_key_allowed(key: &str) -> bool {
    !key.is_empty()
        && !key.contains('=')
        && !key.contains('\0')
        && !config::RUNNER_FIXED_ENV_KEYS.contains(&key)
        && !config::RUNNER_FORBIDDEN_ENV_PREFIXES
            .iter()
            .any(|prefix| key.starts_with(prefix))
}

/// `text` with every control character (C0, DEL, C1) except newline and tab replaced by U+FFFD, so a tool's
/// output cannot carry terminal escape sequences into the log or the screen.
pub fn strip_control(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_control() && c != '\n' && c != '\t' {
                '\u{FFFD}'
            } else {
                c
            }
        })
        .collect()
}

/// What a command printed (each stream cut to its last `max_output` bytes, invalid UTF-8 replaced).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl Output {
    pub fn ok(stdout: &str) -> Self {
        Output {
            code: 0,
            stdout: stdout.to_string(),
            stderr: String::new(),
        }
    }

    pub fn fail(code: i32, stderr: &str) -> Self {
        Output {
            code,
            stdout: String::new(),
            stderr: stderr.to_string(),
        }
    }
}

#[derive(Debug)]
pub enum RunError {
    EmptyArgv,
    /// The program could not be started (not found, not executable).
    Spawn {
        argv0: String,
        source: std::io::Error,
    },
    /// Reading, writing or waiting failed.
    Io {
        argv0: String,
        source: std::io::Error,
    },
    /// The program ended with a non-zero code and `check` was set.
    Exit {
        argv0: String,
        code: i32,
        stderr_tail: String,
    },
    /// The deadline passed; the program and everything it started were killed.
    Timeout {
        argv0: String,
    },
}

impl fmt::Display for RunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RunError::EmptyArgv => f.write_str("no command to run"),
            RunError::Spawn { argv0, .. } => write!(f, "{argv0} could not be started"),
            RunError::Io { argv0, .. } => write!(f, "{argv0}: input or output failed"),
            RunError::Exit { argv0, code, .. } => write!(f, "{argv0} failed (exit {code})"),
            RunError::Timeout { argv0 } => write!(f, "{argv0} timed out"),
        }
    }
}

impl std::error::Error for RunError {}

impl From<RunError> for OpError {
    fn from(e: RunError) -> Self {
        let user = e.to_string();
        let detail = match &e {
            RunError::Exit { stderr_tail, .. } => stderr_tail.clone(),
            RunError::Spawn { source, .. } | RunError::Io { source, .. } => source.to_string(),
            RunError::EmptyArgv | RunError::Timeout { .. } => String::new(),
        };
        OpError { user, detail }
    }
}

/// Applies `check`: a non-zero code of a checked command is an error that carries the stderr tail.
pub(crate) fn apply_check(argv0: &str, check: bool, out: Output) -> Result<Output, RunError> {
    if check && out.code != 0 {
        return Err(RunError::Exit {
            argv0: argv0.to_string(),
            code: out.code,
            stderr_tail: out.stderr,
        });
    }
    Ok(out)
}

/// Runs one command to its end. The command (and its secrets) is consumed and wiped.
pub trait Runner: Send + Sync {
    fn run(&self, cmd: Cmd) -> Result<Output, RunError>;

    /// Starts a command and does not wait for it: no input, its output thrown away, its own session (a browser
    /// that outlives the call). The default (used by fakes) just runs it.
    fn spawn_detached(&self, cmd: Cmd) -> Result<(), RunError> {
        self.run(cmd.check(false)).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    mod cmd {
        use super::*;

        #[test]
        fn new_uses_config_defaults() {
            // Arrange / Act
            let c = Cmd::new(&["ls", "-l"]);
            // Assert
            assert_eq!(c.argv, ["ls", "-l"]);
            assert!(c.check && matches!(c.stdin, Input::Null) && c.extra_fd.is_none());
            assert_eq!(
                (c.deadline, c.max_output),
                (config::DEFAULT_DEADLINE, config::DEFAULT_MAX_OUTPUT)
            );
        }

        #[test]
        fn builders_set_their_field() {
            // Arrange / Act
            let c = Cmd::new(&["x"])
                .stdin(Input::bytes(vec![1]))
                .extra_fd(Secret::new(vec![2]))
                .deadline(Duration::from_secs(1))
                .max_output(7)
                .check(false)
                .env("HOME", "/h");
            // Assert
            assert!(matches!(c.stdin, Input::Bytes(_)) && c.extra_fd.is_some() && !c.check);
            assert_eq!(
                (c.deadline, c.max_output, c.env),
                (
                    Duration::from_secs(1),
                    7,
                    vec![("HOME".into(), "/h".into())]
                )
            );
        }

        #[test]
        fn env_keeps_allowed_keys_and_refuses_the_fixed_and_loader_ones() {
            // Arrange / Act
            let allowed = Cmd::new(&["x"]).env("HOME", "/h").env("TERM", "dumb");
            let refused: Vec<Cmd> = [
                "PATH",
                "LC_ALL",
                "LANG",
                "LD_PRELOAD",
                "DYLD_INSERT_LIBRARIES",
                "",
                "A=B",
            ]
            .iter()
            .map(|k| Cmd::new(&["x"]).env(k, "v"))
            .collect();
            // Assert
            assert_eq!(allowed.env.len(), 2);
            assert!(allowed.validate().is_ok());
            for cmd in refused {
                assert!(cmd.env.is_empty());
                assert!(matches!(
                    cmd.validate(),
                    Err(RunError::Io { ref source, .. }) if source.kind() == std::io::ErrorKind::InvalidInput
                ));
            }
        }

        #[test]
        fn argv0_with_a_slash_must_be_absolute() {
            // Arrange / Act / Assert
            assert!(Cmd::new(&["/usr/bin/true"]).validate().is_ok());
            assert!(Cmd::new(&["true"]).validate().is_ok());
            for bad in ["./tool", "bin/tool", "../tool"] {
                assert!(
                    matches!(Cmd::new(&[bad]).validate(), Err(RunError::Io { .. })),
                    "{bad}"
                );
            }
        }

        #[test]
        fn argv0_of_empty_argv_is_empty() {
            // Arrange
            let c = Cmd::new::<&str>(&[]);
            // Act / Assert
            assert_eq!(c.argv0(), "");
        }

        #[test]
        fn debug_never_shows_secret_bytes_or_length() {
            // Arrange
            let c = Cmd::new(&["cryptsetup", "open"])
                .stdin(Input::Secret(Secret::from_string("pass-one-xyz".into())))
                .extra_fd(Secret::from_string("pass-two-xyz".into()));
            let b = Cmd::new(&["sfdisk"]).stdin(Input::bytes(b"pass-three-xyz".to_vec()));
            // Act
            let shown = format!("{c:?} {c:#?} {b:?}");
            // Assert
            assert!(!shown.contains("xyz"));
            assert!(shown.contains("Secret(..)") && shown.contains("Bytes(..)"));
        }
    }

    mod apply_check {
        use super::*;

        #[test]
        fn nonzero_with_check_is_exit_error_with_stderr() {
            // Arrange
            let out = Output::fail(32, "target is busy");
            // Act
            let r = apply_check("umount", true, out);
            // Assert
            assert!(
                matches!(r, Err(RunError::Exit { code: 32, ref stderr_tail, .. }) if stderr_tail == "target is busy")
            );
        }

        #[test]
        fn nonzero_without_check_returns_output() {
            // Arrange / Act
            let r = apply_check("x", false, Output::fail(2, ""));
            // Assert
            assert_eq!(r.map(|o| o.code).ok(), Some(2));
        }

        #[test]
        fn zero_with_check_returns_output() {
            // Arrange / Act
            let r = apply_check("x", true, Output::ok("hi"));
            // Assert
            assert_eq!(r.map(|o| o.stdout).ok().as_deref(), Some("hi"));
        }
    }

    mod run_error {
        use super::*;

        #[test]
        fn exit_converts_to_op_error_with_python_wording() {
            // Arrange
            let e = RunError::Exit {
                argv0: "mkfs.ext4".into(),
                code: 1,
                stderr_tail: "no space".into(),
            };
            // Act
            let op = OpError::from(e);
            // Assert
            assert_eq!(
                (op.user.as_str(), op.detail.as_str()),
                ("mkfs.ext4 failed (exit 1)", "no space")
            );
        }

        #[test]
        fn every_variant_has_user_text() {
            // Arrange
            let io = || std::io::Error::other("os says no");
            let all = [
                RunError::EmptyArgv,
                RunError::Spawn {
                    argv0: "a".into(),
                    source: io(),
                },
                RunError::Io {
                    argv0: "b".into(),
                    source: io(),
                },
                RunError::Timeout { argv0: "c".into() },
            ];
            // Act
            let ops: Vec<OpError> = all.into_iter().map(OpError::from).collect();
            // Assert
            let users: Vec<&str> = ops.iter().map(|o| o.user.as_str()).collect();
            assert_eq!(
                users,
                [
                    "no command to run",
                    "a could not be started",
                    "b: input or output failed",
                    "c timed out"
                ]
            );
            assert_eq!(ops[1].detail, "os says no");
            assert_eq!(ops[3].detail, "");
        }
    }

    mod strip_control {
        use super::*;

        #[test]
        fn controls_are_replaced_but_newline_tab_and_text_stay() {
            // Arrange
            let text = "a\u{1b}[31mred\u{7}\u{9b}x\u{7f}\r\n\tü";
            // Act
            let clean = strip_control(text);
            // Assert
            assert_eq!(
                clean,
                "a\u{FFFD}[31mred\u{FFFD}\u{FFFD}x\u{FFFD}\u{FFFD}\n\tü"
            );
        }
    }

    mod input {
        use super::*;

        #[test]
        fn default_is_null() {
            // Arrange / Act
            let i = Input::default();
            // Assert
            assert!(matches!(i, Input::Null));
        }
    }
}
