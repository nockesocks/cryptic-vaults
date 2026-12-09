//! The real `Source`: drives from lsblk through the core's runner, actions as core tasks. Every call blocks, so
//! the TUI only makes them on a job thread. Tests give it a scripted runner and a fake filesystem.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use cryptic_vaults_core::config;
use cryptic_vaults_core::ctx::Ctx;
use cryptic_vaults_core::details::Details;
use cryptic_vaults_core::device::{self, Dev};
use cryptic_vaults_core::error::{OpError, TaskError};
use cryptic_vaults_core::guard;
use cryptic_vaults_core::mac::{self, MacDrive, MacFacts, MacPaths, MacShares};
use cryptic_vaults_core::naming;
use cryptic_vaults_core::ops::fs::available_fs;
use cryptic_vaults_core::ops::Env;
use cryptic_vaults_core::runner::Runner;
use cryptic_vaults_core::settings::{settings_path, Settings};
use cryptic_vaults_core::sys::Sys;
use cryptic_vaults_core::tasks::{self, AttachArgs, ContainerArgs, EncryptArgs, FormatArgs};
use cryptic_vaults_core::tasks::{EditArgs, MountArgs, UmountArgs, WipeArgs};
use cryptic_vaults_core::user::User;

use crate::quit_close::{self, Next};
use crate::source::{
    Cell, HostInfo, Listing, Pin, RowModel, Section, Source, Stats, TaskChannel, TaskJob, Tone,
};

pub struct CoreSource {
    runner: Arc<dyn Runner>,
    sys: Arc<dyn Sys>,
    user: User,
    macos: bool,
    mac_folder: String,
    data_dir: PathBuf,
    /// On a Mac: shares each mount with the Mac and takes the share away before the unmount.
    hooks: Option<MacShares>,
    /// The trees of the last listing, for the details panel (it asks by path).
    last: Mutex<Vec<Dev>>,
}

impl CoreSource {
    pub fn new(
        runner: Arc<dyn Runner>,
        sys: Arc<dyn Sys>,
        user: User,
        macos: bool,
        mac_folder: String,
        data_dir: PathBuf,
    ) -> CoreSource {
        CoreSource {
            runner,
            sys,
            user,
            macos,
            mac_folder,
            data_dir,
            hooks: macos.then(|| MacShares::new(MacPaths::default())),
            last: Mutex::new(Vec::new()),
        }
    }

    fn remember(&self, roots: &[Dev]) {
        if let Ok(mut last) = self.last.lock() {
            *last = roots.to_vec();
        }
    }

    /// The drive as it is now, for a task about to act on `dev`: lsblk is read again, and the drive must still be
    /// the one the form was opened for and still pass the guard. Anything else fails the task before a command runs.
    fn fresh(&self, dev: &Dev, pin: &Pin, destructive: bool) -> Result<Dev, TaskError> {
        let changed = || {
            OpError::new(format!(
                "{} changed since the form was opened — not touching it",
                dev.path
            ))
        };
        let (roots, _) = device::load_devices(&*self.runner, &*self.sys, self.macos)?;
        let now = device::find(&roots, &dev.path).ok_or_else(changed)?;
        if !pin.id.matches(now) {
            return Err(changed().into());
        }
        guard::guard(Some(now), destructive, pin.readonly)
            .map_err(|refusal| OpError::new(refusal.to_string()))?;
        Ok(now.clone())
    }

    fn remembered(&self, path: &str) -> Option<Dev> {
        let last = self.last.lock().ok()?;
        device::find(&last, path).cloned()
    }
}

fn tone(style: device::Style) -> Tone {
    use device::Style as S;
    match style {
        S::Plain | S::Text => Tone::Text,
        S::Subtext0 => Tone::Subtext0,
        S::Subtext1 => Tone::Subtext1,
        S::Overlay0 => Tone::Overlay0,
        S::Overlay1 => Tone::Overlay1,
        S::Mauve | S::MauveBold => Tone::Mauve,
        S::Green => Tone::Green,
        S::GreenBold => Tone::GreenBold,
        S::Yellow => Tone::Yellow,
        S::Teal => Tone::Teal,
        S::Peach => Tone::Peach,
    }
}

fn plain_cell(c: &device::Cell) -> Cell {
    let style = c.spans.first().map_or(device::Style::Plain, |s| s.style);
    Cell::new(c.plain(), tone(style))
}

/// The table row of a core row: the tree branch is the Device cell's first span.
fn row_model(row: &device::Row, depth: usize) -> Option<RowModel> {
    let first = row.cells.first()?;
    let (branch, name) = match first.spans.as_slice() {
        [branch, name] => (branch.text.clone(), Cell::new(&name.text, tone(name.style))),
        _ => (String::new(), plain_cell(first)),
    };
    let mut cells = vec![name];
    cells.extend(row.cells.iter().skip(1).map(plain_cell));
    Some(RowModel {
        path: row.path.clone(),
        depth,
        branch,
        cells: cells.try_into().ok()?,
    })
}

fn stats(s: device::Stats) -> Stats {
    Stats {
        disks: s.disks,
        usb: s.usb,
        partitions: s.partitions,
        encrypted: s.encrypted,
        unlocked: s.unlocked,
        mounted: s.mounted,
    }
}

impl Source for CoreSource {
    fn devices(&self, show_loops: bool) -> Result<Listing, String> {
        let (roots, text) =
            device::load_devices(&*self.runner, &*self.sys, self.macos).map_err(|e| e.user)?;
        let roots = device::without_loops(roots, show_loops);
        self.remember(&roots);
        let rows = device::rows(&roots, &*self.sys)
            .iter()
            .filter_map(|r| {
                let depth = device::find(&roots, &r.path).map_or(0, |d| d.depth);
                row_model(r, depth)
            })
            .collect();
        Ok(Listing {
            rows,
            stats: stats(device::stats(&roots)),
            snapshot: text,
            roots,
        })
    }

