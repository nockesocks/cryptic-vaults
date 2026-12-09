//! Every constant of the app lives here: timeouts, URLs, names, tables and defaults.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::error::OpError;
use crate::user;

// ───────────── runner ─────────────
/// The only places a tool is looked up; the user's own PATH is never used.
pub const RUNNER_PATH: &str = "/usr/sbin:/usr/bin:/sbin:/bin";
/// Locale for every child, so tool output can be parsed and read.
pub const RUNNER_LOCALE: &str = "C";
/// Deadline of a command that sets none.
pub const DEFAULT_DEADLINE: Duration = Duration::from_secs(60);
/// luksFormat and open derive a key with argon2id.
pub const LUKS_DEADLINE: Duration = Duration::from_secs(300);
pub const MKFS_DEADLINE: Duration = Duration::from_secs(600);
pub const LSBLK_DEADLINE: Duration = Duration::from_secs(10);
pub const SMARTCTL_DEADLINE: Duration = Duration::from_secs(15);
/// Bytes of stdout and of stderr kept, counted from the end.
pub const DEFAULT_MAX_OUTPUT: usize = 2000;
/// How often the runner looks whether the child has finished.
pub const RUNNER_POLL: Duration = Duration::from_millis(50);
/// After a kill, how long the runner waits for the output readers before giving up on them.
pub const RUNNER_READER_GRACE: Duration = Duration::from_secs(2);
/// File descriptor number the secret pipe has in the child (`/dev/fd/3`).
pub const EXTRA_FD: i32 = 3;

// ───────────── names, tables, defaults ─────────────
pub const MAPPER_PREFIX: &str = "cryptic-vaults_";
/// Container files get this after the prefix: `cryptic-vaults_c_<stem>`.
pub const CONTAINER_MAPPER_INFIX: &str = "c_";
pub const SYSTEM_MOUNTS: [&str; 8] = [
    "/",
    "/boot",
    "/boot/efi",
    "/efi",
    "/home",
    "/usr",
    "/var",
    "[SWAP]",
];
pub const SYSTEM_MOUNT_PREFIXES: [&str; 3] = ["/usr/", "/var/", "/boot/"];
/// Filesystems that take their owner from mount options (`uid=`, `gid=`), not from chown.
pub const FOREIGN_OWNER_FS: [&str; 4] = ["vfat", "exfat", "ntfs", "ntfs3"];

/// How to make one filesystem.
pub struct Mkfs {
    pub fstype: &'static str,
    pub binary: &'static str,
    pub label_flag: &'static str,
    pub force_flag: Option<&'static str>,
}

pub const MKFS: [Mkfs; 6] = [
    Mkfs {
        fstype: "ext4",
        binary: "mkfs.ext4",
        label_flag: "-L",
        force_flag: Some("-F"),
    },
    Mkfs {
        fstype: "btrfs",
        binary: "mkfs.btrfs",
        label_flag: "-L",
        force_flag: Some("-f"),
    },
    Mkfs {
        fstype: "xfs",
        binary: "mkfs.xfs",
        label_flag: "-L",
        force_flag: Some("-f"),
    },
    Mkfs {
        fstype: "exfat",
        binary: "mkfs.exfat",
        label_flag: "-n",
        force_flag: None,
    },
    Mkfs {
        fstype: "vfat",
        binary: "mkfs.vfat",
        label_flag: "-n",
        force_flag: None,
    },
    Mkfs {
        fstype: "ntfs",
        binary: "mkfs.ntfs",
        label_flag: "-L",
        force_flag: Some("-Q"),
    },
];

/// How to relabel one filesystem; `{dev}` and `{label}` are replaced by the caller.
pub struct Labeler {
    pub fstype: &'static str,
    pub argv: &'static [&'static str],
}

