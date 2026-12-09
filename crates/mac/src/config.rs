//! Every constant and path of the Mac wrapper. Nothing is hard-coded elsewhere in this crate.

use std::path::{Path, PathBuf};
use std::time::Duration;

// ── the VM and the container ──
pub const PROFILE: &str = "cryptic-vaults";
pub const CONTAINER: &str = "cryptic-vaults";
/// The user the TUI runs as inside the container (it is `SUDO_USER` there, so the app finds its config folder).
pub const CONTAINER_USER: &str = "cryptic-vaults";
pub const CONTAINER_BINARY: &str = "/app/cryptic-vaults";
pub const COLIMA_START_ARGS: [&str; 9] = [
    "--vm-type",
    "qemu",
    "--cpus",
    "2",
    "--memory",
    "4",
    "--disk",
    "10",
    "--activate=false",
];
/// The compose file, relative to the folder that holds this program (the install layout puts `docker/` beside it).
pub const COMPOSE_FILE: [&str; 2] = ["docker", "compose.yml"];

// ── Samba share-back ──
pub const SMB_USER: &str = "cryptic-vaults";
pub const SMB_ADDRESS: &str = "127.0.0.1:4450";
/// Bytes of randomness in the per-session SMB password (text form is url-safe base64, 32 characters).
pub const SMB_PASSWORD_BYTES: usize = 24;
pub const SMB_RANDOM_SOURCE: &str = "/dev/urandom";

// ── environment ──
pub const ENV_PATH_OVERRIDE: &str = "CRYPTIC_VAULTS_PATH";
pub const ENV_TERMINAL_APP: &str = "__CFBundleIdentifier";
/// Kept across the sudo re-exec (the PATH travels as `CRYPTIC_VAULTS_PATH`).
pub const SUDO_KEEP_ENV: [&str; 4] = ["TERM", "COLORTERM", "LANG", ENV_TERMINAL_APP];
/// PATH of the programs run on the user's terminal; the user's own PATH reaches them through `env` in their argv.
pub const INTERACTIVE_PATH: &str = "/usr/sbin:/usr/bin:/sbin:/bin";
pub const DEFAULT_USER_PATH: &str = "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin";
pub const DEFAULT_TERM: &str = "xterm-256color";
pub const DEFAULT_COLORTERM: &str = "truecolor";
pub const DEFAULT_TERMINAL_APP: &str = "com.apple.Terminal";
pub const ENV_CONFIG_DIR: &str = "CRYPTIC_VAULTS_CONFIG";
pub const ENV_SMB_PASSWORD: &str = "CRYPTIC_VAULTS_SMB_PW";
pub const ENV_SMB_ROOT: &str = "CRYPTIC_VAULTS_SMB_ROOT";
pub const ENV_MAC_FOLDER: &str = "CRYPTIC_VAULTS_MAC_FOLDER";

// ── fixed tools (absolute paths: argv0 is never looked up in the user's PATH) ──
pub const SUDO: &str = "/usr/bin/sudo";
pub const ENV_TOOL: &str = "/usr/bin/env";
pub const MKDIR: &str = "/bin/mkdir";
pub const RMDIR: &str = "/bin/rmdir";
pub const DISKUTIL: &str = "/usr/sbin/diskutil";
pub const SCUTIL: &str = "/usr/sbin/scutil";
pub const IOREG: &str = "/usr/sbin/ioreg";
pub const PS: &str = "/bin/ps";
pub const LSOF: &str = "/usr/sbin/lsof";
pub const OPEN: &str = "/usr/bin/open";
pub const PBCOPY: &str = "/usr/bin/pbcopy";
pub const MOUNT_SMBFS: &str = "/sbin/mount_smbfs";
pub const UMOUNT: &str = "/sbin/umount";
pub const STTY: &str = "/bin/stty";
pub const DATE: &str = "/bin/date";
/// Looked up on the user's PATH by `env` (Homebrew installs them).
pub const COLIMA: &str = "colima";
pub const DOCKER: &str = "docker";

