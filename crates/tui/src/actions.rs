//! What each drive action does in the interface: the checks, the form it opens, and the task a submit starts.
//! The rules (which drive, which guard, which words) are the Python app's; the work itself is the core's.
//! Nothing here blocks: a task runs on a job thread and the screens only show what it reports.

use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::channel;
use std::sync::Arc;
use std::time::Duration;

use cryptic_vaults_core::config;
use cryptic_vaults_core::device::{find, Dev};
use cryptic_vaults_core::guard::{self, Refusal};
use cryptic_vaults_core::naming::{self, human, parse_size};
use cryptic_vaults_core::ops::wipe::WipeMode;
use cryptic_vaults_core::tasks::{EditChanges, FsLabelChange, PassphraseChange};
use cryptic_vaults_core::volume::volume_of;

use crate::app::{App, Mode};
use crate::form::{Field, Form, Outcome, Values, WarnLine};
use crate::keys::Cmd;
use crate::screens::settings::{self as settings_screen, Action, SettingsView};
use crate::source::{DriveId, Pin, TaskChannel, TaskJob};
use crate::task::TaskView;
use crate::toast::{self, Severity};

pub const MIN_CONTAINER_BYTES: u64 = 32 << 20;
pub const DEFAULT_CONTAINER_FILE: &str = "vault.luks";
pub const DEFAULT_CONTAINER_SIZE: &str = "1G";
pub const DEFAULT_CONTAINER_LABEL: &str = "vault";
pub const DEFAULT_ENCRYPT_LABEL: &str = "secure";
pub const DEFAULT_FORMAT_LABEL: &str = "data";
pub const TASK_RUNNING: &str = "a task is still running — wait for it to finish";
pub const NO_FILESYSTEMS: &str = "no filesystem tools found — install e2fsprogs";
pub const QUIT_AFTER_TASK: &str = "a task is running — quitting when it's done";
pub const DRIVE_GONE: &str = "that drive is gone — rescan and try again";

const NOTHING_TO_MOUNT_DISK: &str = "pick one of its partitions";
const NOTHING_TO_MOUNT_BARE: &str = "it has no filesystem — use [f] Format or [e] Encrypt first";
const EDIT_NOTE_LOCKED: &str = "Unlock it with m first to rename the filesystem inside.";
const ENCRYPT_NOTE: &str = "Want to keep the files on this drive? Cancel, mount it with m, then press c to create an encrypted container file on it instead — nothing gets erased.";
const WIPE_MODES: [(&str, &str); 4] = [
    ("Quick — erase signatures + first/last 32 MiB", "quick"),
    ("Zeros — overwrite everything (slow)", "zero"),
    ("Random — full pass of random-looking data (slow)", "random"),
    (
        "Discard — TRIM all blocks (SSD, fast, not forensic)",
        "discard",
    ),
];

/// What a submitted form means. Paths, not drives: the drive is looked up again when the form is submitted. The
/// `id` is who the drive was when the form opened: the task checks it again before it touches anything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Purpose {
    /// `attempt` counts the passphrase tries on this form, from 1.
    Mount {
        path: String,
        id: DriveId,
        attempt: u32,
    },
    Encrypt {
        path: String,
        id: DriveId,
    },
    Edit {
        path: String,
        id: DriveId,
        /// The values the form started with, by field key: only what differs is changed.
        current: Vec<(&'static str, String)>,
        /// The filesystem whose label `fslabel` sets: device path and type.
        fsdev: Option<(String, String)>,
    },
    Attach {
        attempt: u32,
    },
    Container {
        mnt: String,
    },
    Format {
        path: String,
        id: DriveId,
    },
    Wipe {
        path: String,
        id: DriveId,
    },
}

/// What a task asks for when its passphrase was wrong: the form again, for the same drive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Retry {
    /// `mountpoint` is the folder the user typed (empty on a Mac, or when they left it empty).
    Mount {
        path: String,
        attempt: u32,
        mountpoint: String,
    },
    Attach {
        file: String,
        attempt: u32,
    },
    Edit {
        path: String,
    },
}

pub fn wrong_passphrase_text(attempt: u32) -> String {
    format!("Wrong passphrase (attempt {attempt}) — try again")
}