pub const LABELERS: [Labeler; 8] = [
    Labeler {
        fstype: "ext2",
        argv: &["e2label", "{dev}", "{label}"],
    },
    Labeler {
        fstype: "ext3",
        argv: &["e2label", "{dev}", "{label}"],
    },
    Labeler {
        fstype: "ext4",
        argv: &["e2label", "{dev}", "{label}"],
    },
    Labeler {
        fstype: "btrfs",
        argv: &["btrfs", "filesystem", "label", "{dev}", "{label}"],
    },
    Labeler {
        fstype: "exfat",
        argv: &["exfatlabel", "{dev}", "{label}"],
    },
    Labeler {
        fstype: "vfat",
        argv: &["fatlabel", "{dev}", "{label}"],
    },
    Labeler {
        fstype: "ntfs",
        argv: &["ntfslabel", "{dev}", "{label}"],
    },
    Labeler {
        fstype: "xfs",
        argv: &["xfs_admin", "-L", "{label}", "{dev}"],
    },
];

// ───────────── settings ─────────────
pub const DEFAULT_THEME: &str = "cryptic-vaults-mocha";
pub const DEFAULT_MOUNT_BASE: &str = "/run/media/{user}";
pub const MOUNT_BASE_USER_TOKEN: &str = "{user}";
pub const MOUNT_BASE_MAC: &str = "/media";
pub const DEFAULT_FS: &str = "ext4";
pub const DEFAULT_RESCAN_SECONDS: u64 = 4;
/// 0 turns the automatic rescan off (the Python app's meaning); there is no minimum.
pub const SETTINGS_FILE: &str = "settings.json";
pub const SETTINGS_FILE_MODE: u32 = 0o600;
pub const SETTINGS_DIR_MODE: u32 = 0o700;

// ───────────── environment ─────────────
pub const ENV_DATA_DIR: &str = "CRYPTIC_VAULTS_DATA_DIR";
pub const ENV_HOST: &str = "CRYPTIC_VAULTS_HOST";
pub const ENV_HOST_MAC: &str = "macos";
pub const ENV_SUDO_USER: &str = "SUDO_USER";
/// Where the data dir lies under the invoking user's home.
pub const DATA_DIR_UNDER_HOME: [&str; 2] = [".config", "cryptic-vaults"];

// ───────────── strength meter ─────────────
pub const POOL_LOWER: u32 = 26;
pub const POOL_UPPER: u32 = 26;
pub const POOL_DIGIT: u32 = 10;
pub const POOL_OTHER: u32 = 33;
pub const STRENGTH_FAIR_BITS: u32 = 40;
pub const STRENGTH_GOOD_BITS: u32 = 64;
pub const STRENGTH_STRONG_BITS: u32 = 90;

// ───────────── links (the app's buttons and the Mac wrapper's allow-list) ─────────────
pub const RELEASES: &str = "https://github.com/nockesocks/cryptic-vaults/releases/latest";
pub const ANDROID: &str = "https://github.com/nockesocks/cryptic-vaults-android";
pub const DEV_GITHUB: &str = "https://github.com/nockesocks?tab=repositories&q=cryptic";
pub const TIP_PAGE: &str = "https://nockesocks.github.io/tip/";
/// The only pages the app may open.
pub const LINKS: [&str; 4] = [RELEASES, ANDROID, DEV_GITHUB, TIP_PAGE];

