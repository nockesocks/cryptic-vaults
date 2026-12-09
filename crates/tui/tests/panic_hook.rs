//! The panic hook gives the terminal back for a UI-thread panic only. Own test binary: it sets the process hook.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tui::jobs::{Jobs, JOB_PANICKED};
use tui::source::{Listing, Section, Source};

static RESTORED: AtomicUsize = AtomicUsize::new(0);

struct Panicking;

impl Source for Panicking {
    fn devices(&self, _: bool) -> Result<Listing, String> {
        panic!("boom in a job")
    }
    fn details(&self, _: &str) -> Result<Vec<Section>, String> {
        panic!("boom in a job")
    }
}

#[test]
fn only_a_ui_thread_panic_restores_the_terminal() {
    // Arrange
    tui::term::install_panic_hooks(|| {
        RESTORED.fetch_add(1, Ordering::SeqCst);
    });
    let source: Arc<dyn Source> = Arc::new(Panicking);
    let mut jobs = Jobs::default();
    // Act: a job thread panics and is caught.
    jobs.details(&source, "/dev/x", Vec::new());
    let start = Instant::now();
    let mut done = Vec::new();
    while done.is_empty() && start.elapsed() < Duration::from_secs(5) {
        done = jobs.poll();
        std::thread::sleep(Duration::from_millis(5));
    }
    // Assert
    assert!(format!("{done:?}").contains(JOB_PANICKED));
    assert_eq!(RESTORED.load(Ordering::SeqCst), 0);
    // Act: another thread panics, outside any job.
    let _ = std::thread::spawn(|| panic!("boom in the UI")).join();
    // Assert
    assert_eq!(RESTORED.load(Ordering::SeqCst), 1);
}

#[test]
fn the_termination_flag_starts_clear() {
    let flag = tui::term::termination_flag().unwrap();
    assert!(!flag.load(Ordering::SeqCst));
}
