//! The disk operations: what the tasks are built from. Each one runs commands through `Ctx` and touches
//! files through `Sys`, in the order, with the arguments and with the log lines of the Python app.

use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use crate::config;
use crate::ctx::Ctx;
use crate::error::OpError;
use crate::runner::Input;
use crate::secret::Secret;
use crate::user::User;

pub mod fs;
pub mod luks;
pub mod mount;
pub mod part;
pub mod wipe;

/// What the Mac wrapper adds around a mount: the folder is shared back to the Mac after it is mounted and
/// released before it is unmounted. The Linux build passes no hooks.
pub trait MacHooks: Send + Sync {
    /// Called after a successful mount: `name` is the folder's name, `path` its full path.
    fn share(&self, ctx: &Ctx, name: &str, path: &str) -> Result<(), OpError>;
    /// Called before `umount`: the Mac lets go first, or the folder stays busy. `path` is there so a share
    /// that could not be released can be put back.
    fn unshare(&self, ctx: &Ctx, name: &str, path: &str) -> Result<(), OpError>;
}

/// Time as the operations see it, so tests neither wait nor depend on the real clock.
pub trait Clock: Send + Sync {
    /// A monotonic reading; only differences mean anything.
    fn now(&self) -> Duration;
    fn sleep(&self, how_long: Duration);
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Duration {
        static START: OnceLock<Instant> = OnceLock::new();
        START.get_or_init(Instant::now).elapsed()
    }

    fn sleep(&self, how_long: Duration) {
        std::thread::sleep(how_long);
    }
}

/// `count` random bytes from the operating system.
pub type RandomFn = fn(usize) -> io::Result<Vec<u8>>;

pub fn os_random(count: usize) -> io::Result<Vec<u8>> {
    let mut bytes = vec![0u8; count];
    std::fs::File::open(config::URANDOM)?.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// Everything an operation needs besides the context: who the files belong to, where drives are
/// mounted, which host this is, the Mac hooks, the clock and the random source.
pub struct Env<'a> {
    pub user: User,
    pub mount_base: PathBuf,
    pub macos: bool,
    pub hooks: Option<&'a dyn MacHooks>,
    pub clock: &'a dyn Clock,
    pub random: RandomFn,
}

impl<'a> Env<'a> {
    pub fn new(user: User, mount_base: PathBuf, macos: bool) -> Self {
        Env {
            user,
            mount_base,
            macos,
            hooks: None,
            clock: &SystemClock,
            random: os_random,
        }
    }

    pub fn with_hooks(mut self, hooks: &'a dyn MacHooks) -> Self {
        self.hooks = Some(hooks);
        self
    }

    pub fn with_clock(mut self, clock: &'a dyn Clock) -> Self {
        self.clock = clock;
        self
    }

    pub fn with_random(mut self, random: RandomFn) -> Self {
        self.random = random;
        self
    }
}

/// The last part of a path as text, or empty (the Python `os.path.basename` of a folder).
pub(crate) fn base_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// A passphrase for a command's stdin: a copy that is wiped after the write, like the original.
pub(crate) fn secret_input(pw: &Secret) -> Input {
    Input::bytes(pw.as_bytes().to_vec())
}

#[cfg(test)]
pub(crate) mod testkit {
    //! Shared scaffolding of the operation and task tests.

    use std::sync::atomic::AtomicBool;
    use std::sync::mpsc::{channel, Receiver, Sender};
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::ctx::TaskEvent;
    use crate::runner::{FakeRunner, Output};
    use crate::sys::FakeSys;

    /// A clock that advances by `step` on every reading and by the requested time on every sleep.
    pub struct FakeClock {
        state: Mutex<(Duration, Vec<Duration>)>,
        step: Duration,
        /// Sets the flag at the n-th reading (a cancel in the middle of a write).
        cancel_at: Option<(usize, Arc<AtomicBool>)>,
        readings: Mutex<usize>,
    }

    impl FakeClock {
        pub fn new(step: Duration) -> Self {
            FakeClock {
                state: Mutex::new((Duration::from_secs(1000), Vec::new())),
                step,
                cancel_at: None,
                readings: Mutex::new(0),
            }
        }