    fn details(&self, path: &str) -> Result<Vec<Section>, String> {
        let dev = match self.remembered(path) {
            Some(d) => d,
            None => {
                let (roots, _) = device::load_devices(&*self.runner, &*self.sys, self.macos)
                    .map_err(|e| e.user)?;
                device::find(&roots, path)
                    .cloned()
                    .ok_or_else(|| format!("{path} is gone"))?
            }
        };
        let built = Details::build(&dev, &*self.runner, &*self.sys, self.macos);
        Ok(built
            .sections
            .into_iter()
            .map(|s| Section {
                title: s.title,
                // Header lines have no label: an empty key shows them as plain indented text.
                rows: s
                    .intro
                    .into_iter()
                    .map(|l| (String::new(), l))
                    .chain(s.rows)
                    .collect(),
            })
            .collect())
    }

    fn host(&self) -> HostInfo {
        HostInfo {
            user: self.user.name.clone(),
            uid: self.user.uid,
            home: self.user.home.clone(),
            macos: self.macos,
            mac_folder: self.mac_folder.clone(),
            filesystems: available_fs(&*self.sys)
                .into_iter()
                .map(str::to_string)
                .collect(),
            settings_path: settings_path(&self.data_dir).to_string_lossy().into_owned(),
        }
    }

    fn mac_facts(&self, path: &str, drives: &[MacDrive]) -> MacFacts {
        match self.remembered(path) {
            Some(dev) if self.macos => mac::facts(drives, &*self.sys, &dev),
            _ => MacFacts::default(),
        }
    }

    fn quit_check(&self) -> Result<Next, String> {
        quit_close::check(&*self.runner, &*self.sys, self.macos)
    }

    fn can_relabel(&self, fstype: &str) -> bool {
        config::LABELERS
            .iter()
            .find(|l| l.fstype == fstype)
            .and_then(|l| l.argv.first())
            .is_some_and(|binary| {
                config::RUNNER_PATH
                    .split(':')
                    .any(|dir| self.sys.path_exists(&Path::new(dir).join(binary)))
            })
    }

    fn free_bytes(&self, path: &str) -> Option<u64> {
        self.sys.statvfs_free(Path::new(path)).ok()
    }

    fn run_task(
        &self,
        job: TaskJob,
        settings: &Settings,
        io: TaskChannel,
    ) -> Result<(), TaskError> {
        let ctx = Ctx::new(&*self.runner, &*self.sys, io.events, io.cancel);
        let base = naming::mount_base(settings, &self.user.name, self.macos);
        let env = Env::new(self.user.clone(), base, self.macos);
        let env = match &self.hooks {
            Some(hooks) => env.with_hooks(hooks),
            None => env,
        };
        let env = &env;
        match job {
            TaskJob::Mount {
                dev,
                pin,
                pw,
                target,
            } => tasks::task_mount(
                &ctx,
                MountArgs {
                    env,
                    dev: &self.fresh(&dev, &pin, false)?,
                    pw,
                    target,
                },
            ),
            TaskJob::Umount { dev, pin } => tasks::task_umount(
                &ctx,
                UmountArgs {
                    env,
                    dev: &self.fresh(&dev, &pin, false)?,
                },
            ),
            TaskJob::Edit { dev, pin, changes } => tasks::task_edit(
                &ctx,
                EditArgs {
                    env,
                    dev: &self.fresh(&dev, &pin, false)?,
                    changes,
                },
            ),
            TaskJob::Attach { file, pw } => {
                if !self.sys.is_regular_file(Path::new(&file)) {
                    return Err(OpError::new(format!("no such file: {file}")).into());
                }
                tasks::task_attach(&ctx, AttachArgs { env, file, pw })
            }
            TaskJob::Encrypt {
                dev,
                pin,
                pw,
                fs,
                label,
                keep_open,
            } => tasks::task_encrypt(
                &ctx,
                EncryptArgs {
                    env,
                    dev: &self.fresh(&dev, &pin, true)?,
                    pw,
                    fs,
                    label,
                    keep_open,
                },
            ),
            TaskJob::Container {
                mnt,
                filename,
                size,
                pw,
                fs,
                label,
                fill_random,
            } => tasks::task_container(
                &ctx,
                ContainerArgs {
                    env,
                    mnt,
                    filename,
                    size,
                    pw,
                    fs,
                    label,
                    fill_random,
                },
            ),
            TaskJob::Format {
                dev,
                pin,
                fs,
                label,
            } => tasks::task_format(
                &ctx,
                FormatArgs {
                    env,
                    dev: &self.fresh(&dev, &pin, true)?,
                    fs,
                    label,
                },
            ),
            TaskJob::Wipe { dev, pin, mode } => tasks::task_wipe(
                &ctx,
                WipeArgs {
                    env,
                    dev: &self.fresh(&dev, &pin, true)?,
                    mode,
                },
            ),
            TaskJob::QuitClose => quit_close::run(&ctx, env),
        }
    }

    fn save_settings(&self, settings: &Settings) -> Result<(), String> {
        settings
            .save(
                &*self.sys,
                &self.user.home,
                &self.data_dir,
                (self.user.uid, self.user.gid),
            )
            .map_err(|e| {
                if e.detail.is_empty() {
                    e.user
                } else {
                    e.detail
                }
            })
    }
}
