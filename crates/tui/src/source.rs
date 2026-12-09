//! The seam between the interface and the core: what the TUI needs to know about the drives.
//! `main.rs` picks the implementation; tests use a fake. Wiring the real core is one adapter that implements
//! `Source` (lsblk through the runner, rows from the device tree's cells(), stats(), details::build()).
//! Both calls block (lsblk, smartctl, cryptsetup): the TUI only ever calls them on a job thread.

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::Sender;
use std::sync::Arc;

use cryptic_vaults_core::ctx::TaskEvent;
use cryptic_vaults_core::device::Dev;
use cryptic_vaults_core::error::{OpError, TaskError};
use cryptic_vaults_core::mac::{MacDrive, MacFacts};
use cryptic_vaults_core::ops::wipe::WipeMode;
use cryptic_vaults_core::secret::Secret;
use cryptic_vaults_core::settings::Settings;
use cryptic_vaults_core::tasks::EditChanges;

use crate::quit_close::Next;

/// How a cell is coloured. The theme maps each tag to a colour; the tags are the palette names of the Python app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Text,
    /// Bold mauve: a root device, an encryption type.
    Mauve,
    Overlay0,
    Overlay1,
    Subtext0,
    Subtext1,
    Green,
    GreenBold,
    Yellow,
    Teal,
    Peach,
    Red,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cell {
    pub text: String,
    pub tone: Tone,
}

impl Cell {
    pub fn new(text: impl Into<String>, tone: Tone) -> Cell {
        Cell {
            text: text.into(),
            tone,
        }
    }
}

/// The table's columns, in order.
pub const COLUMNS: [&str; 8] = [
    "Device",
    "Name",
    "Size",
    "Encrypted",
    "Encryption",
    "Filesystem",
    "Status",
    "Mountpoint",
];
/// The Size column is right-justified.
pub const SIZE_COLUMN: usize = 2;

/// One table row. `cells[0]` is the icon plus name; `branch` is the tree prefix drawn before it in grey.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowModel {
    /// Row key: the device path.
    pub path: String,
    pub depth: usize,
    pub branch: String,
    pub cells: [Cell; 8],
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stats {
    pub disks: usize,
    pub usb: usize,
    pub partitions: usize,
    pub encrypted: usize,
    pub unlocked: usize,
    pub mounted: usize,
}

impl Stats {
    /// The stats line: label and value pairs in display order.
    pub fn items(&self) -> [(&'static str, usize); 6] {
        [
            ("DISKS", self.disks),
            ("USB", self.usb),
            ("PARTITIONS", self.partitions),
            ("ENCRYPTED", self.encrypted),
            ("UNLOCKED", self.unlocked),
            ("MOUNTED", self.mounted),
        ]
    }
}

/// What a rescan returns: the rows, the stats over the same rows, and the raw lsblk text (a rescan whose
/// text equals the last one is not redrawn unless forced).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listing {
    pub rows: Vec<RowModel>,
    pub stats: Stats,
    pub snapshot: String,
    /// The device trees the rows were made from: the actions read the drive's facts here.
    pub roots: Vec<Dev>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub title: String,
    pub rows: Vec<(String, String)>,
}

/// What the interface needs to know about this host and the user it works for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostInfo {
    pub user: String,
    pub uid: u32,
    /// The user's home: `~` in a typed path means this.
    pub home: PathBuf,
    /// Mac container: mounts are shared back to the Mac.
    pub macos: bool,
    /// Where the Mac wrapper shows mounted drives, as the Mac names it (shown in the mount form).
    pub mac_folder: String,
    /// The filesystems that can be made here, in menu order.
    pub filesystems: Vec<String>,
    /// Where the settings are saved (shown in Settings).
    pub settings_path: String,
}

impl Default for HostInfo {
    fn default() -> Self {
        HostInfo {
            user: "user".into(),
            uid: 1000,
            home: PathBuf::from("/home/user"),
            macos: false,
            mac_folder: "~/cryptic-vaults".into(),
            filesystems: vec!["ext4".into()],
            settings_path: String::new(),
        }
    }
}

/// Who a drive was when the form for an action opened: the serial where the drive has one, else its kernel
/// name, and its size. The job thread compares it with the drive it finds then, so a swapped drive is not touched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriveId {
    serial: String,
    kname: String,
    size: u64,
}

impl DriveId {
    pub fn of(dev: &Dev) -> DriveId {
        DriveId {
            serial: dev.disk().info.serial.trim().to_string(),
            kname: dev.kname.clone(),
            size: dev.size,
        }
    }

    /// Whether `dev` is the drive this identity was taken from.
    pub fn matches(&self, dev: &Dev) -> bool {
        let now = DriveId::of(dev);
        let same_drive = if self.serial.is_empty() && now.serial.is_empty() {
            self.kname == now.kname
        } else {
            self.serial == now.serial
        };
        same_drive && self.size == now.size
    }
}

/// What the job thread checks again before it runs an action on a drive: the drive is still the one the form
/// was opened for, and the guard still allows the action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pin {
    pub id: DriveId,
    pub readonly: bool,
}

