//! What a task works with: the runner, the filesystem, a channel to report on, and a cancel flag.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;

use crate::error::{OpError, TaskError};
use crate::runner::{strip_control, Cmd, Output, Runner};
use crate::sys::Sys;

/// How a log line is meant to look.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// `$ argv` of a command that is about to run.
    Cmd,
    Out,
    Err,
    Info,
    Ok,
    Warn,
    Error,
}

/// What a task tells whoever started it. Text is plain, never markup.
#[derive(Debug, Clone, PartialEq)]
pub enum TaskEvent {
    Log(Level, String),
    /// `None` is "working, no fraction known".
    Progress(Option<f64>),
    Status(String),
}

pub struct Ctx<'a> {
    pub runner: &'a dyn Runner,
    pub sys: &'a dyn Sys,
    pub events: Sender<TaskEvent>,
    pub cancel: Arc<AtomicBool>,
}

impl<'a> Ctx<'a> {
    pub fn new(
        runner: &'a dyn Runner,
        sys: &'a dyn Sys,
        events: Sender<TaskEvent>,
        cancel: Arc<AtomicBool>,
    ) -> Self {
        Ctx {
            runner,
            sys,
            events,
            cancel,
        }
    }

    fn send(&self, event: TaskEvent) {
        // The receiver is gone when the screen was closed: nobody is listening, the work goes on.
        let _ = self.events.send(event);
    }

    pub fn log(&self, level: Level, text: &str) {
        self.send(TaskEvent::Log(level, strip_control(text)));
    }

    pub fn info(&self, text: &str) {
        self.log(Level::Info, text);
    }

    pub fn ok(&self, text: &str) {
        self.log(Level::Ok, text);
    }

    pub fn warn(&self, text: &str) {
        self.log(Level::Warn, text);
    }

    pub fn err(&self, text: &str) {
        self.log(Level::Error, text);
    }

    pub fn progress(&self, fraction: Option<f64>) {
        self.send(TaskEvent::Progress(fraction));
    }

    pub fn status(&self, text: &str) {
        self.send(TaskEvent::Status(strip_control(text)));
    }

    /// Runs a command. Logs `$ argv` (never stdin or a secret), then the stdout and stderr tails.
    /// A failure becomes an `OpError` in the Python app's words: `<argv0> failed (exit N)`.
    pub fn run(&self, cmd: Cmd) -> Result<Output, OpError> {
        self.log(Level::Cmd, &format!("$ {}", cmd.argv.join(" ")));
        match self.runner.run(cmd) {
            Ok(out) => {
                self.log_tail(Level::Out, &out.stdout);
                self.log_tail(Level::Err, &out.stderr);
                Ok(out)
            }
            Err(e) => {
                let op = OpError::from(e);
                self.log_tail(Level::Err, &op.detail);
                Err(op)
            }
        }
    }

    fn log_tail(&self, level: Level, text: &str) {
        let text = text.trim();
        if !text.is_empty() {
            self.log(level, text);
        }
    }

