//! Loop devices, the task runner with PASS/FAIL lines, and the cleanup guard.

use std::cell::{Cell, RefCell};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;

use cryptic_vaults_core::ctx::{Ctx, TaskEvent};
use cryptic_vaults_core::device::{self, Dev};
use cryptic_vaults_core::error::TaskError;
use cryptic_vaults_core::naming;
use cryptic_vaults_core::ops::Env;
use cryptic_vaults_core::runner::{Cmd, Runner, SystemRunner};
use cryptic_vaults_core::sys::RealSys;
use cryptic_vaults_core::user::User;

pub const IMAGE_BYTES: u64 = 256 * 1024 * 1024;
/// The owner of everything the tasks create; the numbers match `useradd -u 1000` in the image.
pub const UID: u32 = 1000;

pub struct Harness {
    pub env: Env<'static>,
    pub base: PathBuf,
    pub fails: Cell<u32>,
    /// Loop devices this run made: the only block devices any destructive call may name.
    loops: RefCell<Vec<String>>,
    /// Container files this run made, and the mapper names they get.
    containers: RefCell<Vec<(String, String)>>,
}

impl Harness {
    pub fn new() -> Result<Self, String> {
        let base = PathBuf::from(format!("/tmp/cv-itest-{}", std::process::id()));
        fs::create_dir(&base).map_err(|e| format!("{}: {e}", base.display()))?;
        let user = User {
            name: "cryptic-vaults".into(),
            uid: UID,
            gid: UID,
            home: PathBuf::from("/home/cryptic-vaults"),
        };
        let mounts = base.join("mnt");
        fs::create_dir(&mounts).map_err(|e| e.to_string())?;
        Ok(Harness {
            env: Env::new(user, mounts, false),
            base,
            fails: Cell::new(0),
            loops: RefCell::new(Vec::new()),
            containers: RefCell::new(Vec::new()),
        })
    }

    fn sh(&self, argv: &[&str]) -> Result<String, String> {
        SystemRunner
            .run(Cmd::new(argv))
            .map(|o| o.stdout.trim().to_string())
            .map_err(|e| format!("{e}"))
    }

    /// A sparse image file attached as a new loop device; returns the device path.
    pub fn new_loop(&self, name: &str) -> Result<String, String> {
        let image = self.base.join(format!("{name}.img"));
        let file = fs::File::create(&image).map_err(|e| e.to_string())?;
        file.set_len(IMAGE_BYTES).map_err(|e| e.to_string())?;
        let path = self.sh(&["losetup", "--find", "--show", &image.to_string_lossy()])?;
        if !path.starts_with("/dev/loop") {
            return Err(format!("losetup gave {path:?}"));
        }
        self.loops.borrow_mut().push(path.clone());
        Ok(path)
    }

    pub fn register_container(&self, file: &str) {
        let mapper = naming::container_mapper_name(file);
        self.containers.borrow_mut().push((file.into(), mapper));
    }

    /// Panics unless `path` is a loop device this run made: called before every destructive step.
    pub fn assert_ours(&self, path: &str) {
        let ok = self.loops.borrow().iter().any(|l| l == path)
            || self.containers.borrow().iter().any(|(f, _)| f == path);
        assert!(ok, "refusing to touch {path}: not made by this run");
    }

    fn roots(&self) -> Vec<Dev> {
        device::load_devices(&SystemRunner, &RealSys, false)
            .expect("lsblk")
            .0
    }

    /// The device tree node for one of our loop devices, read afresh.
    pub fn dev(&self, path: &str) -> Dev {
        self.assert_ours(path);
        let roots = self.roots();
        device::find(&roots, path)
            .cloned()
            .unwrap_or_else(|| panic!("{path} not in lsblk"))
    }

    /// The loop device that cryptsetup attached for our container file, with the unlocked mapping below it.
    pub fn container_root(&self, file: &str) -> Option<Dev> {
        self.assert_ours(file);
        let mapper = naming::container_mapper_name(file);
        self.roots()
            .into_iter()
            .find(|r| r.walk().iter().any(|d| d.name == mapper))
    }

    /// Where `path` (a device) is mounted, if it is.
    pub fn mount_of(&self, path: &str) -> Option<String> {
        let roots = self.roots();
        device::find(&roots, path).and_then(|d| d.mounts.first().cloned())
    }

