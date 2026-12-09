//! A scripted runner for tests: answers by argv prefix and records every call.
//!
//! Test-only: this module exists for unit tests and for the `fake` feature, which is meant for the
//! dev-dependencies of other crates and must never be enabled in a build that ships.

use std::collections::VecDeque;
use std::fmt;
use std::sync::Mutex;

use zeroize::Zeroizing;

use super::{apply_check, Cmd, Input, Output, RunError, Runner};

/// One recorded call. Secret bytes are kept in wiping buffers and never printed; a test asks
/// `stdin_is` / `extra_fd_is` whether they equal what it expects.
#[derive(Clone)]
pub struct Call {
    pub argv: Vec<String>,
    stdin: Option<Zeroizing<Vec<u8>>>,
    extra_fd: Option<Zeroizing<Vec<u8>>>,
    pub check: bool,
}

impl Call {
    /// Whether stdin carried exactly `expected`.
    pub fn stdin_is(&self, expected: &[u8]) -> bool {
        self.stdin.as_deref().map(Vec::as_slice) == Some(expected)
    }

    /// Whether the extra file descriptor carried exactly `expected`.
    pub fn extra_fd_is(&self, expected: &[u8]) -> bool {
        self.extra_fd.as_deref().map(Vec::as_slice) == Some(expected)
    }

    pub fn had_stdin(&self) -> bool {
        self.stdin.is_some()
    }

    pub fn had_extra_fd(&self) -> bool {
        self.extra_fd.is_some()
    }
}

impl PartialEq for Call {
    fn eq(&self, other: &Self) -> bool {
        self.argv == other.argv
            && self.check == other.check
            && self.stdin.as_deref() == other.stdin.as_deref()
            && self.extra_fd.as_deref() == other.extra_fd.as_deref()
    }
}

impl Eq for Call {}

impl fmt::Debug for Call {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let shown = |field: &Option<Zeroizing<Vec<u8>>>| field.as_ref().map(|_| "<secret>");
        f.debug_struct("Call")
            .field("argv", &self.argv)
            .field("stdin", &shown(&self.stdin))
            .field("extra_fd", &shown(&self.extra_fd))
            .field("check", &self.check)
            .finish()
    }
}

struct Rule {
    prefix: Vec<String>,
    replies: VecDeque<Result<Output, RunError>>,
}

#[derive(Default)]
pub struct FakeRunner {
    rules: Mutex<Vec<Rule>>,
    calls: Mutex<Vec<Call>>,
}

fn locked<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl FakeRunner {
    pub fn new() -> Self {
        Self::default()
    }

    /// Answers calls whose argv starts with `prefix`: each reply once, in order; the last one repeats.
    /// Rules are tried in the order they were added. A call that matches no rule succeeds with empty output.
    pub fn on(self, prefix: &[&str], replies: Vec<Result<Output, RunError>>) -> Self {
        locked(&self.rules).push(Rule {
            prefix: prefix.iter().map(|p| p.to_string()).collect(),
            replies: replies.into(),
        });
        self
    }

    /// Shorthand: every matching call returns `out`.
    pub fn always(self, prefix: &[&str], out: Output) -> Self {
        self.on(prefix, vec![Ok(out)])
    }

    pub fn calls(&self) -> Vec<Call> {
        locked(&self.calls).clone()
    }

    /// The argv of every call, in order.
    pub fn argvs(&self) -> Vec<Vec<String>> {
        locked(&self.calls).iter().map(|c| c.argv.clone()).collect()
    }
}

fn next_reply(rules: &mut [Rule], argv: &[String]) -> Result<Output, RunError> {
    for rule in rules.iter_mut() {
        if argv.starts_with(&rule.prefix) && !rule.replies.is_empty() {
            if rule.replies.len() == 1 {
                return match &rule.replies[0] {
                    Ok(o) => Ok(o.clone()),
                    Err(e) => Err(copy_error(e)),
                };
            }
            if let Some(reply) = rule.replies.pop_front() {
                return reply;
            }
        }
    }
    Ok(Output::ok(""))
}

fn copy_error(e: &RunError) -> RunError {
    match e {
        RunError::EmptyArgv => RunError::EmptyArgv,
        RunError::Spawn { argv0, source } => RunError::Spawn {
            argv0: argv0.clone(),
            source: std::io::Error::new(source.kind(), source.to_string()),
        },
        RunError::Io { argv0, source } => RunError::Io {
            argv0: argv0.clone(),
            source: std::io::Error::new(source.kind(), source.to_string()),
        },
        RunError::Exit {
            argv0,
            code,
            stderr_tail,
        } => RunError::Exit {
            argv0: argv0.clone(),
            code: *code,
            stderr_tail: stderr_tail.clone(),
        },
        RunError::Timeout { argv0 } => RunError::Timeout {
            argv0: argv0.clone(),
        },
    }
}

