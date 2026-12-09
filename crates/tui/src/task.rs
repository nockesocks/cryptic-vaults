//! The task screen's state: a core task runs on a job thread and reports through a channel; this keeps what it
//! said (progress, status, log lines) and how it ended. Nothing here waits: `drain` takes what has arrived.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cryptic_vaults_core::ctx::{Level, TaskEvent};
use cryptic_vaults_core::error::TaskError;

use crate::actions::Retry;
use crate::app::{LogLine, Scroll};
use crate::source::Tone;

/// A successful auto-closing task stays this long, so the result can be read.
pub const AUTO_CLOSE: Duration = Duration::from_millis(800);
pub const STATUS_DONE: &str = "done";
pub const STATUS_FAILED: &str = "failed — see log above";
pub const STATUS_CANCELLING: &str = "cancelling…";
pub const CANCELLED_LINE: &str = "✘ cancelled";

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Progress {
    /// Working, no fraction known.
    Indeterminate,
    Fraction(f64),
}

pub struct TaskView {
    pub id: u64,
    pub title: String,
    pub auto_close: bool,
    pub progress: Progress,
    pub status: Option<(String, Tone)>,
    pub lines: Vec<LogLine>,
    pub done: bool,
    pub ok: bool,
    pub wrong_pw: bool,
    pub cancelling: bool,
    pub cancel: Arc<AtomicBool>,
    pub close_at: Option<Instant>,
    pub scroll: Scroll,
    /// The log follows its newest line until the user scrolls up.
    pub follow: std::cell::Cell<bool>,
    /// What to do when the passphrase was wrong.
    pub retry: Option<Retry>,
    pub started: Instant,
    events: Receiver<TaskEvent>,
}

fn tone_of(level: Level) -> Tone {
    match level {
        Level::Cmd | Level::Out => Tone::Subtext0,
        Level::Err => Tone::Peach,
        Level::Info => Tone::Text,
        Level::Ok => Tone::Green,
        Level::Warn => Tone::Yellow,
        Level::Error => Tone::Red,
    }
}

impl TaskView {
    pub fn new(
        id: u64,
        title: &str,
        auto_close: bool,
        retry: Option<Retry>,
        events: Receiver<TaskEvent>,
        cancel: Arc<AtomicBool>,
    ) -> TaskView {
        TaskView {
            id,
            title: title.to_string(),
            auto_close,
            progress: Progress::Indeterminate,
            status: None,
            lines: Vec::new(),
            done: false,
            ok: false,
            wrong_pw: false,
            cancelling: false,
            cancel,
            close_at: None,
            scroll: Scroll::at_end(),
            follow: std::cell::Cell::new(true),
            retry,
            started: Instant::now(),
            events,
        }
    }

    /// Takes what the task has reported so far; returns the new log lines (the command log keeps them too).
    pub fn drain(&mut self) -> Vec<LogLine> {
        let mut fresh = Vec::new();
        while let Ok(event) = self.events.try_recv() {
            match event {
                TaskEvent::Log(level, text) => fresh.push(LogLine {
                    text,
                    tone: tone_of(level),
                }),
                TaskEvent::Progress(None) => self.progress = Progress::Indeterminate,
                TaskEvent::Progress(Some(f)) => {
                    self.progress = Progress::Fraction(if f.is_finite() {
                        f.clamp(0.0, 1.0)
                    } else {
                        0.0
                    })
                }
                TaskEvent::Status(text) => {
                    if !self.cancelling {
                        self.status = Some((text, Tone::Subtext0));
                    }
                }
            }
        }
        self.lines.extend(fresh.iter().cloned());
        fresh
    }