// ───────────── device model (lsblk) ─────────────
pub const LSBLK_COLUMNS: &str = "NAME,KNAME,PATH,TYPE,SIZE,FSTYPE,FSVER,LABEL,UUID,MODEL,SERIAL,VENDOR,TRAN,ROTA,RM,RO,HOTPLUG,MOUNTPOINTS,PKNAME,PTTYPE,PARTLABEL,WWN";
/// On macOS (the VM's udev has no device-mapper rules) and wherever no udev database exists (containers).
pub const LSBLK_BLKID_PROPERTIES: [&str; 2] = ["--properties-by", "file,blkid"];
/// The udev database folder; absent on systems without udev, where lsblk cannot read filesystem types from it.
pub const UDEV_DATA_DIR: &str = "/run/udev/data";
/// lsblk prints the whole tree, far more than the default output cut keeps.
pub const LSBLK_MAX_OUTPUT: usize = 4 * 1024 * 1024;
/// Roots whose name starts with one of these followed by a digit are not shown.
pub const HIDDEN_ROOT_PREFIXES: [&str; 2] = ["zram", "ram"];
/// On macOS also hidden: the VM's own disks, not the Mac's sticks.
pub const MAC_HIDDEN_ROOT_PREFIXES: [&str; 2] = ["vd", "sr"];
pub const DEV_DISK: &str = "disk";
pub const DEV_PART: &str = "part";
pub const DEV_LOOP: &str = "loop";
pub const DEV_CRYPT: &str = "crypt";
pub const TRAN_USB: &str = "usb";
pub const FS_LUKS: &str = "crypto_LUKS";
pub const FS_BITLOCKER: &str = "BitLocker";
pub const FS_SWAP: &str = "swap";
pub const SWAP_MOUNT: &str = "[SWAP]";
pub const ENC_LABEL_LUKS: &str = "LUKS";
pub const ENC_LABEL_CRYPT: &str = "dm-crypt";
pub const ENC_LABEL_BITLOCKER: &str = "BitLocker";
pub const SYSFS_BLOCK: &str = "/sys/block";
pub const SYSFS_DEVICES: &str = "/sys/devices";
/// A loop device's file, under `/sys/block/<kname>/`.
pub const SYSFS_LOOP_BACKING_FILE: &str = "loop/backing_file";
/// SCSI VPD page 0x80 (unit serial number) under `/sys/block/<kname>/`; its first four bytes are a header.
pub const SYSFS_VPD_SERIAL: &str = "device/vpd_pg80";
pub const VPD_HEADER_CHARS: usize = 4;

// ───────────── device list texts ─────────────
pub const EMPTY_CELL: &str = "—";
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
pub const NAME_MAX_CHARS: usize = 30;
pub const ELLIPSIS: &str = "…";
pub const BRANCH_MID: &str = "├─ ";
pub const BRANCH_LAST: &str = "└─ ";
/// Continuation under a branch that goes on: a bar and two no-break spaces.
pub const BRANCH_PIPE: &str = "│\u{a0}\u{a0}";
/// Continuation under a last branch: three no-break spaces.
pub const BRANCH_BLANK: &str = "\u{a0}\u{a0}\u{a0}";
pub const ICON_DISK: &str = "⛁ ";
pub const ICON_LOOP: &str = "◫ ";
pub const ICON_CRYPT: &str = "⚿ ";
pub const ENCRYPTED_YES: &str = "true";
pub const ENCRYPTED_PARTIAL: &str = "partial";
pub const ENCRYPTED_NO: &str = "false";
pub const STATUS_MOUNTED: &str = "● mounted";
pub const STATUS_UNLOCKED: &str = "● unlocked";
pub const STATUS_LOCKED: &str = "● locked";
pub const INSIDE_SUFFIX: &str = " (inside)";
pub const STAT_LABELS: [&str; 6] = [
    "DISKS",
    "USB",
    "PARTITIONS",
    "ENCRYPTED",
    "UNLOCKED",
    "MOUNTED",
];

// ───────────── refusals ─────────────
pub const REFUSE_NEEDS_ROOT: &str = "needs root — start cryptic-vaults without --no-sudo";
pub const REFUSE_NO_DRIVE: &str = "no drive selected";
/// After the disk's path.
pub const REFUSE_SYSTEM_DISK: &str = " is your system disk — refusing";
pub const REFUSE_READ_ONLY: &str = "drive is read-only";

