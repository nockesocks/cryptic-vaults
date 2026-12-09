//! Background work (rule: the UI thread never blocks). lsblk, smartctl and cryptsetup run on a worker thread; the
//! UI thread only starts a job and, later, applies its result. A result whose generation is no longer current is
//! dropped by the caller.

use std::cell::Cell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

use cryptic_vaults_core::error::{OpError, TaskError};
use cryptic_vaults_core::mac::{MacDrive, MacFacts};
use cryptic_vaults_core::settings::Settings;

use crate::quit_close::Next;
use crate::source::{Listing, Section, Source, TaskChannel, TaskJob};

/// What the user sees when a job panicked: one operation lost, the app carries on.
pub const JOB_PANICKED: &str = "internal error: the operation did not finish";
pub const THREAD_FAILED: &str = "could not start a background thread";

#[derive(Debug)]
pub enum JobResult {
    Rescan {
        force: bool,
        result: Result<Listing, String>,
    },
    Details {
        gen: u64,
        path: String,
        result: Result<Vec<Section>, String>,
        /// What the Mac rows need (empty off the Mac).
        facts: MacFacts,
    },
    /// Whether quitting on a Mac has drives to close first.
    QuitCheck { result: Result<Next, String> },
    /// A drive action ended; what it said on the way came through its own channel, before this.
    Task {
        id: u64,
        result: Result<(), TaskError>,
    },
    /// The free space of the filesystem holding `mnt` (`None` when it could not be read).
    Free { mnt: String, bytes: Option<u64> },
    /// The settings file was written (or not).
    Saved { result: Result<(), String> },
}

thread_local! {
    static IN_JOB: Cell<bool> = const { Cell::new(false) };
}

/// Wraps the panic hook so a panic on a job thread neither restores the terminal nor prints over the screen.
/// The UI thread's panics still do. Call it after the terminal is initialised.
pub fn quiet_job_panics() {
    let earlier = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if !in_job() {
            earlier(info);
        }
    }));
}

/// True on a job thread (set once its job starts).
pub fn in_job() -> bool {
    IN_JOB.with(Cell::get)
}

type Queued = (Arc<dyn Source>, bool, bool);
/// A details request waiting behind the one in flight: source, path, generation.
type QueuedDetails = (Arc<dyn Source>, String, u64, Vec<MacDrive>);

pub struct Jobs {
    tx: Sender<JobResult>,
    rx: Receiver<JobResult>,
    rescan_running: bool,
    /// A rescan asked for while one runs: started when that one ends (forced if any request was).
    queued: Option<Queued>,
    gen: u64,
    details_running: bool,
    /// Only the newest request waits; older ones are dropped, never started.
    details_queued: Option<QueuedDetails>,
}

impl Default for Jobs {
    fn default() -> Self {
        let (tx, rx) = channel();
        Jobs {
            tx,
            rx,
            rescan_running: false,
            queued: None,
            gen: 0,
            details_running: false,
            details_queued: None,
        }
    }
}

impl Jobs {
    /// The generation of the newest details request.
    pub fn details_gen(&self) -> u64 {
        self.gen
    }

    pub fn rescan_running(&self) -> bool {
        self.rescan_running
    }

    /// Starts a rescan, or queues it behind the one running.
    pub fn rescan(&mut self, source: &Arc<dyn Source>, show_loops: bool, force: bool) {
        if self.rescan_running {
            let force = force || self.queued.as_ref().is_some_and(|q| q.2);
            self.queued = Some((source.clone(), show_loops, force));
            return;
        }
        self.rescan_running = true;
        let (source, tx) = (source.clone(), self.tx.clone());
        spawn(
            &self.tx,
            JobResult::Rescan {
                force,
                result: Err(THREAD_FAILED.into()),
            },
            move || {
                let result = guarded(|| source.devices(show_loops));
                let _ = tx.send(JobResult::Rescan { force, result });
            },
        );
    }

    /// Asks for a details load and returns its generation; older loads become stale. At most one runs: a request
    /// made meanwhile replaces the one waiting.
    /// `drives` is the wrapper's list, for the Mac rows (empty off the Mac).
    pub fn details(&mut self, source: &Arc<dyn Source>, path: &str, drives: Vec<MacDrive>) -> u64 {
        self.gen += 1;
        if self.details_running {
            self.details_queued = Some((source.clone(), path.to_string(), self.gen, drives));
        } else {
            self.start_details(source, path.to_string(), self.gen, drives);
        }
        self.gen
    }

