//! The edges of the wrapper: files, time, the terminal and programs that need the terminal.
//! Processes that are captured go through core's `Runner`; the QMP socket has its own traits in `qmp.rs`.
//! Tests script all of them, so no test starts a VM, asks for sudo or touches a disk.

use std::io;
use std::path::Path;
use std::time::Duration;

pub trait Fs: Send + Sync {
    /// The text of a regular file within `config::REQUEST_MAX_BYTES`; a link, folder, pipe or larger file is
    /// `InvalidData`, and it never waits.
    fn read_to_string(&self, path: &Path) -> io::Result<String>;
    /// Creates or replaces a file (never through a symbolic link) with `config::FILE_MODE`.
    fn write(&self, path: &Path, data: &[u8]) -> io::Result<()>;
    /// Adds to the end of a file, creating it (never through a symbolic link).
    fn append(&self, path: &Path, data: &[u8]) -> io::Result<()>;
    /// Fails, with the reason in words, unless `path` is a real folder (not a symbolic link) owned by `uid`. The
    /// wrapper runs as root over folders the user can change, so it uses only such folders.
    fn check_private_dir(&self, path: &Path, uid: u32) -> io::Result<()>;
    /// Removes the file or link itself, never anything it points to.
    fn remove_file(&self, path: &Path) -> io::Result<()>;
    /// File names in a folder, sorted, without dot files. A missing folder is empty.
    fn list(&self, dir: &Path) -> io::Result<Vec<String>>;
    fn exists(&self, path: &Path) -> bool;
    /// Whether the path is a mount point (a symbolic link is not).
    fn is_mount(&self, path: &Path) -> bool;
    /// Changes the owner and/or group (`None` keeps it); a symbolic link itself is changed, never its target.
    fn chown(&self, path: &Path, uid: Option<u32>, gid: Option<u32>) -> io::Result<()>;
    /// Opens read-only and closes at once; nothing is read.
    fn probe_open(&self, path: &Path) -> io::Result<()>;
}

pub trait Clock: Send + Sync {
    /// Time since the clock started; only differences are meaningful.
    fn now(&self) -> Duration;
    fn sleep(&self, duration: Duration);
    /// Local time as `YYYY-MM-DD HH:MM:SS`, for the log file.
    fn timestamp(&self) -> String;
}

pub trait Console: Send + Sync {
    /// The `::` status line.
    fn say(&self, msg: &str);
    /// Text and a newline.
    fn line(&self, text: &str);
    /// Text exactly as given (the terminal reset sequence).
    fn raw(&self, text: &str);
    fn stdout_is_tty(&self) -> bool;
    fn stdin_is_tty(&self) -> bool;
    /// Asks a question and returns the answer line (empty at end of input).
    fn prompt(&self, question: &str) -> String;
    /// Text and a newline on stderr.
    fn error_line(&self, text: &str);
    /// Ctrl+C belongs to the TUI: this process no longer reacts to SIGINT (a child started afterwards inherits that).
    fn ignore_interrupt(&self);
}

/// Where a program's standard output goes when it runs with the user's terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Out {
    Inherit,
    Null,
}

/// Runs a program on the user's terminal (stdin, stderr and, as asked, stdout shared) and waits for it, with no
/// deadline: the user watches it (an image build, the TUI). Used only where output or input must reach the user.
pub trait Interactive: Send + Sync {
    /// The exit code (the negated signal number when a signal ended it).
    fn run(&self, argv: &[String], out: Out) -> io::Result<i32>;
}