// ── files ──
pub const USER_CONFIG_UNDER_HOME: [&str; 3] = [".config", "cryptic-vaults", "tui"];
pub const MAC_JSON: &str = "mac.json";
pub const MAC_JSON_FOLDER_KEY: &str = "mount_folder";
pub const DEFAULT_MOUNT_FOLDER: &str = "cryptic-vaults";
pub const PREFS_FILE: &str = "drives.json";
pub const LOG_FILE: &str = "cryptic-vaults-mac.log";
pub const CTL_DIR: &str = "ctl";
pub const SHARES_DIR: &str = "shares";
pub const REQUESTS_DIR: &str = "requests";
pub const REQUEST_EXT: &str = "json";
pub const COLIMA_DIR_UNDER_HOME: &str = ".colima";
pub const DOCKER_SOCKET: &str = "docker.sock";
pub const LIMA_DIR: &str = "_lima";
pub const QMP_SOCKET: &str = "qmp.sock";
/// The first internal disk: opened read-only (nothing is read) to ask macOS whether Full Disk Access is granted.
pub const FDA_PROBE_DEVICE: &str = "/dev/rdisk0";
pub const RAW_DEVICE_PREFIX: &str = "/dev/r";
/// Mode of the files the root wrapper writes into the user's config folder.
pub const FILE_MODE: u32 = 0o644;
/// A request file larger than this is not read (a request is a few hundred bytes; the clipboard text is capped below).
/// The most a request file may hold: the longest clipboard text at 4 bytes a character, plus room for the JSON
/// around it.
pub const REQUEST_MAX_BYTES: u64 = (CLIP_MAX_CHARS as u64) * 4 + REQUEST_SLACK_BYTES;
pub const REQUEST_SLACK_BYTES: u64 = 64 << 10;

// ── drive names and QEMU ──
pub const HOT_PLUG_NODE_PREFIX: &str = "c_";
pub const SCSI_BUS: &str = "scsi0.0";
pub const SCSI_DRIVER: &str = "scsi-hd";
pub const DEFAULT_DRIVE_NAME: &str = "USB drive";
pub const DEFAULT_QEMU_VENDOR: &str = "USB";
pub const QEMU_VENDOR_MAX_CHARS: usize = 8;
pub const QEMU_PRODUCT_MAX_CHARS: usize = 16;
pub const DEFAULT_BLOCK_SIZE: u64 = 512;
/// Solid-state, so the drive details in the TUI don't say HDD.
pub const QEMU_ROTATION_RATE: u64 = 1;
pub const DRIVE_ID_MAX_CHARS: usize = 36;
/// Drive id of a stick without a serial number: this prefix plus the first hex digits of a hash of name and size.
pub const DRIVE_ID_FALLBACK_PREFIX: &str = "x";
pub const DRIVE_ID_FALLBACK_HEX_CHARS: usize = 16;
pub const IOREG_ARGS: [&str; 6] = ["-r", "-c", "IOUSBHostDevice", "-l", "-w0", "-a"];
/// Deepest nesting of the ioreg tree that is searched (the real tree is a few dozen levels).
pub const IOREG_MAX_DEPTH: usize = 200;

// ── the QMP monitor ──
/// The longest QMP answer line that is read.
pub const QMP_MAX_LINE_BYTES: u64 = 4 << 20;
pub const QMP_TIMEOUT: Duration = Duration::from_secs(10);
pub const UNPLUG_POLLS: u32 = 50;
pub const UNPLUG_POLL_INTERVAL: Duration = Duration::from_millis(100);

// ── the bridge loop ──
pub const LOOP_INTERVAL: Duration = Duration::from_millis(250);
pub const SCAN_INTERVAL: Duration = Duration::from_secs(2);
pub const BRIDGE_JOIN_TIMEOUT: Duration = Duration::from_secs(5);
/// Characters the TUI may put on the clipboard in one request.
pub const CLIP_MAX_CHARS: usize = 1 << 20;