    fn start_details(
        &mut self,
        source: &Arc<dyn Source>,
        path: String,
        gen: u64,
        drives: Vec<MacDrive>,
    ) {
        self.details_running = true;
        let (source, tx) = (source.clone(), self.tx.clone());
        let failed = JobResult::Details {
            gen,
            path: path.clone(),
            result: Err(THREAD_FAILED.into()),
            facts: MacFacts::default(),
        };
        spawn(&self.tx, failed, move || {
            let result = guarded(|| source.details(&path));
            let facts = if result.is_ok() {
                catch_unwind(AssertUnwindSafe(|| source.mac_facts(&path, &drives)))
                    .unwrap_or_default()
            } else {
                MacFacts::default()
            };
            let _ = tx.send(JobResult::Details {
                gen,
                path,
                result,
                facts,
            });
        });
    }

    /// Asks whether quitting has drives to close (Mac only).
    pub fn quit_check(&mut self, source: &Arc<dyn Source>) {
        let (source, tx) = (source.clone(), self.tx.clone());
        let failed = JobResult::QuitCheck {
            result: Err(THREAD_FAILED.into()),
        };
        spawn(&self.tx, failed, move || {
            let result = guarded(|| source.quit_check());
            let _ = tx.send(JobResult::QuitCheck { result });
        });
    }

    /// Starts a drive action on its own thread. Actions never wait behind each other or behind a rescan: the
    /// screen allows one at a time.
    pub fn task(
        &mut self,
        source: &Arc<dyn Source>,
        id: u64,
        job: TaskJob,
        settings: Settings,
        io: TaskChannel,
    ) {
        let (source, tx) = (source.clone(), self.tx.clone());
        let failed = JobResult::Task {
            id,
            result: Err(OpError::new(THREAD_FAILED).into()),
        };
        spawn(&self.tx, failed, move || {
            IN_JOB.with(|f| f.set(true));
            let result = catch_unwind(AssertUnwindSafe(|| source.run_task(job, &settings, io)))
                .unwrap_or_else(|_| {
                    Err(OpError::new(format!("unexpected error: {JOB_PANICKED}")).into())
                });
            let _ = tx.send(JobResult::Task { id, result });
        });
    }

    /// Reads the free space under `mnt` on its own thread (a stat on a mount can block).
    pub fn free_space(&mut self, source: &Arc<dyn Source>, mnt: String) {
        let (source, tx) = (source.clone(), self.tx.clone());
        let failed = JobResult::Free {
            mnt: mnt.clone(),
            bytes: None,
        };
        spawn(&self.tx, failed, move || {
            IN_JOB.with(|f| f.set(true));
            let bytes = catch_unwind(AssertUnwindSafe(|| source.free_bytes(&mnt))).unwrap_or(None);
            let _ = tx.send(JobResult::Free { mnt, bytes });
        });
    }

    /// Writes the settings file on its own thread.
    pub fn save(&mut self, source: &Arc<dyn Source>, settings: Settings) {
        let (source, tx) = (source.clone(), self.tx.clone());
        let failed = JobResult::Saved {
            result: Err(THREAD_FAILED.into()),
        };
        spawn(&self.tx, failed, move || {
            let result = guarded(|| source.save_settings(&settings));
            let _ = tx.send(JobResult::Saved { result });
        });
    }

    /// The finished jobs; starts the queued rescan when the running one is done.
    pub fn poll(&mut self) -> Vec<JobResult> {
        let done: Vec<JobResult> = self.rx.try_iter().collect();
        if done.iter().any(|r| matches!(r, JobResult::Rescan { .. })) {
            self.rescan_running = false;
            if let Some((source, show_loops, force)) = self.queued.take() {
                self.rescan(&source, show_loops, force);
            }
        }
        if done.iter().any(|r| matches!(r, JobResult::Details { .. })) {
            self.details_running = false;
            if let Some((source, path, gen, drives)) = self.details_queued.take() {
                self.start_details(&source, path, gen, drives);
            }
        }
        done
    }
}

fn guarded<T>(job: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    IN_JOB.with(|f| f.set(true));
    catch_unwind(AssertUnwindSafe(job)).unwrap_or_else(|_| Err(JOB_PANICKED.into()))
}

/// Runs `job` on a new thread; if the thread cannot start, `failed` goes back as the result.
fn spawn(tx: &Sender<JobResult>, failed: JobResult, job: impl FnOnce() + Send + 'static) {
    if std::thread::Builder::new()
        .name("cryptic-vaults-job".into())
        .spawn(job)
        .is_err()
    {
        let _ = tx.send(failed);
    }
}