impl Runner for FakeRunner {
    fn run(&self, cmd: Cmd) -> Result<Output, RunError> {
        if cmd.argv.is_empty() {
            return Err(RunError::EmptyArgv);
        }
        cmd.validate()?;
        let stdin = match &cmd.stdin {
            Input::Null => None,
            Input::Secret(s) => Some(Zeroizing::new(s.as_bytes().to_vec())),
            Input::Bytes(b) => Some(b.clone()),
        };
        locked(&self.calls).push(Call {
            argv: cmd.argv.clone(),
            stdin,
            extra_fd: cmd
                .extra_fd
                .as_ref()
                .map(|s| Zeroizing::new(s.as_bytes().to_vec())),
            check: cmd.check,
        });
        let reply = next_reply(&mut locked(&self.rules), &cmd.argv)?;
        apply_check(cmd.argv0(), cmd.check, reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secret::Secret;

    mod run {
        use super::*;

        #[test]
        fn unmatched_call_succeeds_empty_and_is_recorded() {
            // Arrange
            let r = FakeRunner::new();
            // Act
            let out = r.run(Cmd::new(&["udevadm", "settle"]));
            // Assert
            assert_eq!(out.ok(), Some(Output::ok("")));
            assert_eq!(
                r.argvs(),
                vec![vec!["udevadm".to_string(), "settle".to_string()]]
            );
        }

        #[test]
        fn replies_come_in_order_and_the_last_repeats() {
            // Arrange
            let r = FakeRunner::new().on(
                &["lsblk"],
                vec![Ok(Output::ok("one")), Ok(Output::ok("two"))],
            );
            // Act
            let got: Vec<String> = (0..3)
                .filter_map(|_| r.run(Cmd::new(&["lsblk", "-J"])).ok())
                .map(|o| o.stdout)
                .collect();
            // Assert
            assert_eq!(got, ["one", "two", "two"]);
        }

        #[test]
        fn scripted_error_repeats_as_error() {
            // Arrange
            let r =
                FakeRunner::new().on(&["x"], vec![Err(RunError::Timeout { argv0: "x".into() })]);
            // Act
            let a = r.run(Cmd::new(&["x"]));
            let b = r.run(Cmd::new(&["x"]));
            // Assert
            assert!(
                matches!(a, Err(RunError::Timeout { .. }))
                    && matches!(b, Err(RunError::Timeout { .. }))
            );
        }

        #[test]
        fn nonzero_with_check_is_exit_error() {
            // Arrange
            let r = FakeRunner::new().always(&["mount"], Output::fail(32, "busy"));
            // Act
            let res = r.run(Cmd::new(&["mount", "/dev/x"]));
            // Assert
            assert!(matches!(res, Err(RunError::Exit { code: 32, .. })));
        }

        #[test]
        fn nonzero_without_check_returns_code() {
            // Arrange
            let r = FakeRunner::new().always(&["cryptsetup"], Output::fail(2, "no key"));
            // Act
            let res = r.run(Cmd::new(&["cryptsetup", "open"]).check(false));
            // Assert
            assert_eq!(res.map(|o| o.code).ok(), Some(2));
        }

        #[test]
        fn first_matching_rule_with_replies_wins() {
            // Arrange
            let r = FakeRunner::new()
                .always(&["a"], Output::ok("general"))
                .always(&["a", "b"], Output::ok("specific"));
            // Act
            let out = r.run(Cmd::new(&["a", "b"]));
            // Assert
            assert_eq!(out.map(|o| o.stdout).ok().as_deref(), Some("general"));
        }

        #[test]
        fn secret_and_extra_fd_are_recorded() {
            // Arrange
            let r = FakeRunner::new();
            let cmd = Cmd::new(&["cryptsetup", "luksChangeKey", "/dev/fd/3"])
                .stdin(Input::Secret(Secret::from_string("old".into())))
                .extra_fd(Secret::from_string("new".into()));
            // Act
            let _ = r.run(cmd);
            // Assert
            let c = &r.calls()[0];
            assert!(c.stdin_is(b"old") && c.extra_fd_is(b"new"));
            assert!(!c.stdin_is(b"new") && !c.extra_fd_is(b"old"));
        }

        #[test]
        fn recorded_call_debug_hides_the_secrets() {
            // Arrange
            let r = FakeRunner::new();
            let cmd = Cmd::new(&["cryptsetup", "open"])
                .stdin(Input::Secret(Secret::from_string("hunter2".into())))
                .extra_fd(Secret::from_string("swordfish".into()));
            // Act
            let _ = r.run(cmd);
            let shown = format!("{:?} {:#?}", r.calls()[0], r.calls());
            // Assert
            assert!(shown.contains("<secret>"));
            assert!(!shown.contains("hunter2") && !shown.contains("swordfish"));
            assert!(!shown.contains("104")); // no byte list either
        }

        #[test]
        fn invalid_command_is_refused_before_it_is_recorded() {
            // Arrange
            let r = FakeRunner::new();
            // Act
            let res = r.run(Cmd::new(&["tool"]).env("LD_PRELOAD", "/x"));
            // Assert
            assert!(matches!(res, Err(RunError::Io { .. })));
            assert!(r.calls().is_empty());
        }

        #[test]
        fn empty_argv_is_error() {
            // Arrange
            let r = FakeRunner::new();
            // Act
            let res = r.run(Cmd::new::<&str>(&[]));
            // Assert
            assert!(matches!(res, Err(RunError::EmptyArgv)));
        }

        #[test]
        fn every_error_kind_survives_a_repeat() {
            // Arrange
            let io = || std::io::Error::other("x");
            let r = FakeRunner::new()
                .always(&["s"], Output::ok(""))
                .on(
                    &["a"],
                    vec![Err(RunError::Spawn {
                        argv0: "a".into(),
                        source: io(),
                    })],
                )
                .on(
                    &["b"],
                    vec![Err(RunError::Io {
                        argv0: "b".into(),
                        source: io(),
                    })],
                )
                .on(
                    &["c"],
                    vec![Err(RunError::Exit {
                        argv0: "c".into(),
                        code: 1,
                        stderr_tail: "e".into(),
                    })],
                )
                .on(&["d"], vec![Err(RunError::EmptyArgv)]);
            // Act
            let kinds: Vec<bool> = ["a", "b", "c", "d"]
                .iter()
                .map(|p| r.run(Cmd::new(&[*p])).is_err())
                .collect();
            // Assert
            assert_eq!(kinds, [true; 4]);
        }
    }
}