// ── inside the container (the protocol with the TUI's side) ──
/// Writes the drive list the TUI polls, atomically.
pub const PUSH_STATE_SCRIPT: &str = "mkdir -p /run/cryptic-vaults && cat > /run/cryptic-vaults/drives.new && mv /run/cryptic-vaults/drives.new /run/cryptic-vaults/drives.json";
/// Only matters if the TUI died: a mapper left open outlives the container in the VM's kernel.
pub const CLOSE_ALL_SCRIPT: &str = "for m in /media/*; do mountpoint -q \"$m\" && umount \"$m\"; done; for d in /dev/mapper/cryptic-vaults_*; do [ -e \"$d\" ] && cryptsetup close \"${d##*/}\"; done; true";
pub const WHERE_VM: &str = "cryptic-vaults";
pub const WHERE_MAC: &str = "mac";

// ── what the TUI may ask the Mac to open ──
// Core's config holds the same list (`LINKS`); the work set that unifies the two replaces this one.
pub const URL_RELEASES: &str = "https://github.com/nockesocks/cryptic-vaults/releases/latest";
pub const URL_DEV_GITHUB: &str = "https://github.com/nockesocks?tab=repositories&q=cryptic";
pub const URL_ANDROID: &str = "https://github.com/nockesocks/cryptic-vaults-android";
/// The tip page is only opened with a query (the page picks the payment kind; `app=` names the app).
pub const URL_TIP_PREFIX: &str = "https://nockesocks.github.io/tip/?";
pub const ALLOWED_URL_PREFIXES: [&str; 4] =
    [URL_RELEASES, URL_DEV_GITHUB, URL_ANDROID, URL_TIP_PREFIX];

// ── deadlines (the Python wrapper had none; every captured command gets one) ──
pub const DEFAULT_DEADLINE: Duration = Duration::from_secs(60);
pub const SCAN_DEADLINE: Duration = Duration::from_secs(30);
pub const DISKUTIL_DEADLINE: Duration = Duration::from_secs(60);
/// How long the VM gets to look up the registry's name before the build gives up.
pub const DNS_CHECK_DEADLINE: Duration = Duration::from_secs(15);
/// The name the image build must resolve inside the VM.
pub const DNS_CHECK_HOST: &str = "registry-1.docker.io";
pub const SCUTIL_DEADLINE: Duration = Duration::from_secs(10);

/// The explanation when the VM can't resolve names; `resolver` is the Mac's first DNS server, if known.
pub fn msg_vm_dns(resolver: Option<&str>) -> String {
    let mut m = String::from(
        "The Cryptic Vaults VM can't look up names, so the image can't be built. This usually means a VPN or DNS filter on this Mac blocks the VM's DNS.\n",
    );
    if let Some(ip) = resolver {
        m.push_str(&format!("Your Mac uses {ip} for DNS. "));
        if ip.starts_with("127.") {
            m.push_str("It is a 127.x address, which the VM can't reach: use your VPN's DNS server instead.");
        }
        m.push('\n');
    }
    m.push_str(&format!(
        "Fix: colima stop -p {PROFILE} && colima start -p {PROFILE} --dns <a DNS server the VM can reach>, then run the installer again."
    ));
    m
}

pub const COLIMA_STOP_DEADLINE: Duration = Duration::from_secs(300);
pub const DOCKER_EXEC_DEADLINE: Duration = Duration::from_secs(60);
pub const COMPOSE_DOWN_DEADLINE: Duration = Duration::from_secs(120);
pub const MAX_OUTPUT: usize = 2000;
/// A diskutil or ioreg answer is a property list that can be large (ioreg lists the whole USB tree).
pub const PLIST_MAX_OUTPUT: usize = 16 << 20;
/// Parents of this program followed when looking for the apps that need Full Disk Access.
pub const ANCESTOR_MAX_DEPTH: usize = 64;
/// Install paths of programs macOS itself ships: never named as needing Full Disk Access.
pub const SYSTEM_PROGRAM_PREFIXES: [&str; 4] = ["/usr/", "/bin/", "/sbin/", "/System/"];

// ── messages ──
pub const TERM_RESET: &str =
    "\x1b[?1000l\x1b[?1003l\x1b[?1015l\x1b[?1006l\x1b[?1004l\x1b[?2004l\x1b[?1049l\x1b[?25h";
pub const SAY_PREFIX: &str = "\x1b[1;35m::\x1b[0m ";
pub const MSG_START_VM: &str = "starting the Cryptic Vaults VM";
pub const MSG_BUILD_VM: &str =
    "building the Cryptic Vaults image in its VM; this doesn't start the app";