// ───────────── details panel ─────────────
pub const SMARTCTL: &str = "smartctl";
pub const SMARTCTL_ARGS: [&str; 3] = ["-j", "-H", "-A"];
/// The second try, for USB bridges that need the SCSI-to-ATA translation.
pub const SMARTCTL_SAT_ARGS: [&str; 2] = ["-d", "sat"];
pub const SMARTCTL_MAX_OUTPUT: usize = 1024 * 1024;
/// ATA attributes worth showing: reallocated, end-to-end, uncorrectable, pending, temperature.
pub const SMART_ATTRIBUTE_IDS: [u64; 6] = [5, 187, 197, 198, 231, 233];
pub const CRYPTSETUP: &str = "cryptsetup";
pub const LUKS_DUMP_MAX_OUTPUT: usize = 64 * 1024;
pub const LUKS_DUMP_UNREADABLE: &str = "unreadable";
/// Whole-line starts kept from `cryptsetup luksDump`.
pub const LUKS_DUMP_KEEP_PREFIXES: [&str; 9] = [
    "Version",
    "UUID",
    "Label",
    "Subsystem",
    "Cipher name",
    "Cipher mode",
    "Hash spec",
    "Keyslots",
    "Data segments",
];
pub const LUKS_DUMP_KEYSLOT_PREFIX: &str = "Key Slot ";
pub const LUKS_DUMP_KEYSLOT_ENABLED: &str = ": ENABLED";
pub const LUKS_DUMP_LUKS2_SLOT: &str = ": luks2";
/// Indented lines kept when they start (after the indent) with one of these, followed by a colon.
pub const LUKS_DUMP_KEEP_INDENTED: [&str; 7] = [
    "cipher",
    "sector",
    "PBKDF",
    "Hash",
    "Cipher",
    "Memory",
    "Time cost",
];
pub const SMART_MAC: &str = "not available on macOS";
pub const SMART_UNSUPPORTED: &str = "unsupported by device/bridge";
pub const SMART_MISSING: &str = "smartctl missing — pacman -S smartmontools";
/// Links followed when resolving a sysfs path (the kernel stops at 40 too).
pub const SYMLINK_HOPS_MAX: usize = 40;
pub const DETAILS_KEY_WIDTH: usize = 18;
pub const DETAILS_PARTS_KEY_WIDTH: usize = 14;

/// Whether this process runs inside the Mac container (the wrapper sets the host variable).
pub fn is_mac_host() -> bool {
    std::env::var(ENV_HOST).is_ok_and(|v| v == ENV_HOST_MAC)
}

/// The data dir for a given override and home: the override when set and not empty, else `<home>/.config/cryptic-vaults`.
pub fn data_dir_for(override_dir: Option<OsString>, home: &Path) -> PathBuf {
    match override_dir.filter(|d| !d.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => DATA_DIR_UNDER_HOME
            .iter()
            .fold(home.to_path_buf(), |dir, part| dir.join(part)),
    }
}

/// The one place the app keeps its files: `$CRYPTIC_VAULTS_DATA_DIR`, else the invoking user's `~/.config/cryptic-vaults`.
pub fn data_dir() -> Result<PathBuf, OpError> {
    let override_dir = std::env::var_os(ENV_DATA_DIR);
    if let Some(dir) = override_dir.as_ref().filter(|d| !d.is_empty()) {
        return Ok(PathBuf::from(dir));
    }
    Ok(data_dir_for(None, &user::invoking_user()?.home))
}

// ───────────── hardening (appended by the core-foundations review fixes) ─────────────
/// A writer thread that has not finished this long after its child exited is given up on.
pub const RUNNER_WRITER_GRACE: Duration = Duration::from_secs(2);
/// A deadline longer than this is cut to it, so adding it to `Instant::now()` cannot overflow.
pub const RUNNER_MAX_DEADLINE: Duration = Duration::from_secs(365 * 24 * 60 * 60);
/// Variables a caller may not set: the runner fixes them.
pub const RUNNER_FIXED_ENV_KEYS: [&str; 3] = ["PATH", "LC_ALL", "LANG"];
/// Variables whose names start with these change what the loader runs.
pub const RUNNER_FORBIDDEN_ENV_PREFIXES: [&str; 2] = ["LD_", "DYLD_"];
/// A folder name that is empty or only dots is replaced by the first 8 characters of the uuid, then of the kernel name.
pub const FOLDER_NAME_FALLBACK_CHARS: usize = 8;
/// Last resort when the uuid and the kernel name give no usable folder name either.
pub const FOLDER_NAME_LAST_RESORT: &str = "vault";
/// Shown when the settings folder or a folder above it is a symbolic link.
pub const SETTINGS_SYMLINK_REFUSED: &str = "settings folder is a symbolic link — not saving";

