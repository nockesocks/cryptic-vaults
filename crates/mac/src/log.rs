//! The wrapper's log file. Printing would draw over the TUI, so errors go here, never to stdout.

use std::path::PathBuf;
use std::sync::Arc;

use crate::ports::{Clock, Fs};

pub struct Log {
    fs: Arc<dyn Fs>,
    clock: Arc<dyn Clock>,
    path: PathBuf,
}

impl Log {
    pub fn new(fs: Arc<dyn Fs>, clock: Arc<dyn Clock>, path: PathBuf) -> Self {
        Log { fs, clock, path }
    }

    /// Adds `<time> <msg>`. A log that cannot be written is not worth stopping for.
    pub fn write(&self, msg: &str) {
        let line = format!("{} {msg}\n", self.clock.timestamp());
        let _ = self.fs.append(&self.path, line.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::{FakeClock, FakeFs};

    mod write {
        use super::*;

        #[test]
        fn appends_timestamp_and_message_lines() {
            // Arrange
            let fs = Arc::new(FakeFs::new());
            let log = Log::new(fs.clone(), Arc::new(FakeClock::new()), "/c/log".into());
            // Act
            log.write("bridge: boom");
            log.write("second");
            // Assert
            assert_eq!(
                fs.content("/c/log").as_deref(),
                Some("2026-01-02 03:04:05 bridge: boom\n2026-01-02 03:04:05 second\n")
            );
        }

        #[test]
        fn unwritable_log_does_not_panic() {
            // Arrange
            let fs = Arc::new(FakeFs::new().failing("append"));
            let log = Log::new(fs, Arc::new(FakeClock::new()), "/c/log".into());
            // Act / Assert
            log.write("lost");
        }
    }
}