    /// The `/proc/mounts` line for a mount point.
    pub fn mount_line(&self, mnt: &str) -> String {
        fs::read_to_string("/proc/mounts")
            .unwrap_or_default()
            .lines()
            .find(|l| l.split(' ').nth(1) == Some(mnt))
            .unwrap_or("")
            .to_string()
    }

    pub fn pass(&self, name: &str) {
        println!("PASS {name}");
    }

    pub fn fail(&self, name: &str, why: &str) {
        self.fails.set(self.fails.get() + 1);
        println!("FAIL {name}: {why}");
    }

    pub fn check(&self, name: &str, ok: bool, why: &str) -> bool {
        if ok {
            self.pass(name);
        } else {
            self.fail(name, why);
        }
        ok
    }

    pub fn skip(&self, name: &str, why: &str) {
        println!("SKIP {name}: {why}");
    }

    fn run_logged<T>(
        &self,
        f: impl FnOnce(&Ctx) -> Result<T, TaskError>,
    ) -> (Result<T, TaskError>, Vec<String>) {
        let (tx, rx) = channel();
        let result = {
            let cancel = Arc::new(AtomicBool::new(false));
            let ctx = Ctx::new(&SystemRunner, &RealSys, tx, cancel);
            f(&ctx)
        };
        (result, drain(&rx))
    }

    /// Runs a task that must succeed.
    pub fn task<T>(&self, name: &str, f: impl FnOnce(&Ctx) -> Result<T, TaskError>) -> Option<T> {
        let (result, logs) = self.run_logged(f);
        match result {
            Ok(v) => {
                self.pass(name);
                Some(v)
            }
            Err(e) => {
                self.fail(name, &e.to_string());
                for l in logs.iter().rev().take(8).rev() {
                    println!("     | {l}");
                }
                None
            }
        }
    }

    /// Runs a task that must fail with a rejected passphrase.
    pub fn task_wrong_pw<T>(&self, name: &str, f: impl FnOnce(&Ctx) -> Result<T, TaskError>) {
        let (result, _) = self.run_logged(f);
        match result {
            Err(TaskError::WrongPassphrase(_)) => self.pass(name),
            Err(e) => self.fail(name, &format!("expected WrongPassphrase, got: {e}")),
            Ok(_) => self.fail(name, "expected WrongPassphrase, but it succeeded"),
        }
    }
}

fn drain(rx: &Receiver<TaskEvent>) -> Vec<String> {
    rx.try_iter()
        .filter_map(|e| match e {
            TaskEvent::Log(_, text) => Some(text),
            _ => None,
        })
        .collect()
}

impl Drop for Harness {
    /// Always: unmount what is under our folder, close our mappings, detach our loops, delete our files.
    fn drop(&mut self) {
        let run = |argv: &[&str]| {
            let _ = SystemRunner.run(Cmd::new(argv).check(false));
        };
        let prefix = self.base.to_string_lossy().into_owned();
        let mounts = fs::read_to_string("/proc/mounts").unwrap_or_default();
        let mut ours: Vec<&str> = mounts
            .lines()
            .filter_map(|l| l.split(' ').nth(1))
            .filter(|m| m.starts_with(&prefix))
            .collect();
        ours.reverse();
        for m in ours {
            run(&["umount", m]);
        }
        for (file, mapper) in self.containers.borrow().iter() {
            run(&["cryptsetup", "close", mapper]);
            if let Ok(out) = self.sh(&["losetup", "-j", file]) {
                for line in out.lines() {
                    if let Some(dev) = line
                        .split(':')
                        .next()
                        .filter(|d| d.starts_with("/dev/loop"))
                    {
                        run(&["losetup", "-d", dev]);
                    }
                }
            }
        }
        for l in self.loops.borrow().iter() {
            let kname = Path::new(l)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned());
            if let Some(k) = kname {
                run(&["cryptsetup", "close", &naming::mapper_name(&k)]);
            }
            run(&["losetup", "-d", l]);
        }
        if self.base.starts_with("/tmp/cv-itest-") {
            let _ = fs::remove_dir_all(&self.base);
        }
    }
}