pub const WRONG_CURRENT: &str = "Current passphrase was wrong — try again";

/// What the container form's size line shows while the free space is still being read.
const FREE_PENDING: &str = "…";

fn container_size_label(free: &str) -> String {
    format!("Size, e.g. 1G or 500M  (free: {free})")
}

fn base_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn has_labeler(fstype: &str) -> bool {
    config::LABELERS.iter().any(|l| l.fstype == fstype)
}

/// The warning block of the destructive forms.
pub fn danger_text(d: &Dev, what: &str) -> Vec<WarnLine> {
    let model = if d.disk().info.model.is_empty() {
        d.disk().info.tran.as_str()
    } else {
        d.disk().info.model.as_str()
    };
    let mut lines = vec![
        WarnLine::bold(what),
        WarnLine::plain(""),
        WarnLine::plain(format!(
            "Drive : {}  ({}, {})",
            d.path,
            human(Some(d.size)),
            model
        )),
    ];
    let parts: Vec<String> = d
        .walk()
        .into_iter()
        .skip(1)
        .filter(|x| x.dev_type == config::DEV_PART || x.dev_type == config::DEV_CRYPT)
        .map(|x| format!("{} {}", x.name, x.fstype).trim().to_string())
        .collect();
    if !parts.is_empty() {
        lines.push(WarnLine::plain(format!("Contains: {}", parts.join(", "))));
    }
    let mounts = d.all_mounts();
    if !mounts.is_empty() {
        lines.push(WarnLine::plain(format!(
            "Will unmount: {}",
            mounts.join(", ")
        )));
    }
    lines.push(WarnLine::plain(""));
    lines.push(WarnLine::bold(
        "ALL DATA ON IT WILL BE PERMANENTLY DESTROYED.",
    ));
    lines
}

impl App {
    // ───────────── looking things up ─────────────

    /// The drive under the cursor, with its tree.
    fn dev_at_cursor(&self) -> Option<Dev> {
        let path = &self.current()?.path;
        find(&self.roots, path).cloned()
    }

    pub(crate) fn dev_by_path(&self, path: &str) -> Option<Dev> {
        find(&self.roots, path).cloned()
    }

    /// What the job thread checks again before it acts on `dev`.
    fn pin(&self, dev: &Dev) -> Pin {
        self.pinned(DriveId::of(dev))
    }

    /// The pin of a form's drive, from the identity it was opened with.
    fn pinned(&self, id: DriveId) -> Pin {
        Pin {
            id,
            readonly: self.readonly,
        }
    }

    fn volume_at_cursor(&self) -> Option<(Dev, Dev)> {
        let d = self.dev_at_cursor()?;
        let v = volume_of(&self.roots, &d).clone();
        Some((d, v))
    }

    /// The checks every drive action starts with. `None` after a toast saying why not.
    fn guarded(&mut self, destructive: bool) -> Option<Dev> {
        let dev = self.dev_at_cursor();
        match guard::guard(dev.as_ref(), destructive, self.readonly) {
            Ok(()) => dev,
            Err(refusal) => {
                self.refuse(&refusal);
                None
            }
        }
    }

    fn refuse(&mut self, refusal: &Refusal) {
        let severity = match refusal.severity() {
            guard::Severity::Warning => Severity::Warning,
            guard::Severity::Error => Severity::Error,
        };
        self.notify(&refusal.to_string(), severity, toast::DEFAULT_TIMEOUT);
    }

    pub(crate) fn error(&mut self, text: &str) {
        self.notify(text, Severity::Error, toast::DEFAULT_TIMEOUT);
    }

    pub(crate) fn warn(&mut self, text: &str) {
        self.notify(text, Severity::Warning, toast::DEFAULT_TIMEOUT);
    }

    fn fs_options(&mut self) -> Option<Vec<(String, String)>> {
        if self.host.filesystems.is_empty() {
            self.error(NO_FILESYSTEMS);
            return None;
        }
        Some(
            self.host
                .filesystems
                .iter()
                .map(|f| (f.clone(), f.clone()))
                .collect(),
        )
    }

    fn fs_field(&mut self, label: &str) -> Option<Field> {
        let options = self.fs_options()?;
        Some(Field::select(
            "fs",
            label,
            options,
            &self.settings.default_fs,
        ))
    }