// ───────────── disk operations (appended by the ops and tasks build) ─────────────
/// cryptsetup exit code for a rejected passphrase.
pub const EXIT_WRONG_PASSPHRASE: i32 = 2;
/// Arguments of `cryptsetup luksFormat`, before the optional `--label` and the device.
pub const LUKS_FORMAT_ARGS: [&str; 13] = [
    "luksFormat",
    "--type",
    "luks2",
    "--batch-mode",
    "--key-file=-",
    "--cipher",
    "aes-xts-plain64",
    "--key-size",
    "512",
    "--pbkdf",
    "argon2id",
    "--hash",
    "sha512",
];
/// Arguments of the throwaway plain mapping of a random wipe, before the device and the mapper name.
pub const PLAIN_WIPE_ARGS: [&str; 11] = [
    "open",
    "--type",
    "plain",
    "--cipher",
    "aes-xts-plain64",
    "--key-size",
    "512",
    "--key-file",
    "/dev/urandom",
    "--keyfile-size",
    "64",
];
/// The random wipe's mapper is `<MAPPER_PREFIX>wipe`.
pub const WIPE_MAPPER_SUFFIX: &str = "wipe";
pub const DEV_MAPPER_DIR: &str = "/dev/mapper";
/// Where the kernel tells a partition's number (`<dir>/<kname>/partition`).
pub const SYSFS_CLASS_BLOCK: &str = "/sys/class/block";
pub const SYSFS_PARTITION: &str = "partition";
/// Filesystems that cannot be mounted as they are: a mount asks for something else first.
pub const NOT_MOUNTABLE_FS: [&str; 3] = ["crypto_LUKS", "LVM2_member", "swap"];
/// The kernel of the Mac VM has no exFAT driver, so the FUSE one is asked for.
pub const MAC_EXFAT_MOUNT_TYPE: &str = "exfat-fuse";
/// Where the kernel lists the filesystems it can mount.
pub const PROC_FILESYSTEMS: &str = "/proc/filesystems";
/// The FUSE exFAT mount helper, looked up in the fixed tool folders.
pub const EXFAT_FUSE_HELPER: &str = "mount.exfat-fuse";
/// Shown when the kernel lacks exFAT and no FUSE helper exists.
pub const EXFAT_UNSUPPORTED: &str =
    "this system can't mount exFAT — install exfat-fuse (or a kernel with exFAT support)";
pub const FS_EXFAT: &str = "exfat";
pub const FS_VFAT: &str = "vfat";
pub const FS_BTRFS: &str = "btrfs";
/// FAT labels are upper case and at most this many characters.
pub const VFAT_LABEL_MAX_CHARS: usize = 11;
pub const MOUNT_DIR_MODE: u32 = 0o755;
pub const CONTAINER_FILE_MODE: u32 = 0o600;
/// sfdisk's script: a GPT with one Linux partition spanning the disk.
pub const SFDISK_SCRIPT: &str = "label: gpt\n,,L\n";
/// After a new partition table, how often and how long the disk is asked for its partition.
pub const PARTITION_POLL_TRIES: u32 = 20;
pub const PARTITION_POLL_INTERVAL: Duration = Duration::from_millis(250);
/// A wipe writes in blocks of this size.
pub const WRITE_CHUNK_BYTES: usize = 4 << 20;
/// A quick wipe zeroes this much at the start and at the end of the device.
pub const QUICK_WIPE_BYTES: u64 = 32 << 20;
/// A write reports progress and speed at most this often.
pub const WRITE_REPORT_INTERVAL: Duration = Duration::from_millis(500);
/// Progress fractions of the create tasks.
pub const PROGRESS_FORMATTED: f64 = 0.3;
pub const PROGRESS_CONTAINER_FILLED: f64 = 0.5;
pub const PROGRESS_ENCRYPTED: f64 = 0.6;
pub const PROGRESS_FS_MADE: f64 = 0.9;
/// Where the random bytes of a container fill come from.
pub const URANDOM: &str = "/dev/urandom";