        pub fn cancelling_at_reading(mut self, n: usize, flag: Arc<AtomicBool>) -> Self {
            self.cancel_at = Some((n, flag));
            self
        }

        pub fn sleeps(&self) -> Vec<Duration> {
            self.state.lock().map(|s| s.1.clone()).unwrap_or_default()
        }
    }

    impl Clock for FakeClock {
        fn now(&self) -> Duration {
            if let Some((n, flag)) = &self.cancel_at {
                let mut r = self.readings.lock().unwrap_or_else(|e| e.into_inner());
                *r += 1;
                if *r == *n {
                    flag.store(true, std::sync::atomic::Ordering::SeqCst);
                }
            }
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            s.0 += self.step;
            s.0
        }

        fn sleep(&self, how_long: Duration) {
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            s.0 += how_long;
            s.1.push(how_long);
        }
    }

    #[derive(Default)]
    pub struct FakeHooks {
        pub calls: Mutex<Vec<String>>,
        pub fail_unshare: bool,
    }

    impl MacHooks for FakeHooks {
        fn share(&self, _ctx: &Ctx, name: &str, path: &str) -> Result<(), OpError> {
            if let Ok(mut c) = self.calls.lock() {
                c.push(format!("share {name} {path}"));
            }
            Ok(())
        }

        fn unshare(&self, _ctx: &Ctx, name: &str, path: &str) -> Result<(), OpError> {
            if let Ok(mut c) = self.calls.lock() {
                c.push(format!("unshare {name} {path}"));
            }
            if self.fail_unshare {
                return Err(OpError::new("the Mac still has x open"));
            }
            Ok(())
        }
    }

    pub fn user() -> User {
        User {
            name: "ann".into(),
            uid: 1000,
            gid: 1001,
            home: "/home/ann".into(),
        }
    }

    pub fn env<'a>(clock: &'a FakeClock) -> Env<'a> {
        Env::new(user(), PathBuf::from("/run/media/ann"), false)
            .with_clock(clock)
            .with_random(|n| Ok(vec![0xAB; n]))
    }

    /// The fakes and the channel one test works with.
    pub struct Rig {
        pub runner: FakeRunner,
        pub sys: FakeSys,
        pub cancel: Arc<AtomicBool>,
        tx: Sender<TaskEvent>,
        rx: Receiver<TaskEvent>,
    }

    impl Rig {
        pub fn new(runner: FakeRunner, sys: FakeSys) -> Self {
            let (tx, rx) = channel();
            Rig {
                runner,
                sys,
                cancel: Arc::default(),
                tx,
                rx,
            }
        }

        pub fn ctx(&self) -> Ctx<'_> {
            Ctx::new(
                &self.runner,
                &self.sys,
                self.tx.clone(),
                self.cancel.clone(),
            )
        }

        pub fn events(&self) -> Vec<TaskEvent> {
            self.rx.try_iter().collect()
        }

        /// The text of every log line, in order.
        pub fn logs(&self) -> Vec<String> {
            self.events()
                .into_iter()
                .filter_map(|e| match e {
                    TaskEvent::Log(_, t) => Some(t),
                    _ => None,
                })
                .collect()
        }

        /// Every recorded command as one line.
        pub fn commands(&self) -> Vec<String> {
            self.runner.argvs().iter().map(|a| a.join(" ")).collect()
        }
    }

    pub fn lsblk(nodes: &str) -> Output {
        Output::ok(&format!(r#"{{"blockdevices":[{nodes}]}}"#))
    }

    /// One lsblk node; `extra` is more JSON members (`"fstype":"ext4"`, `"children":[...]`).
    pub fn node(kname: &str, kind: &str, extra: &str) -> String {
        sized_node(kname, kind, 1000, extra)
    }

    pub fn sized_node(kname: &str, kind: &str, size: u64, extra: &str) -> String {
        let path = if kind == "crypt" {
            format!("/dev/mapper/{kname}")
        } else {
            format!("/dev/{kname}")
        };
        let comma = if extra.is_empty() { "" } else { "," };
        format!(
            r#"{{"name":"{kname}","kname":"{kname}","path":"{path}","type":"{kind}","size":{size}{comma}{extra}}}"#
        )
    }
}