    /// `udevadm settle`: waits for device nodes to appear. Its result does not matter.
    pub fn settle(&self) {
        let _ = self
            .runner
            .run(Cmd::new(&["udevadm", "settle"]).check(false));
    }

    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    pub fn check_cancel(&self) -> Result<(), TaskError> {
        if self.cancelled() {
            Err(TaskError::Cancelled)
        } else {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runner::{FakeRunner, Input, RunError};
    use crate::secret::Secret;
    use crate::sys::FakeSys;
    use std::sync::mpsc::{channel, Receiver};

    fn events(rx: &Receiver<TaskEvent>) -> Vec<TaskEvent> {
        rx.try_iter().collect()
    }

    mod run {
        use super::*;

        #[test]
        fn success_logs_command_then_output_tails() {
            // Arrange
            let runner = FakeRunner::new().always(
                &["lsblk"],
                Output {
                    code: 0,
                    stdout: " out \n".into(),
                    stderr: "warn\n".into(),
                },
            );
            let sys = FakeSys::new();
            let (tx, rx) = channel();
            let ctx = Ctx::new(&runner, &sys, tx, Arc::default());
            // Act
            let out = ctx.run(Cmd::new(&["lsblk", "-J"]));
            // Assert
            assert_eq!(out.map(|o| o.code).ok(), Some(0));
            assert_eq!(
                events(&rx),
                [
                    TaskEvent::Log(Level::Cmd, "$ lsblk -J".into()),
                    TaskEvent::Log(Level::Out, "out".into()),
                    TaskEvent::Log(Level::Err, "warn".into()),
                ]
            );
        }

        #[test]
        fn failure_logs_stderr_and_returns_python_wording() {
            // Arrange
            let runner =
                FakeRunner::new().always(&["umount"], Output::fail(32, "target is busy\n"));
            let sys = FakeSys::new();
            let (tx, rx) = channel();
            let ctx = Ctx::new(&runner, &sys, tx, Arc::default());
            // Act
            let res = ctx.run(Cmd::new(&["umount", "/m"]));
            // Assert
            assert_eq!(
                res.err(),
                Some(OpError::with_detail(
                    "umount failed (exit 32)",
                    "target is busy\n"
                ))
            );
            assert_eq!(
                events(&rx).last(),
                Some(&TaskEvent::Log(Level::Err, "target is busy".into()))
            );
        }

        #[test]
        fn control_characters_never_reach_the_log() {
            // Arrange
            let runner = FakeRunner::new().always(
                &["tool"],
                Output {
                    code: 0,
                    stdout: "ok\u{1b}[2J\n".into(),
                    stderr: "bell\u{7}\n".into(),
                },
            );
            let sys = FakeSys::new();
            let (tx, rx) = channel();
            let ctx = Ctx::new(&runner, &sys, tx, Arc::default());
            // Act
            let _ = ctx.run(Cmd::new(&["tool", "a\u{1b}]0;x\u{7}b"]));
            // Assert
            assert_eq!(
                events(&rx),
                [
                    TaskEvent::Log(Level::Cmd, "$ tool a\u{FFFD}]0;x\u{FFFD}b".into()),
                    TaskEvent::Log(Level::Out, "ok\u{FFFD}[2J".into()),
                    TaskEvent::Log(Level::Err, "bell\u{FFFD}".into()),
                ]
            );
        }

        #[test]
        fn secret_never_reaches_the_log() {
            // Arrange
            let runner = FakeRunner::new();
            let sys = FakeSys::new();
            let (tx, rx) = channel();
            let ctx = Ctx::new(&runner, &sys, tx, Arc::default());
            let cmd = Cmd::new(&["cryptsetup", "open", "--key-file=-", "/dev/x", "n"])
                .stdin(Input::Secret(Secret::from_string("topsecret".into())))
                .extra_fd(Secret::from_string("alsosecret".into()));
            // Act
            let _ = ctx.run(cmd);
            // Assert
            let shown = format!("{:?}", events(&rx));
            assert!(!shown.contains("secret"));
        }

        #[test]
        fn spawn_failure_is_an_op_error_with_detail_logged() {
            // Arrange
            let io = std::io::Error::other("no such file");
            let runner = FakeRunner::new().on(
                &["nope"],
                vec![Err(RunError::Spawn {
                    argv0: "nope".into(),
                    source: io,
                })],
            );
            let sys = FakeSys::new();
            let (tx, rx) = channel();
            let ctx = Ctx::new(&runner, &sys, tx, Arc::default());
            // Act
            let res = ctx.run(Cmd::new(&["nope"]));
            // Assert
            assert_eq!(
                res.map_err(|e| e.user).err().as_deref(),
                Some("nope could not be started")
            );
            assert_eq!(
                events(&rx).last(),
                Some(&TaskEvent::Log(Level::Err, "no such file".into()))
            );
        }

        #[test]
        fn closed_channel_does_not_stop_the_work() {
            // Arrange
            let runner = FakeRunner::new();
            let sys = FakeSys::new();
            let (tx, rx) = channel();
            drop(rx);
            let ctx = Ctx::new(&runner, &sys, tx, Arc::default());
            // Act
            let res = ctx.run(Cmd::new(&["true"]));
            // Assert
            assert!(res.is_ok());
        }
    }

    mod reporting {
        use super::*;

        #[test]
        fn each_helper_sends_its_event() {
            // Arrange
            let (runner, sys) = (FakeRunner::new(), FakeSys::new());
            let (tx, rx) = channel();
            let ctx = Ctx::new(&runner, &sys, tx, Arc::default());
            // Act
            ctx.info("i");
            ctx.ok("o");
            ctx.warn("w");
            ctx.err("e");
            ctx.progress(Some(0.5));
            ctx.progress(None);
            ctx.status("s");
            ctx.info("a\u{1b}b\nc");
            // Assert
            assert_eq!(
                events(&rx),
                [
                    TaskEvent::Log(Level::Info, "i".into()),
                    TaskEvent::Log(Level::Ok, "o".into()),
                    TaskEvent::Log(Level::Warn, "w".into()),
                    TaskEvent::Log(Level::Error, "e".into()),
                    TaskEvent::Progress(Some(0.5)),
                    TaskEvent::Progress(None),
                    TaskEvent::Status("s".into()),
                    TaskEvent::Log(Level::Info, "a\u{FFFD}b\nc".into()),
                ]
            );
        }
    }

    mod settle {
        use super::*;

        #[test]
        fn runs_udevadm_settle_and_ignores_failure() {
            // Arrange
            let runner = FakeRunner::new().always(&["udevadm"], Output::fail(1, "x"));
            let sys = FakeSys::new();
            let (tx, _rx) = channel();
            let ctx = Ctx::new(&runner, &sys, tx, Arc::default());
            // Act
            ctx.settle();
            // Assert
            assert_eq!(
                runner.argvs(),
                vec![vec!["udevadm".to_string(), "settle".to_string()]]
            );
        }
    }

    mod cancel {
        use super::*;

        #[test]
        fn flag_turns_check_cancel_into_cancelled() {
            // Arrange
            let (runner, sys) = (FakeRunner::new(), FakeSys::new());
            let (tx, _rx) = channel();
            let flag = Arc::new(AtomicBool::new(false));
            let ctx = Ctx::new(&runner, &sys, tx, Arc::clone(&flag));
            // Act
            let before = ctx.check_cancel();
            flag.store(true, Ordering::SeqCst);
            let after = ctx.check_cancel();
            // Assert
            assert!(before.is_ok());
            assert_eq!(after.err(), Some(TaskError::Cancelled));
            assert!(ctx.cancelled());
        }
    }
}