// ───────────── Mac container side (the wrapper is the counterpart) ─────────────
/// The tip page is only opened with a query (the page picks the payment kind; `app=` names the app). The Mac
/// wrapper's allow-list is `LINKS` with this prefix in place of `TIP_PAGE`.
pub const TIP_PREFIX: &str = "https://nockesocks.github.io/tip/?";
/// The folder shared with the wrapper: `shares/<name>` holds a mount's path, `requests/<ns>.json` a request.
pub const MAC_CTL_DIR: &str = "/ctl";
pub const MAC_SHARES_SUBDIR: &str = "shares";
pub const MAC_REQUESTS_SUBDIR: &str = "requests";
/// The drive list the wrapper pushes into the container.
pub const MAC_DRIVES_FILE: &str = "/run/cryptic-vaults/drives.json";
pub const SMB_SHARES_CONF: &str = "/etc/samba/shares.conf";
/// Request and share files are read by the wrapper, which is not the same user.
pub const MAC_FILE_MODE: u32 = 0o644;
pub const SMBCONTROL: &str = "smbcontrol";
pub const SMBSTATUS: &str = "smbstatus";
/// `unshare` waits for the Mac to let go: this many polls, this far apart (20 s).
pub const UNSHARE_POLLS: u32 = 80;
pub const UNSHARE_POLL_INTERVAL: Duration = Duration::from_millis(250);
/// The most text one clip request carries (the wrapper's own limit).
pub const CLIP_MAX_BYTES: usize = 1 << 20;
pub const MAC_MOUNT_PREFIX: &str = "/media/";
pub const WHERE_VM: &str = "cryptic-vaults";
pub const WHERE_MAC: &str = "mac";
pub const OP_AUTO: &str = "auto";
pub const OP_LOAD: &str = "load";
pub const OP_RELEASE: &str = "release";
pub const OP_URL: &str = "url";
pub const OP_CLIP: &str = "clip";
pub const OP_FINDER: &str = "finder";
pub const OP_TERMINAL: &str = "terminal";
pub const OP_COPY: &str = "copy";
/// What `open_url` hands the browser when it runs as another user.
pub const SESSION_ENV_KEYS: [&str; 4] = [
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XDG_RUNTIME_DIR",
    "DBUS_SESSION_BUS_ADDRESS",
];
/// The Drives list is re-read this often while it is open, and this often otherwise (for error toasts).
pub const MAC_POLL_FAST: Duration = Duration::from_secs(1);
pub const MAC_POLL_SLOW: Duration = Duration::from_secs(2);
/// An error the wrapper reports stays on screen this long.
pub const MAC_ERROR_TOAST: Duration = Duration::from_secs(60);
/// Where the Mac shows a mount: `<display folder>/<name>` (`CRYPTIC_VAULTS_MAC_FOLDER`, else this).
pub const ENV_MAC_FOLDER: &str = "CRYPTIC_VAULTS_MAC_FOLDER";
pub const DEFAULT_MAC_FOLDER: &str = "~/cryptic-vaults";

#[cfg(test)]
mod tests {
    use super::*;

    mod data_dir_for {
        use super::*;

        #[test]
        fn override_set_returns_override() {
            // Arrange
            let over = Some(OsString::from("/tmp/x"));
            // Act
            let dir = data_dir_for(over, Path::new("/home/ann"));
            // Assert
            assert_eq!(dir, PathBuf::from("/tmp/x"));
        }

        #[test]
        fn override_missing_returns_home_config() {
            // Arrange
            let home = Path::new("/home/ann");
            // Act
            let dir = data_dir_for(None, home);
            // Assert
            assert_eq!(dir, PathBuf::from("/home/ann/.config/cryptic-vaults"));
        }

        #[test]
        fn override_empty_returns_home_config() {
            // Arrange
            let over = Some(OsString::new());
            // Act
            let dir = data_dir_for(over, Path::new("/home/ann"));
            // Assert
            assert_eq!(dir, PathBuf::from("/home/ann/.config/cryptic-vaults"));
        }
    }

    mod tables {
        use super::*;

        #[test]
        fn every_labeler_names_device_and_label() {
            // Arrange
            let labelers = &LABELERS;
            // Act
            let all_ok = labelers
                .iter()
                .all(|l| l.argv.contains(&"{dev}") && l.argv.contains(&"{label}"));
            // Assert
            assert!(all_ok);
        }

        #[test]
        fn links_hold_the_four_app_links() {
            // Arrange
            let links = LINKS;
            // Act
            let has_all = [RELEASES, ANDROID, DEV_GITHUB, TIP_PAGE]
                .iter()
                .all(|l| links.contains(l));
            // Assert
            assert!(has_all);
        }
    }
}