    /// The task ended: the outcome line, the status, the buttons. Returns the lines added.
    pub fn finish(&mut self, result: Result<(), TaskError>, now: Instant) -> Vec<LogLine> {
        let mut fresh = self.drain();
        let mut say = |view: &mut TaskView, text: String, tone: Tone| {
            let line = LogLine { text, tone };
            view.lines.push(line.clone());
            fresh.push(line);
        };
        match &result {
            Ok(()) => self.ok = true,
            Err(TaskError::Op(e)) => {
                say(self, format!("✘ {}", e.user), Tone::Red);
                let detail = e.detail.trim();
                if !detail.is_empty() && !self.lines.iter().any(|l| l.text.contains(detail)) {
                    say(self, detail.to_string(), Tone::Peach);
                }
            }
            Err(TaskError::WrongPassphrase(text)) => {
                self.wrong_pw = true;
                say(self, format!("✘ {text}"), Tone::Red);
            }
            Err(TaskError::Cancelled) => say(self, CANCELLED_LINE.to_string(), Tone::Yellow),
        }
        self.done = true;
        self.cancelling = false;
        if self.ok {
            self.progress = Progress::Fraction(1.0);
            self.status = Some((STATUS_DONE.into(), Tone::Green));
            if self.auto_close {
                self.close_at = Some(now + AUTO_CLOSE);
            }
        } else {
            self.status = Some((STATUS_FAILED.into(), Tone::Red));
        }
        fresh
    }

    /// Cancel works only while the task runs; the task itself decides when it looks at the flag.
    pub fn request_cancel(&mut self) {
        if self.done || self.cancelling {
            return;
        }
        self.cancel.store(true, Ordering::SeqCst);
        self.cancelling = true;
        self.status = Some((STATUS_CANCELLING.into(), Tone::Yellow));
    }

    /// Whether the auto-close time has come.
    pub fn auto_close_due(&self, now: Instant) -> bool {
        self.close_at.is_some_and(|t| now >= t)
    }