/// One action on a drive, with everything it needs owned, so it can move to a job thread. Passphrases are
/// `Secret`s: wiped when the task ends.
pub enum TaskJob {
    Mount {
        dev: Dev,
        pin: Pin,
        pw: Option<Secret>,
        target: Option<String>,
    },
    Umount {
        dev: Dev,
        pin: Pin,
    },
    Edit {
        dev: Dev,
        pin: Pin,
        changes: EditChanges,
    },
    Attach {
        file: String,
        pw: Secret,
    },
    Encrypt {
        dev: Dev,
        pin: Pin,
        pw: Secret,
        fs: String,
        label: String,
        keep_open: bool,
    },
    Container {
        mnt: String,
        filename: String,
        size: u64,
        pw: Secret,
        fs: String,
        label: String,
        fill_random: bool,
    },
    Format {
        dev: Dev,
        pin: Pin,
        fs: String,
        label: String,
    },
    Wipe {
        dev: Dev,
        pin: Pin,
        mode: WipeMode,
    },
    /// Closing every drive before quitting on a Mac.
    QuitClose,
}

/// Where a running task reports to, and how it is told to stop.
pub struct TaskChannel {
    pub events: Sender<TaskEvent>,
    pub cancel: Arc<AtomicBool>,
}

pub trait Source: Send + Sync {
    /// The drive tree. `show_loops` false drops the loop roots (stats are over what is kept).
    fn devices(&self, show_loops: bool) -> Result<Listing, String>;
    /// The details of one device, by path.
    fn details(&self, path: &str) -> Result<Vec<Section>, String>;

    /// What the details panel's Mac rows need for one device. Blocks (stats files): a job thread only.
    fn mac_facts(&self, _path: &str, _drives: &[MacDrive]) -> MacFacts {
        MacFacts::default()
    }
    /// Whether quitting has drives to close first (Mac only). Blocks (lsblk): a job thread only.
    fn quit_check(&self) -> Result<Next, String> {
        Ok(Next::Exit)
    }

    /// Facts about this host; asked once, when the app starts.
    fn host(&self) -> HostInfo {
        HostInfo::default()
    }
    /// Whether the tool that sets this filesystem's label is installed.
    fn can_relabel(&self, _fstype: &str) -> bool {
        false
    }
    /// Bytes free on the filesystem holding `path`.
    fn free_bytes(&self, _path: &str) -> Option<u64> {
        None
    }
    /// Runs one action to its end. Blocks: only called on a job thread.
    fn run_task(
        &self,
        _job: TaskJob,
        _settings: &Settings,
        _io: TaskChannel,
    ) -> Result<(), TaskError> {
        Err(OpError::new("this build cannot run drive actions").into())
    }
    /// Writes the settings file. The error is the reason, in words. Blocks: only called on a job thread.
    fn save_settings(&self, _settings: &Settings) -> Result<(), String> {
        Err("the settings cannot be saved here".into())
    }
}

/// Stands in until the core adapter exists: every call fails with this message.
pub struct Unwired;

impl Source for Unwired {
    fn devices(&self, _show_loops: bool) -> Result<Listing, String> {
        Err("the drive list is not wired to the core yet".into())
    }

    fn details(&self, _path: &str) -> Result<Vec<Section>, String> {
        Err("the drive details are not wired to the core yet".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cryptic_vaults_core::device::parse_devices;

    fn disk(serial: &str, kname: &str, size: u64) -> Dev {
        let serial = if serial.is_empty() {
            String::new()
        } else {
            format!(r#","serial":"{serial}""#)
        };
        let json = format!(
            r#"{{"blockdevices":[{{"name":"{kname}","kname":"{kname}","path":"/dev/{kname}","type":"disk","size":{size}{serial}}}]}}"#
        );
        parse_devices(&json, false).unwrap().remove(0)
    }

    mod drive_id {
        use super::*;

        #[test]
        fn same_serial_and_size_match_even_under_another_kernel_name() {
            // Arrange
            let id = DriveId::of(&disk("S1", "sdb", 100));
            // Act / Assert
            assert!(id.matches(&disk("S1", "sdc", 100)));
        }

        #[test]
        fn another_serial_does_not_match() {
            // Arrange
            let id = DriveId::of(&disk("S1", "sdb", 100));
            // Act / Assert
            assert!(!id.matches(&disk("S2", "sdb", 100)));
        }

        #[test]
        fn a_serial_that_appears_or_vanishes_does_not_match() {
            // Arrange
            let with = DriveId::of(&disk("S1", "sdb", 100));
            let without = DriveId::of(&disk("", "sdb", 100));
            // Act / Assert
            assert!(!with.matches(&disk("", "sdb", 100)));
            assert!(!without.matches(&disk("S1", "sdb", 100)));
        }

        #[test]
        fn without_a_serial_the_kernel_name_and_size_decide() {
            // Arrange
            let id = DriveId::of(&disk("", "sdb", 100));
            // Act / Assert
            assert!(id.matches(&disk("", "sdb", 100)));
            assert!(!id.matches(&disk("", "sdc", 100)));
            assert!(!id.matches(&disk("", "sdb", 101)));
        }

        #[test]
        fn another_size_does_not_match_even_with_the_same_serial() {
            // Arrange
            let id = DriveId::of(&disk("S1", "sdb", 100));
            // Act / Assert
            assert!(!id.matches(&disk("S1", "sdb", 200)));
        }
    }
}