    // ───────────── dispatch ─────────────

    /// The drive actions (and Edit). Passphrases and other typing happen in a form; the work in a task.
    pub(crate) fn drive_action(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Mount => self.start_mount(),
            Cmd::Unmount => self.start_umount(),
            Cmd::Encrypt => self.start_encrypt(),
            Cmd::Container => self.start_container(),
            Cmd::Format => self.start_format(),
            Cmd::Wipe => self.start_wipe(),
            Cmd::Attach => self.start_attach(),
            Cmd::Edit => self.start_edit(),
            _ => {}
        }
    }

    // ───────────── mount ─────────────

    fn start_mount(&mut self) {
        let Some(_) = self.guarded(false) else { return };
        let Some((_, v)) = self.volume_at_cursor() else {
            return;
        };
        let inner = v.mapper();
        let mounted = match inner {
            Some(i) => i.all_mounts(),
            None => v.mounts.clone(),
        };
        if !mounted.is_empty() {
            let shown = inner.map_or_else(|| v.all_mounts(), Dev::all_mounts);
            self.info(&format!("already mounted at {}", shown.join(", ")));
            return;
        }
        if !v.is_luks() && inner.is_none() && v.fstype.is_empty() {
            let hint = if v.dev_type == config::DEV_DISK && !v.children.is_empty() {
                NOTHING_TO_MOUNT_DISK
            } else {
                NOTHING_TO_MOUNT_BARE
            };
            self.warn(&format!("nothing to mount on {}: {hint}", v.path));
            return;
        }
        self.open_mount_form(&v, 1, "", "");
    }

    /// The folder suggested for a mount of `v` (its unlocked volume, if open).
    fn suggested_mountpoint(&self, v: &Dev) -> String {
        let src = v.mapper().unwrap_or(v);
        let base = naming::mount_base(&self.settings, &self.host.user, self.mac);
        let uuid = Some(src.uuid.as_str()).filter(|u| !u.is_empty());
        naming::default_mountpoint(
            &base,
            &[
                Some(src.label.as_str()),
                Some(v.label.as_str()),
                Some(v.partlabel.as_str()),
            ],
            uuid,
            &v.kname,
        )
        .to_string_lossy()
        .into_owned()
    }

    /// `typed` is a folder the user already chose (a retry); empty means the suggested one.
    fn open_mount_form(&mut self, v: &Dev, attempt: u32, typed: &str, error: &str) {
        let locked = v.is_luks() && v.mapper().is_none();
        let title = format!(
            "{} {}",
            if locked { "Unlock & mount" } else { "Mount" },
            v.path
        );
        let mountpoint = self.suggested_mountpoint(v);
        let mut note = format!(
            "{}  {}",
            if v.label.is_empty() {
                &v.partlabel
            } else {
                &v.label
            },
            human(Some(v.size))
        );
        if self.mac {
            // The folder's name becomes the share's: it is the suggested folder's, also when retrying.
            note.push_str(&format!(
                "\nAppears on the Mac in {}/{}",
                self.host.mac_folder,
                base_name(&mountpoint)
            ));
        }
        let mut fields = Vec::new();
        if locked {
            fields.push(Field::password(
                "pw",
                &format!("Passphrase for {}", v.path),
                false,
            ));
        }
        if !self.mac {
            fields.push(Field::input(
                "mountpoint",
                "Mount at (folder is created if missing)",
                if typed.is_empty() { &mountpoint } else { typed },
            ));
        }
        let purpose = Purpose::Mount {
            path: v.path.clone(),
            id: DriveId::of(v),
            attempt,
        };
        self.open_form(
            Form::new(&title, purpose, fields)
                .note(&note)
                .ok("Mount", false)
                .error(error),
        );
    }

    // ───────────── unmount ─────────────

    fn start_umount(&mut self) {
        let Some(_) = self.guarded(false) else { return };
        let Some((d, mut v)) = self.volume_at_cursor() else {
            return;
        };
        if v.dev_type == config::DEV_DISK {
            // A whole disk: unmount everything on it.
            v = d;
        }
        if v.has_system_mounts() {
            return self.error("refusing to unmount a system volume");
        }
        let any_crypt = v.walk().iter().any(|x| x.dev_type == config::DEV_CRYPT);
        if v.all_mounts().is_empty() && !any_crypt {
            return self.info(&format!("{} is not mounted or unlocked", v.path));
        }
        let title = format!("Unmounting {}", v.path);
        let pin = self.pin(&v);
        self.start_task(&title, TaskJob::Umount { dev: v, pin }, true, None);
    }

    // ───────────── encrypt ─────────────

    fn start_encrypt(&mut self) {
        let Some(d) = self.guarded(true) else { return };
        if d.dev_type != config::DEV_DISK && d.dev_type != config::DEV_PART {
            return self.warn("select a drive or partition");
        }
        let what = if d.dev_type == config::DEV_DISK {
            "Encrypt the WHOLE drive: new partition table + one LUKS2 partition"
        } else {
            "Encrypt this partition with LUKS2"
        };
        let Some(fs) = self.fs_field("Filesystem inside") else {
            return;
        };
        let label = if d.label.is_empty() {
            DEFAULT_ENCRYPT_LABEL
        } else {
            &d.label
        };
        let fields = vec![
            Field::password(
                "pw",
                "New passphrase (LUKS2 · aes-xts-512 · argon2id)",
                true,
            ),
            Field::password("pw2", "Repeat passphrase", false),
            fs,
            Field::input("label", "Name / label", label),
            Field::checkbox("keep", "Leave it unlocked & mounted when done", true),
        ];
        let purpose = Purpose::Encrypt {
            path: d.path.clone(),
            id: DriveId::of(&d),
        };
        self.open_form(
            Form::new(&format!("Encrypt {}", d.path), purpose, fields)
                .warning(danger_text(&d, what))
                .note(ENCRYPT_NOTE)
                .confirm(&d.path)
                .ok("Encrypt", true),
        );
    }

    // ───────────── edit ─────────────

    fn start_edit(&mut self) {
        let Some(_) = self.guarded(false) else { return };
        let Some((_, v)) = self.volume_at_cursor() else {
            return;
        };
        self.open_edit_form(&v, "");
    }

    fn open_edit_form(&mut self, d: &Dev, error: &str) {
        let mut fields = Vec::new();
        let mut current: Vec<(&'static str, String)> = Vec::new();
        if d.dev_type == config::DEV_PART && d.disk().info.pttype == "gpt" {
            fields.push(Field::input(
                "partname",
                "Partition name (GPT)",
                &d.partlabel,
            ));
            current.push(("partname", d.partlabel.clone()));
        }
        if d.is_luks() && d.fsver == "2" {
            fields.push(Field::input(
                "lukslabel",
                "Encrypted volume label (LUKS)",
                &d.label,
            ));
            current.push(("lukslabel", d.label.clone()));
        }
        let fsdev: Option<&Dev> = if d.is_luks() {
            d.mapper()
        } else if has_labeler(&d.fstype) {
            Some(d)
        } else {
            None
        };
        let mut fs_target = None;
        if let Some(f) =
            fsdev.filter(|f| has_labeler(&f.fstype) && self.source.can_relabel(&f.fstype))
        {
            fields.push(Field::input(
                "fslabel",
                &format!("Filesystem label ({})", f.fstype),
                &f.label,
            ));
            current.push(("fslabel", f.label.clone()));
            fs_target = Some((f.path.clone(), f.fstype.clone()));
        }
        if d.is_luks() {
            fields.push(Field::password(
                "curpw",
                "Current passphrase (only to change it)",
                false,
            ));
            fields.push(Field::password("newpw", "New passphrase", false));
            fields.push(Field::password("newpw2", "Repeat new passphrase", false));
        }
        if fields.is_empty() {
            return self
                .warn("nothing editable here (whole drives have no name; pick a partition)");
        }
        let note = if d.is_luks() && d.mapper().is_none() {
            EDIT_NOTE_LOCKED
        } else {
            ""
        };
        let purpose = Purpose::Edit {
            path: d.path.clone(),
            id: DriveId::of(d),
            current,
            fsdev: fs_target,
        };
        self.open_form(
            Form::new(&format!("Edit {}", d.path), purpose, fields)
                .note(note)
                .ok("Save", false)
                .error(error),
        );
    }

    // ───────────── attach ─────────────

    fn start_attach(&mut self) {
        if let Err(refusal) = guard::guard_readonly(self.readonly) {
            return self.refuse(&refusal);
        }
        let base = self
            .dev_at_cursor()
            .and_then(|d| d.all_mounts().into_iter().find(|m| m != config::SWAP_MOUNT))
            .unwrap_or_default();
        let file = if base.is_empty() {
            String::new()
        } else {
            format!("{base}/{DEFAULT_CONTAINER_FILE}")
        };
        self.open_attach_form(&file, 1, "");
    }

    fn open_attach_form(&mut self, file: &str, attempt: u32, error: &str) {
        let fields = vec![
            Field::input("file", "Container file", file),
            Field::password("pw", "Passphrase", false),
        ];
        self.open_form(
            Form::new(
                "Open encrypted container file",
                Purpose::Attach { attempt },
                fields,
            )
            .ok("Open", false)
            .error(error),
        );
    }

    /// `~` and `~/...` mean the invoking user's home, not root's.
    fn expand_home(&self, path: &str) -> String {
        if path == "~" {
            return self.host.home.to_string_lossy().into_owned();
        }
        match path.strip_prefix("~/") {
            Some(rest) => self.host.home.join(rest).to_string_lossy().into_owned(),
            None => path.to_string(),
        }
    }

    // ───────────── container ─────────────

    fn start_container(&mut self) {
        let Some(d) = self.guarded(false) else { return };
        let mnts: Vec<String> = d
            .all_mounts()
            .into_iter()
            .filter(|m| m != config::SWAP_MOUNT)
            .collect();
        let Some(mnt) = mnts.into_iter().next() else {
            return self.warn("mount the drive first with [m], then create the container on it");
        };
        let Some(fs) = self.fs_field("Filesystem inside") else {
            return;
        };
        let fields = vec![
            Field::input(
                "file",
                &format!("File name (in {mnt})"),
                DEFAULT_CONTAINER_FILE,
            ),
            Field::input(
                "size",
                &container_size_label(FREE_PENDING),
                DEFAULT_CONTAINER_SIZE,
            ),
            Field::password("pw", "New passphrase", true),
            Field::password("pw2", "Repeat passphrase", false),
            fs,
            Field::input("label", "Label", DEFAULT_CONTAINER_LABEL),
            Field::checkbox(
                "rand",
                "Pre-fill with random data (slower, hides how full it is)",
                false,
            ),
        ];
        self.open_form(
            Form::new(
                &format!("New encrypted container on {mnt}"),
                Purpose::Container { mnt: mnt.clone() },
                fields,
            )
            .ok("Create", false),
        );
        // The free space is read on a job thread; the form shows it when it arrives.
        self.jobs.free_space(&self.source, mnt);
    }

    /// The free space of `mnt` arrived: it goes into the label of the container form still open for it.
    pub(crate) fn free_space_known(&mut self, mnt: &str, bytes: Option<u64>) {
        let Mode::Form(form) = &mut self.mode else {
            return;
        };
        if !matches!(&form.purpose, Purpose::Container { mnt: open } if open == mnt) {
            return;
        }
        let free = bytes.map_or_else(|| "?".to_string(), |b| human(Some(b)));
        if let Some(field) = form.fields.iter_mut().find(|f| f.key == "size") {
            field.label = container_size_label(&free);
        }
    }

    // ───────────── format ─────────────

    fn start_format(&mut self) {
        let Some(d) = self.guarded(true) else { return };
        let what = match d.dev_type.as_str() {
            config::DEV_DISK => "Format the WHOLE drive: new partition table + one partition",
            config::DEV_CRYPT => "Re-format the filesystem inside this unlocked encrypted volume",
            _ => "Format partition",
        };
        let Some(fs) = self.fs_field("Filesystem") else {
            return;
        };
        let label = if d.label.is_empty() {
            DEFAULT_FORMAT_LABEL
        } else {
            &d.label
        };
        let fields = vec![fs, Field::input("label", "Name / label", label)];
        let purpose = Purpose::Format {
            path: d.path.clone(),
            id: DriveId::of(&d),
        };
        self.open_form(
            Form::new(&format!("Format {}", d.path), purpose, fields)
                .warning(danger_text(&d, what))
                .confirm(&d.path)
                .ok("Format", true),
        );
    }

    // ───────────── wipe ─────────────

    fn start_wipe(&mut self) {
        let Some(d) = self.guarded(true) else { return };
        if d.dev_type == config::DEV_CRYPT {
            return self.warn("select the partition or drive to wipe");
        }
        let options = WIPE_MODES
            .iter()
            .map(|(l, v)| (l.to_string(), v.to_string()))
            .collect();
        let fields = vec![Field::select("mode", "Method", options, "quick")];
        let purpose = Purpose::Wipe {
            path: d.path.clone(),
            id: DriveId::of(&d),
        };
        self.open_form(
            Form::new(&format!("Wipe {}", d.path), purpose, fields)
                .warning(danger_text(&d, "Wipe drive"))
                .confirm(&d.path)
                .ok("Wipe", true),
        );
    }

    // ───────────── forms ─────────────

    fn open_form(&mut self, form: Form) {
        self.mode = Mode::Form(Box::new(form));
    }

    pub(crate) fn form_outcome(&mut self, outcome: Outcome) {
        match outcome {
            Outcome::Pending => {}
            Outcome::Cancel => self.mode = Mode::Main,
            Outcome::Submit(values) => {
                let Mode::Form(form) = std::mem::replace(&mut self.mode, Mode::Main) else {
                    return;
                };
                // The rest of the form is dropped here: what it still holds is wiped.
                let Form { purpose, .. } = *form;
                self.submitted(purpose, values);
            }
        }
    }

    fn submitted(&mut self, purpose: Purpose, mut v: Values) {
        match purpose {
            Purpose::Mount { path, id, attempt } => {
                let Some(dev) = self.dev_by_path(&path) else {
                    return self.error(DRIVE_GONE);
                };
                let target = if self.mac {
                    None
                } else {
                    Some(v.text("mountpoint").trim().to_string()).filter(|t| !t.is_empty())
                };
                let retry = Retry::Mount {
                    path: path.clone(),
                    attempt,
                    mountpoint: target.clone().unwrap_or_default(),
                };
                let job = TaskJob::Mount {
                    dev,
                    pin: self.pinned(id),
                    pw: v.secret("pw"),
                    target,
                };
                self.start_task(&format!("Mounting {path}"), job, true, Some(retry));
            }
            Purpose::Encrypt { path, id } => {
                let (Some(dev), Some(pw)) = (self.dev_by_path(&path), v.secret("pw")) else {
                    return self.error(DRIVE_GONE);
                };
                let job = TaskJob::Encrypt {
                    dev,
                    pin: self.pinned(id),
                    pw,
                    fs: v.choice("fs").to_string(),
                    label: v.text("label").trim().to_string(),
                    keep_open: v.flag("keep"),
                };
                self.start_task(&format!("Encrypting {path}"), job, false, None);
            }
            Purpose::Edit {
                path,
                id,
                current,
                fsdev,
            } => self.submit_edit(path, id, current, fsdev, v),
            Purpose::Attach { attempt } => {
                // Whether the file exists is the task's to find out: a stat can block.
                let file = self.expand_home(v.text("file").trim());
                let Some(pw) = v.secret("pw") else { return };
                let retry = Retry::Attach {
                    file: file.clone(),
                    attempt,
                };
                let job = TaskJob::Attach {
                    file: file.clone(),
                    pw,
                };
                self.start_task(&format!("Opening {file}"), job, true, Some(retry));
            }
            Purpose::Container { mnt } => self.submit_container(mnt, v),
            Purpose::Format { path, id } => {
                let Some(dev) = self.dev_by_path(&path) else {
                    return self.error(DRIVE_GONE);
                };
                let job = TaskJob::Format {
                    dev,
                    pin: self.pinned(id),
                    fs: v.choice("fs").to_string(),
                    label: v.text("label").trim().to_string(),
                };
                self.start_task(&format!("Formatting {path}"), job, false, None);
            }
            Purpose::Wipe { path, id } => {
                let (Some(dev), Some(mode)) =
                    (self.dev_by_path(&path), WipeMode::parse(v.choice("mode")))
                else {
                    return self.error(DRIVE_GONE);
                };
                let title = format!("Wiping {path} ({})", mode.name());
                let pin = self.pinned(id);
                self.start_task(&title, TaskJob::Wipe { dev, pin, mode }, false, None);
            }
        }
    }

    fn submit_edit(
        &mut self,
        path: String,
        id: DriveId,
        current: Vec<(&'static str, String)>,
        fsdev: Option<(String, String)>,
        mut v: Values,
    ) {
        let Some(dev) = self.dev_by_path(&path) else {
            return self.error(DRIVE_GONE);
        };
        let changed = |key: &str| -> Option<String> {
            let was = current.iter().find(|(k, _)| *k == key).map(|(_, c)| c)?;
            let now = v.text(key).trim();
            (now != was).then(|| now.to_string())
        };
        let mut changes = EditChanges {
            partname: changed("partname"),
            lukslabel: changed("lukslabel"),
            ..EditChanges::default()
        };
        if let (Some(label), Some((fsdev, fstype))) = (changed("fslabel"), fsdev) {
            changes.fslabel = Some(FsLabelChange {
                fsdev,
                fstype,
                label,
            });
        }
        if v.secret_filled("newpw") || v.secret_filled("curpw") {
            if !v.secrets_equal("newpw", "newpw2") {
                return self.error("new passphrases do not match");
            }
            if v.secret_chars("newpw") < crate::form::PW_MIN_CHARS || !v.secret_filled("curpw") {
                return self.error("enter the current passphrase and a new one of 8+ characters");
            }
            if let (Some(current), Some(new)) = (v.secret("curpw"), v.secret("newpw")) {
                changes.newpw = Some(PassphraseChange { current, new });
            }
        }
        if changes.partname.is_none()
            && changes.lukslabel.is_none()
            && changes.fslabel.is_none()
            && changes.newpw.is_none()
        {
            return self.info("nothing changed");
        }
        let auto_close = changes.newpw.is_none();
        let pin = self.pinned(id);
        let title = format!("Editing {path}");
        let retry = Retry::Edit { path };
        self.start_task(
            &title,
            TaskJob::Edit { dev, pin, changes },
            auto_close,
            Some(retry),
        );
    }

    fn submit_container(&mut self, mnt: String, mut v: Values) {
        let size = match parse_size(v.text("size")) {
            Ok(s) => s,
            Err(e) => return self.error(&e.user),
        };
        if size < MIN_CONTAINER_BYTES {
            return self.error("container must be at least 32M");
        }
        let name = v.text("file").trim().to_string();
        if name.is_empty() || name.contains('/') {
            return self.error("give a plain file name");
        }
        let Some(pw) = v.secret("pw") else { return };
        let job = TaskJob::Container {
            mnt: mnt.clone(),
            filename: name,
            size,
            pw,
            fs: v.choice("fs").to_string(),
            label: v.text("label").trim().to_string(),
            fill_random: v.flag("rand"),
        };
        self.start_task(&format!("Creating container on {mnt}"), job, false, None);
    }

    // ───────────── tasks ─────────────

    /// Opens the task screen and starts `job` on a job thread.
    pub(crate) fn start_task(
        &mut self,
        title: &str,
        job: TaskJob,
        auto_close: bool,
        retry: Option<Retry>,
    ) {
        let (events, rx) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        self.next_task += 1;
        let id = self.next_task;
        self.mode = Mode::Task(Box::new(TaskView::new(
            id,
            title,
            auto_close,
            retry,
            rx,
            cancel.clone(),
        )));
        let io = TaskChannel { events, cancel };
        self.jobs
            .task(&self.source, id, job, self.settings.clone(), io);
    }

    /// Leaves the task screen: the drives are read again, and a wrong passphrase brings its form back.
    pub(crate) fn close_task(&mut self) {
        let Mode::Task(view) = std::mem::replace(&mut self.mode, Mode::Main) else {
            return;
        };
        self.rescan(true);
        if std::mem::take(&mut self.exit_on_close) {
            self.quit = true;
        }
        let wrong = view.wrong_pw;
        if let (true, Some(retry)) = (wrong, view.retry) {
            self.retry(retry);
        }
        if std::mem::take(&mut self.quit_after_task) {
            self.quit_requested();
        }
    }

    fn retry(&mut self, retry: Retry) {
        match retry {
            Retry::Mount {
                path,
                attempt,
                mountpoint,
            } => {
                let Some(dev) = self.dev_by_path(&path) else {
                    return self.error(DRIVE_GONE);
                };
                let said = wrong_passphrase_text(attempt);
                self.open_mount_form(&dev, attempt + 1, &mountpoint, &said);
            }
            Retry::Attach { file, attempt } => {
                self.open_attach_form(&file, attempt + 1, &wrong_passphrase_text(attempt));
            }
            Retry::Edit { path } => {
                let Some(dev) = self.dev_by_path(&path) else {
                    return self.error(DRIVE_GONE);
                };
                self.open_edit_form(&dev, WRONG_CURRENT);
            }
        }
    }

    // ───────────── settings ─────────────

    pub(crate) fn open_settings(&mut self) {
        let (theme, transparent) = match &self.preview {
            Some((t, x)) => (t.clone(), *x),
            None => (self.settings.theme.clone(), self.settings.transparent),
        };
        let view = SettingsView::new(
            &self.settings,
            &theme,
            transparent,
            &self.host.filesystems,
            self.mac,
            &self.host.settings_path,
        );
        self.mode = Mode::Settings(Box::new(view));
    }

    /// The theme and transparency on screen, before they are saved.
    fn preview_settings(&mut self) {
        if let Mode::Settings(view) = &self.mode {
            self.preview = Some((view.theme_name().to_string(), view.transparent));
        }
    }

    pub(crate) fn settings_action(&mut self, action: Action) {
        let secs = Duration::from_secs(settings_screen::LINK_TOAST_SECONDS);
        match action {
            Action::None => {}
            Action::Preview => self.preview_settings(),
            Action::Back => self.mode = Mode::Main,
            Action::Save => self.save_settings(),
            Action::Help => {
                // Help opens over the settings and gives them back when it closes.
                let help = Mode::Help(crate::app::Scroll::default());
                self.parked = Some(std::mem::replace(&mut self.mode, help));
            }
            Action::Updates => self.open_link(config::RELEASES, "", secs),
            Action::Family => self.open_link(config::DEV_GITHUB, "", secs),
            Action::Android => self.open_link(config::ANDROID, "", secs),
            Action::Tip(n) => {
                let url = format!("{}?amount={n}&app=cryptic-vaults", config::TIP_PAGE);
                self.open_link(&url, settings_screen::THANKS, secs);
            }
        }
    }

    /// Asks for `url` to open and says what happened; `then` replaces the URL in the message when it is not empty.
    fn open_link(&mut self, url: &str, then: &str, timeout: Duration) {
        let said = self.links.open_url(url);
        let tail = if then.is_empty() { url } else { then };
        self.notify(&format!("{said} — {tail}"), Severity::Information, timeout);
    }

    /// Applies the screen's values at once (a failed write does not undo them, as in the Python app) and writes
    /// the file on a job thread; its result is toasted when it arrives.
    fn save_settings(&mut self) {
        let Mode::Settings(view) = &self.mode else {
            return;
        };
        let new = view.to_settings(&self.settings);
        self.settings = new.clone();
        self.preview = None;
        self.mode = Mode::Main;
        self.jobs.save(&self.source, new);
        self.rescan(true);
    }

    /// The write finished.
    pub(crate) fn settings_saved(&mut self, result: Result<(), String>) {
        match result {
            Ok(()) => self.info(settings_screen::SAVED),
            Err(reason) => self.error(&format!("could not save: {reason}")),
        }
    }

    pub(crate) fn quit_requested(&mut self) {
        if matches!(&self.mode, Mode::Task(v) if !v.done) {
            return self.warn(TASK_RUNNING);
        }
        if !self.mac {
            self.quit = true;
        } else if !self.quit_checking {
            // On a Mac the drives close first: a job thread looks, then the app leaves or closes them.
            self.quit_checking = true;
            self.jobs.quit_check(&self.source);
        }
    }
}