    /// What Copy log copies: the title, then every line.
    pub fn copy_text(&self) -> String {
        std::iter::once(self.title.as_str())
            .chain(self.lines.iter().map(|l| l.text.as_str()))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// Shows no content: a form holds passphrases.
impl std::fmt::Debug for TaskView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TaskView(..)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cryptic_vaults_core::error::OpError;
    use std::sync::mpsc::{channel, Sender};

    fn view(auto_close: bool) -> (TaskView, Sender<TaskEvent>) {
        let (tx, rx) = channel();
        let v = TaskView::new(
            1,
            "Mounting /dev/sdb1",
            auto_close,
            None,
            rx,
            Arc::default(),
        );
        (v, tx)
    }

    mod drain {
        use super::*;

        #[test]
        fn log_progress_and_status_events_are_kept_in_order() {
            // Arrange
            let (mut v, tx) = view(false);
            tx.send(TaskEvent::Log(Level::Info, "one".into())).unwrap();
            tx.send(TaskEvent::Progress(Some(0.4))).unwrap();
            tx.send(TaskEvent::Status("writing".into())).unwrap();
            tx.send(TaskEvent::Log(Level::Ok, "two".into())).unwrap();
            // Act
            let fresh = v.drain();
            // Assert
            assert_eq!(fresh.len(), 2);
            assert_eq!(v.lines[1].tone, Tone::Green);
            assert_eq!(v.progress, Progress::Fraction(0.4));
            assert_eq!(v.status, Some(("writing".into(), Tone::Subtext0)));
        }

        #[test]
        fn progress_none_goes_back_to_indeterminate_and_a_fraction_is_clamped() {
            // Arrange
            let (mut v, tx) = view(false);
            tx.send(TaskEvent::Progress(Some(7.0))).unwrap();
            v.drain();
            let clamped = v.progress;
            tx.send(TaskEvent::Progress(None)).unwrap();
            // Act
            v.drain();
            // Assert
            assert_eq!(clamped, Progress::Fraction(1.0));
            assert_eq!(v.progress, Progress::Indeterminate);
        }
    }

    mod finish {
        use super::*;

        #[test]
        fn success_fills_the_bar_says_done_and_schedules_the_auto_close() {
            // Arrange
            let (mut v, _tx) = view(true);
            let now = Instant::now();
            // Act
            v.finish(Ok(()), now);
            // Assert
            assert!(v.done && v.ok);
            assert_eq!(v.progress, Progress::Fraction(1.0));
            assert_eq!(v.status, Some((STATUS_DONE.into(), Tone::Green)));
            assert!(!v.auto_close_due(now));
            assert!(v.auto_close_due(now + AUTO_CLOSE));
        }

        #[test]
        fn success_without_auto_close_stays_open() {
            // Arrange
            let (mut v, _tx) = view(false);
            // Act
            v.finish(Ok(()), Instant::now());
            // Assert
            assert!(v.close_at.is_none());
        }

        #[test]
        fn failure_logs_the_user_text_and_new_detail_once() {
            // Arrange
            let (mut v, tx) = view(true);
            tx.send(TaskEvent::Log(Level::Err, "target is busy".into()))
                .unwrap();
            let err = OpError::with_detail("mount failed (exit 32)", "target is busy");
            // Act
            v.finish(Err(TaskError::Op(err)), Instant::now());
            // Assert: the detail was already in the log, so it is not repeated
            let texts: Vec<&str> = v.lines.iter().map(|l| l.text.as_str()).collect();
            assert_eq!(texts, ["target is busy", "✘ mount failed (exit 32)"]);
            assert_eq!(v.status, Some((STATUS_FAILED.into(), Tone::Red)));
            assert!(v.close_at.is_none() && !v.ok);
        }

        #[test]
        fn detail_not_yet_shown_is_added() {
            // Arrange
            let (mut v, _tx) = view(false);
            let err = OpError::with_detail("could not remove /m", "Device busy");
            // Act
            v.finish(Err(TaskError::Op(err)), Instant::now());
            // Assert
            assert_eq!(v.lines.last().unwrap().text, "Device busy");
        }

        #[test]
        fn wrong_passphrase_is_flagged_for_a_retry() {
            // Arrange
            let (mut v, _tx) = view(true);
            // Act
            v.finish(
                Err(TaskError::WrongPassphrase("wrong passphrase".into())),
                Instant::now(),
            );
            // Assert
            assert!(v.wrong_pw && !v.ok);
            assert_eq!(v.lines[0].text, "✘ wrong passphrase");
        }

        #[test]
        fn cancelled_says_so() {
            // Arrange
            let (mut v, _tx) = view(false);
            v.request_cancel();
            // Act
            v.finish(Err(TaskError::Cancelled), Instant::now());
            // Assert
            assert_eq!(v.lines[0].text, CANCELLED_LINE);
            assert!(!v.cancelling);
        }

        #[test]
        fn events_sent_before_the_end_are_not_lost() {
            // Arrange
            let (mut v, tx) = view(false);
            tx.send(TaskEvent::Log(Level::Ok, "✔ done thing".into()))
                .unwrap();
            // Act
            let fresh = v.finish(Ok(()), Instant::now());
            // Assert
            assert_eq!(fresh[0].text, "✔ done thing");
        }
    }

    mod request_cancel {
        use super::*;

        #[test]
        fn sets_the_flag_and_the_status_while_running() {
            // Arrange
            let (mut v, _tx) = view(false);
            // Act
            v.request_cancel();
            // Assert
            assert!(v.cancel.load(Ordering::SeqCst));
            assert_eq!(v.status, Some((STATUS_CANCELLING.into(), Tone::Yellow)));
        }

        #[test]
        fn after_the_end_it_does_nothing() {
            // Arrange
            let (mut v, _tx) = view(false);
            v.finish(Ok(()), Instant::now());
            // Act
            v.request_cancel();
            // Assert
            assert!(!v.cancel.load(Ordering::SeqCst));
        }
    }

    mod copy_text {
        use super::*;

        #[test]
        fn is_the_title_then_the_lines() {
            // Arrange
            let (mut v, tx) = view(false);
            tx.send(TaskEvent::Log(Level::Info, "a".into())).unwrap();
            v.drain();
            // Act
            let text = v.copy_text();
            // Assert
            assert_eq!(text, "Mounting /dev/sdb1\na");
        }
    }
}
