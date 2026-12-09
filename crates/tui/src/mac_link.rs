//! The macOS bridge for the interface: one worker thread does every read of the drive list and every write of a
//! request, so the UI thread never touches a file (rule: the UI thread never blocks). The app polls the handle
//! on its tick and turns the events it returns into toasts and a refreshed drive list.

use std::collections::BTreeSet;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use cryptic_vaults_core::config;
use cryptic_vaults_core::details::scsi_serial;
use cryptic_vaults_core::device::load_devices;
use cryptic_vaults_core::mac::{busy, Bridge, MacDrive, RequestValue};
use cryptic_vaults_core::runner::Runner;
use cryptic_vaults_core::sys::Sys;

use crate::clip::Clipboard;
use crate::toast::{self, Severity};

/// Shown when a drive can't be handed back because something on it is open.
pub fn busy_message(name: &str) -> String {
    format!("{name} is unlocked or mounted — unmount it with [u] first")
}

/// What the worker tells the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MacEvent {
    /// The wrapper's drive list changed.
    Drives(Vec<MacDrive>),
    Toast {
        text: String,
        severity: Severity,
        timeout: Duration,
    },
    /// A drive was handed back to the Mac (the details panel closes).
    Released { id: String },
}

/// Whether anything on the disk with this serial is unlocked or mounted. Blocking: the worker calls it.
pub trait DiskProbe: Send + Sync {
    /// `Ok(false)` when no such disk is attached.
    fn busy(&self, serial: &str) -> Result<bool, String>;
}

/// The real probe: lsblk through the core's runner.
pub struct CoreProbe {
    pub runner: Arc<dyn Runner>,
    pub sys: Arc<dyn Sys>,
}

impl DiskProbe for CoreProbe {
    fn busy(&self, serial: &str) -> Result<bool, String> {
        let (roots, _) = load_devices(self.runner.as_ref(), self.sys.as_ref(), true)
            .map_err(|e| format!("lsblk failed: {e}"))?;
        Ok(roots
            .iter()
            .find(|r| scsi_serial(self.sys.as_ref(), r) == serial)
            .is_some_and(busy))
    }
}

enum Job {
    Poll,
    /// A request, and the toast to show once it is sent.
    Request {
        op: &'static str,
        id: String,
        value: Option<RequestValue>,
        done: Option<String>,
    },
    Release {
        id: String,
        name: String,
    },
    /// A link for the Mac's browser; the user was already told it is opening, so only a failure is reported.
    Url {
        url: String,
    },
}

/// What other threads and the clipboard use to talk to the Mac; cheap to clone.
#[derive(Clone)]
pub struct MacSender {
    tx: Sender<Job>,
}

impl MacSender {
    fn send(&self, job: Job) {
        // A worker that is gone means the app is quitting: nothing to tell.
        let _ = self.tx.send(job);
    }

    /// Loads a drive the Mac holds into Cryptic Vaults.
    pub fn load(&self, id: &str, name: &str) {
        self.send(Job::Request {
            op: config::OP_LOAD,
            id: id.into(),
            value: None,
            done: Some(format!("loading {name} into Cryptic Vaults…")),
        });
    }

    pub fn set_auto(&self, id: &str, value: bool) {
        self.send(Job::Request {
            op: config::OP_AUTO,
            id: id.into(),
            value: Some(RequestValue::Bool(value)),
            done: None,
        });
    }

    /// Hands a drive back to the Mac, unless something on it is unlocked or mounted (then a warning toast).
    pub fn release(&self, id: &str, name: &str) {
        self.send(Job::Release {
            id: id.into(),
            name: name.into(),
        });
    }

    /// Finder, Terminal or Copy path (`config::OP_FINDER`, `OP_TERMINAL`, `OP_COPY`) for a share, then `done` as a toast.
    pub fn open_share(&self, op: &'static str, share: &str, done: &str) {
        self.send(Job::Request {
            op,
            id: share.into(),
            value: None,
            done: Some(done.into()),
        });
    }

    /// Asks the wrapper to open `url` in the Mac's browser; if the request cannot be sent, a toast says where to go.
    pub fn open_url(&self, url: &str) {
        self.send(Job::Url { url: url.into() });
    }

    /// Puts text on the Mac's clipboard.
    pub fn clip(&self, text: &str) {
        self.send(Job::Request {
            op: config::OP_CLIP,
            id: String::new(),
            value: Some(RequestValue::Text(text.into())),
            done: None,
        });
    }
}

/// The app's clipboard on a Mac: the terminal's (OSC 52) and the wrapper's pbcopy, which always works.
pub struct MacClipboard {
    pub inner: Box<dyn Clipboard>,
    pub mac: MacSender,
}

impl Clipboard for MacClipboard {
    fn copy(&mut self, text: &str) {
        self.inner.copy(text);
        self.mac.clip(text);
    }
}

pub struct MacHandle {
    sender: MacSender,
    rx: Receiver<MacEvent>,
    drives: Vec<MacDrive>,
    last_poll: Instant,
    /// Polls asked for and not yet answered.
    in_flight: u64,
    polled: Receiver<()>,
}