pub const MSG_IMAGE_BUILT: &str = "image built; stopping the VM";
pub const MSG_ROOT_SHARE: &str =
    "root share on: anything running as you can read and change every file on a mounted drive";
pub const MSG_CLOSING: &str = "closing up";
pub const MSG_DONE: &str = "done";
pub const MSG_UNKNOWN_OPTION: &str = "cryptic-vaults: unknown option; see cryptic-vaults --help";
pub const MSG_NOT_ROOT: &str = "run Cryptic Vaults as yourself, not as root";
pub const MSG_FDA_WARNING: &str = "Drives won't show up until this is fixed.";
pub const MSG_CONTINUE_PROMPT: &str = "Continue anyway? [y/N] ";
pub const FDA_NO_APPS: &str = "your terminal and any multiplexer in it";

/// Where everything lives for one user. Built once from the user's home.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    pub home: PathBuf,
    pub config: PathBuf,
    pub ctl: PathBuf,
    pub shares: PathBuf,
    pub requests: PathBuf,
    pub mac_json: PathBuf,
    pub prefs: PathBuf,
    pub log: PathBuf,
    pub docker_socket: PathBuf,
    pub qmp_socket: PathBuf,
    pub compose_file: PathBuf,
}

impl Paths {
    pub fn new(home: &Path, app_dir: &Path) -> Self {
        let config: PathBuf = USER_CONFIG_UNDER_HOME
            .iter()
            .fold(home.to_path_buf(), |p, part| p.join(part));
        let ctl = config.join(CTL_DIR);
        let colima = home.join(COLIMA_DIR_UNDER_HOME);
        Paths {
            home: home.to_path_buf(),
            shares: ctl.join(SHARES_DIR),
            requests: ctl.join(REQUESTS_DIR),
            mac_json: config.join(MAC_JSON),
            prefs: config.join(PREFS_FILE),
            log: config.join(LOG_FILE),
            docker_socket: colima.join(PROFILE).join(DOCKER_SOCKET),
            qmp_socket: colima
                .join(LIMA_DIR)
                .join(format!("colima-{PROFILE}"))
                .join(QMP_SOCKET),
            compose_file: COMPOSE_FILE
                .iter()
                .fold(app_dir.to_path_buf(), |p, part| p.join(part)),
            config,
            ctl,
        }
    }
}

/// The message when a folder the wrapper must work in is not safe to use as root.
pub fn msg_unsafe_folder(dir: &Path, reason: &str) -> String {
    format!(
        "cryptic-vaults: {} is not safe to use ({reason}); remove or fix it, then run again",
        dir.display()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    mod paths {
        use super::*;

        #[test]
        fn new_builds_every_path_from_home_and_app_dir() {
            // Arrange / Act
            let p = Paths::new(Path::new("/Users/ann"), Path::new("/opt/cv"));
            // Assert
            assert_eq!(p.config, Path::new("/Users/ann/.config/cryptic-vaults/tui"));
            assert_eq!(
                p.requests,
                Path::new("/Users/ann/.config/cryptic-vaults/tui/ctl/requests")
            );
            assert_eq!(
                p.shares,
                Path::new("/Users/ann/.config/cryptic-vaults/tui/ctl/shares")
            );
            assert_eq!(
                p.docker_socket,
                Path::new("/Users/ann/.colima/cryptic-vaults/docker.sock")
            );
            assert_eq!(
                p.qmp_socket,
                Path::new("/Users/ann/.colima/_lima/colima-cryptic-vaults/qmp.sock")
            );
            assert_eq!(p.compose_file, Path::new("/opt/cv/docker/compose.yml"));
            assert_eq!(
                p.log,
                Path::new("/Users/ann/.config/cryptic-vaults/tui/cryptic-vaults-mac.log")
            );
        }
    }

    mod allowed_url_prefixes {
        use super::*;

        #[test]
        fn hold_the_four_app_urls() {
            // Arrange / Act / Assert
            assert_eq!(ALLOWED_URL_PREFIXES.len(), 4);
            assert!(ALLOWED_URL_PREFIXES
                .iter()
                .all(|u| u.starts_with("https://")));
        }
    }
}