impl std::ops::Deref for MacHandle {
    type Target = MacSender;
    fn deref(&self) -> &MacSender {
        &self.sender
    }
}

impl MacHandle {
    /// Starts the worker and asks for the first drive list at once.
    pub fn start(bridge: Bridge, probe: Arc<dyn DiskProbe>) -> MacHandle {
        let (tx, jobs) = channel::<Job>();
        let (events, rx) = channel::<MacEvent>();
        let (done_tx, polled) = channel::<()>();
        let started = std::thread::Builder::new()
            .name("cryptic-vaults-mac".into())
            .spawn(move || work(&bridge, probe.as_ref(), &jobs, &events, &done_tx));
        let mut handle = MacHandle {
            sender: MacSender { tx },
            rx,
            drives: Vec::new(),
            last_poll: Instant::now(),
            in_flight: 0,
            polled,
        };
        if started.is_ok() {
            handle.poll_now(Instant::now());
        }
        handle
    }

    /// The drive list as of the last event.
    pub fn drives(&self) -> &[MacDrive] {
        &self.drives
    }

    /// Keeps the local copy in step with a switch the user flipped (the wrapper confirms on its next push).
    pub fn note_auto(&mut self, id: &str, value: bool) {
        if let Some(d) = self.drives.iter_mut().find(|d| d.id == id) {
            d.auto = value;
        }
    }

    fn poll_now(&mut self, now: Instant) {
        self.sender.send(Job::Poll);
        self.in_flight += 1;
        self.last_poll = now;
    }

    /// Collects what the worker reported and, when it is time, asks for a fresh drive list: every second while
    /// the Drives screen is open (`fast`), else every two seconds (for the wrapper's error messages).
    pub fn pump(&mut self, now: Instant, fast: bool) -> Vec<MacEvent> {
        let mut out = Vec::new();
        while self.polled.try_recv().is_ok() {
            self.in_flight = self.in_flight.saturating_sub(1);
        }
        for event in self.rx.try_iter() {
            if let MacEvent::Drives(list) = &event {
                self.drives.clone_from(list);
            }
            out.push(event);
        }
        let every = if fast {
            config::MAC_POLL_FAST
        } else {
            config::MAC_POLL_SLOW
        };
        if self.in_flight == 0 && now.saturating_duration_since(self.last_poll) >= every {
            self.poll_now(now);
        }
        out
    }
}

fn toast_of(text: String, severity: Severity, timeout: Duration) -> MacEvent {
    MacEvent::Toast {
        text,
        severity,
        timeout,
    }
}

fn work(
    bridge: &Bridge,
    probe: &dyn DiskProbe,
    jobs: &Receiver<Job>,
    events: &Sender<MacEvent>,
    polled: &Sender<()>,
) {
    let mut last: Option<Vec<MacDrive>> = None;
    let mut shown: BTreeSet<String> = BTreeSet::new();
    let say = |e: MacEvent| {
        let _ = events.send(e);
    };
    for job in jobs {
        match job {
            Job::Poll => {
                let list = bridge.drives();
                // Each distinct error is shown once: macOS denied access, and why.
                for e in list.iter().filter_map(|d| d.error.as_ref()) {
                    if shown.insert(e.clone()) {
                        say(toast_of(
                            e.clone(),
                            Severity::Error,
                            config::MAC_ERROR_TOAST,
                        ));
                    }
                }
                if last.as_ref() != Some(&list) {
                    last = Some(list.clone());
                    say(MacEvent::Drives(list));
                }
                let _ = polled.send(());
            }
            Job::Request {
                op,
                id,
                value,
                done,
            } => match bridge.request(op, &id, value) {
                Ok(()) => {
                    if let Some(text) = done {
                        say(toast_of(
                            text,
                            Severity::Information,
                            toast::DEFAULT_TIMEOUT,
                        ));
                    }
                }
                Err(e) => say(toast_of(e.user, Severity::Error, toast::DEFAULT_TIMEOUT)),
            },
            Job::Url { url } => {
                if bridge.request(config::OP_URL, &url, None).is_err() {
                    say(toast_of(
                        crate::links::open_yourself(&url),
                        Severity::Warning,
                        toast::DEFAULT_TIMEOUT,
                    ));
                }
            }
            Job::Release { id, name } => match probe.busy(&id) {
                Ok(true) => say(toast_of(
                    busy_message(&name),
                    Severity::Warning,
                    toast::DEFAULT_TIMEOUT,
                )),
                Err(e) => say(toast_of(e, Severity::Error, toast::DEFAULT_TIMEOUT)),
                Ok(false) => match bridge.request(config::OP_RELEASE, &id, None) {
                    Ok(()) => {
                        say(toast_of(
                            format!("{name} handed back to the Mac"),
                            Severity::Information,
                            toast::DEFAULT_TIMEOUT,
                        ));
                        say(MacEvent::Released { id });
                    }
                    Err(e) => say(toast_of(e.user, Severity::Error, toast::DEFAULT_TIMEOUT)),
                },
            },
        }
    }
}
