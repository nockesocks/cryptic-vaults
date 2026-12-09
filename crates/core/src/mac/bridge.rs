//! Talking to the Mac wrapper (inventory 5.2): the drive list it pushes, the requests sent to it, and the shares
//! that make a mount visible on the Mac. Every path is in `config`, every file goes through `Sys`, every process
//! through the `Runner`.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::config;
use crate::ctx::Ctx;
use crate::details::scsi_serial;
use crate::device::Dev;
use crate::error::OpError;
use crate::ops::{base_name, Clock, MacHooks, SystemClock};
use crate::runner::Cmd;
use crate::sys::Sys;

/// Where a drive is right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Where {
    /// Plugged into the VM: it is Cryptic Vaults'.
    Vm,
    /// Left to macOS.
    Mac,
}

/// One external drive plugged into the Mac, as the wrapper reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacDrive {
    /// The drive's SCSI serial inside the VM.
    pub id: String,
    pub name: String,
    pub size: u64,
    pub auto: bool,
    pub location: Where,
    /// Why the wrapper could not hand the drive over (macOS denied access), if it could not.
    pub error: Option<String>,
}

/// The drive list the wrapper pushed. Any problem with the text gives an empty list; an entry without an id or
/// a name is skipped.
pub fn parse_drives(text: &str) -> Vec<MacDrive> {
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(text) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|m| {
            let text = |key: &str| m.get(key).and_then(Value::as_str).map(str::to_string);
            Some(MacDrive {
                id: text("id").filter(|id| !id.is_empty())?,
                name: text("name")?,
                size: m.get("size").and_then(Value::as_u64).unwrap_or(0),
                auto: m.get("auto").and_then(Value::as_bool).unwrap_or(false),
                location: if text("where").as_deref() == Some(config::WHERE_VM) {
                    Where::Vm
                } else {
                    Where::Mac
                },
                error: text("error").filter(|e| !e.is_empty()),
            })
        })
        .collect()
}

/// The value of a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestValue {
    Bool(bool),
    Text(String),
}

/// Where the shared files live (tests point them at a temporary folder).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacPaths {
    pub ctl: PathBuf,
    pub drives: PathBuf,
    pub shares_conf: PathBuf,
}

impl Default for MacPaths {
    fn default() -> Self {
        MacPaths {
            ctl: PathBuf::from(config::MAC_CTL_DIR),
            drives: PathBuf::from(config::MAC_DRIVES_FILE),
            shares_conf: PathBuf::from(config::SMB_SHARES_CONF),
        }
    }
}

impl MacPaths {
    pub fn shares_dir(&self) -> PathBuf {
        self.ctl.join(config::MAC_SHARES_SUBDIR)
    }

    pub fn requests_dir(&self) -> PathBuf {
        self.ctl.join(config::MAC_REQUESTS_SUBDIR)
    }
}

/// A request file name that is new and sorts after every earlier one, even within one clock tick.
fn next_request_stamp() -> u64 {
    static LAST: Mutex<u64> = Mutex::new(0);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    *last = now.max(last.saturating_add(1));
    *last
}

/// What the container reads from and sends to the wrapper.
#[derive(Clone)]
pub struct Bridge {
    sys: Arc<dyn Sys>,
    paths: MacPaths,
}

impl Bridge {
    pub fn new(sys: Arc<dyn Sys>, paths: MacPaths) -> Self {
        Bridge { sys, paths }
    }

    pub fn paths(&self) -> &MacPaths {
        &self.paths
    }

    /// The external drives plugged into the Mac now; an unreadable or broken file is an empty list.
    pub fn drives(&self) -> Vec<MacDrive> {
        self.sys
            .read_to_string(&self.paths.drives)
            .map(|t| parse_drives(&t))
            .unwrap_or_default()
    }

    /// Asks the wrapper to do something. The file appears whole or not at all: the wrapper reads `*.json` only.
    pub fn request(&self, op: &str, id: &str, value: Option<RequestValue>) -> Result<(), OpError> {
        let value = match value {
            None => Value::Null,
            Some(RequestValue::Bool(b)) => Value::Bool(b),
            Some(RequestValue::Text(t)) => Value::String(t),
        };
        let body = json!({"op": op, "id": id, "value": value}).to_string();
        let failed = |e: std::io::Error| {
            OpError::with_detail("could not send the request to the Mac", e.to_string())
        };
        let dir = self.paths.requests_dir();
        self.sys.mkdir_p(&dir, 0o755).map_err(failed)?;
        let file = dir.join(format!("{}.json", next_request_stamp()));
        self.sys
            .write_atomic(&file, body.as_bytes(), config::MAC_FILE_MODE)
            .map_err(failed)
    }

    /// Puts text on the Mac's clipboard (pbcopy in the wrapper); more than the wrapper accepts is cut.
    pub fn clip(&self, text: &str) -> Result<(), OpError> {
        let mut end = text.len().min(config::CLIP_MAX_BYTES);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        self.request(
            config::OP_CLIP,
            "",
            Some(RequestValue::Text(text[..end].to_string())),
        )
    }
}

/// Whether anything on this disk is unlocked or mounted.
pub fn busy(disk: &Dev) -> bool {
    !disk.all_mounts().is_empty() || disk.walk().iter().any(|d| d.dev_type == config::DEV_CRYPT)
}

/// The Mac drive this disk is: the wrapper sets each drive's SCSI serial to its id.
pub fn mac_drive(drives: &[MacDrive], sys: &dyn Sys, dev: &Dev) -> Option<MacDrive> {
    let serial = scsi_serial(sys, dev);
    if serial.is_empty() {
        return None;
    }
    drives.iter().find(|m| m.id == serial).cloned()
}

/// The share name of the disk's first mount under `/media`: the Mac shows it at `<mount folder>/<name>`.
pub fn mac_share(dev: &Dev) -> Option<String> {
    let disk = dev.disk();
    std::iter::once(&disk.info)
        .chain(disk.parts.iter().map(|(_, p)| p))
        .flat_map(|d| d.mounts.iter())
        .find(|m| m.starts_with(config::MAC_MOUNT_PREFIX))
        .map(|m| base_name(m))
}

/// What the details panel's Mac rows need to know about one disk.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MacFacts {
    /// Set when the disk is a drive from the Mac (shows the Auto-load and Release row).
    pub drive: Option<MacDrive>,
    /// Set when the disk has a mount under `/media` (shows the Finder, Terminal and Copy path row).
    pub share: Option<String>,
}

pub fn facts(drives: &[MacDrive], sys: &dyn Sys, dev: &Dev) -> MacFacts {
    MacFacts {
        drive: mac_drive(drives, sys, dev),
        share: mac_share(dev),
    }
}

// ───────────── Samba shares ─────────────

fn io_error(what: &str, e: std::io::Error) -> OpError {
    OpError::with_detail(what, e.to_string())
}

/// Rewrites the Samba share list from the files in `shares/` and tells smbd to reload it.
fn smb_reload(ctx: &Ctx, paths: &MacPaths) -> Result<(), OpError> {
    let pattern = format!("{}/*", paths.shares_dir().display());
    let mut text = String::new();
    for file in ctx.sys.glob(&pattern) {
        let name = file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let target = ctx.sys.read_to_string(&file).unwrap_or_default();
        text.push_str(&format!("[{name}]\n  path = {}\n", target.trim()));
    }
    ctx.sys
        .write_atomic(&paths.shares_conf, text.as_bytes(), config::MAC_FILE_MODE)
        .map_err(|e| io_error("could not update the Samba share list", e))?;
    // Its answer is not checked: a missing smbd shows as the Mac not seeing the share.
    let _ = ctx
        .runner
        .run(Cmd::new(&[config::SMBCONTROL, "smbd", "reload-config"]).check(false));
    Ok(())
}

/// Whether smbd lists a connection to the share `name` (a line of `smbstatus -S` whose first word is the name).
fn smb_in_use(ctx: &Ctx, name: &str) -> bool {
    ctx.runner
        .run(Cmd::new(&[config::SMBSTATUS, "-S"]).check(false))
        .is_ok_and(|out| {
            out.stdout
                .lines()
                .any(|line| line.split_whitespace().next() == Some(name))
        })
}

/// Shares each mount with the Mac and takes the share away again before the unmount.
pub struct MacShares {
    paths: MacPaths,
    clock: Arc<dyn Clock>,
}

impl MacShares {
    pub fn new(paths: MacPaths) -> Self {
        MacShares {
            paths,
            clock: Arc::new(SystemClock),
        }
    }

    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    fn share_file(&self, name: &str) -> PathBuf {
        self.paths.shares_dir().join(name)
    }
}

/// A share name is one folder name: never empty, never a path.
fn valid_share_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains('/') && !name.starts_with('.')
}

impl MacHooks for MacShares {
    fn share(&self, ctx: &Ctx, name: &str, path: &str) -> Result<(), OpError> {
        if !valid_share_name(name) {
            return Err(OpError::new(format!(
                "{name:?} can't be shared with the Mac"
            )));
        }
        ctx.sys
            .mkdir_p(&self.paths.shares_dir(), 0o755)
            .map_err(|e| io_error("could not share the drive with the Mac", e))?;
        // The temp file goes beside `shares`, not in it: the wrapper lists that folder.
        ctx.sys
            .write_atomic_via(
                &self.paths.ctl,
                &self.share_file(name),
                path.as_bytes(),
                config::MAC_FILE_MODE,
            )
            .map_err(|e| io_error("could not share the drive with the Mac", e))?;
        smb_reload(ctx, &self.paths)?;
        ctx.ok(&format!("shared to the Mac as {name}"));
        Ok(())
    }

    fn unshare(&self, ctx: &Ctx, name: &str, path: &str) -> Result<(), OpError> {
        let share = self.share_file(name);
        if !valid_share_name(name) || !ctx.sys.path_exists(&share) {
            return Ok(());
        }
        ctx.sys
            .remove_file(&share)
            .map_err(|e| io_error("could not release the drive from the Mac", e))?;
        // The wrapper unmounts it on the Mac, which ends the Mac's connection to the share.
        let mut let_go = false;
        for _ in 0..config::UNSHARE_POLLS {
            if !smb_in_use(ctx, name) {
                let_go = true;
                break;
            }
            self.clock.sleep(config::UNSHARE_POLL_INTERVAL);
        }
        if !let_go {
            ctx.sys
                .write_atomic_via(
                    &self.paths.ctl,
                    &share,
                    path.as_bytes(),
                    config::MAC_FILE_MODE,
                )
                .map_err(|e| io_error("could not put the share back", e))?;
            return Err(OpError::new(format!(
                "the Mac still has {name} open — close its files and try again"
            )));
        }
        let _ = ctx
            .runner
            .run(Cmd::new(&[config::SMBCONTROL, "smbd", "close-share", name]).check(false));
        smb_reload(ctx, &self.paths)?;
        ctx.info(&format!("Mac let go of {name}"));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::parse_devices;
    use crate::ops::testkit::{lsblk, node, FakeClock, Rig};
    use crate::runner::{FakeRunner, Output};
    use crate::sys::fake::SysOp;
    use crate::sys::FakeSys;
    use std::path::Path;
    use std::time::Duration;

    const DRIVES: &str = r#"[
        {"id":"AA11","name":"SanDisk Ultra","size":68719476736,"auto":true,"where":"cryptic-vaults","error":null},
        {"id":"BB22","name":"Kingston","size":34359738368,"auto":false,"where":"mac","error":"macOS denied access"}
    ]"#;

    fn bridge(sys: &FakeSys) -> Bridge {
        Bridge::new(Arc::new(sys.clone()), MacPaths::default())
    }

    fn disk(extra: &str) -> Dev {
        let json = lsblk(&node("sdb", "disk", extra)).stdout;
        parse_devices(&json, false).unwrap_or_default().remove(0)
    }

    mod parse_drives {
        use super::*;

        #[test]
        fn reads_every_field() {
            // Arrange / Act
            let drives = parse_drives(DRIVES);
            // Assert
            assert_eq!(drives.len(), 2);
            assert_eq!(
                (drives[0].location, drives[0].auto, drives[0].error.clone()),
                (Where::Vm, true, None)
            );
            assert_eq!(
                (
                    drives[1].id.as_str(),
                    drives[1].location,
                    drives[1].error.as_deref()
                ),
                ("BB22", Where::Mac, Some("macOS denied access"))
            );
        }

        #[test]
        fn broken_text_is_an_empty_list() {
            // Arrange / Act / Assert
            assert!(parse_drives("not json").is_empty() && parse_drives("{}").is_empty());
        }

        #[test]
        fn an_entry_without_an_id_is_skipped() {
            // Arrange
            let text = r#"[{"name":"x"},{"id":"","name":"y"},{"id":"K","name":"z","size":1}]"#;
            // Act
            let drives = parse_drives(text);
            // Assert
            assert_eq!(
                drives.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(),
                ["K"]
            );
        }
    }

    mod drives {
        use super::*;

        #[test]
        fn missing_file_is_an_empty_list() {
            // Arrange / Act / Assert
            assert!(bridge(&FakeSys::new()).drives().is_empty());
        }

        #[test]
        fn reads_the_pushed_file() {
            // Arrange
            let sys = FakeSys::new().with_file("/run/cryptic-vaults/drives.json", DRIVES);
            // Act / Assert
            assert_eq!(bridge(&sys).drives().len(), 2);
        }
    }

    mod request {
        use super::*;

        fn body(sys: &FakeSys, n: usize) -> Value {
            let files = sys.glob("/ctl/requests/*");
            let text = sys.read_to_string(&files[n]).unwrap_or_default();
            serde_json::from_str(&text).unwrap_or(Value::Null)
        }

        #[test]
        fn writes_one_whole_json_file_per_request_in_order() {
            // Arrange
            let sys = FakeSys::new();
            let b = bridge(&sys);
            // Act
            let first = b.request("load", "BB22", None);
            let second = b.request("auto", "AA11", Some(RequestValue::Bool(false)));
            // Assert
            assert!(first.is_ok() && second.is_ok());
            assert_eq!(body(&sys, 0), json!({"op":"load","id":"BB22","value":null}));
            assert_eq!(
                body(&sys, 1),
                json!({"op":"auto","id":"AA11","value":false})
            );
            let atomic = sys
                .ops()
                .iter()
                .filter(|o| matches!(o, SysOp::WriteAtomic(p, 0o644) if p.extension().is_some_and(|e| e == "json")))
                .count();
            assert_eq!(atomic, 2);
        }

        #[test]
        fn failure_is_an_error_with_the_os_reason_in_the_detail() {
            // Arrange
            let sys = FakeSys::new().failing("write_atomic", std::io::ErrorKind::PermissionDenied);
            // Act
            let r = bridge(&sys).request("load", "x", None);
            // Assert
            assert_eq!(
                r.as_ref().err().map(|e| e.user.as_str()),
                Some("could not send the request to the Mac")
            );
        }

        #[test]
        fn clip_is_cut_at_the_limit_on_a_character_boundary() {
            // Arrange
            let sys = FakeSys::new();
            let text = "é".repeat(config::CLIP_MAX_BYTES);
            // Act
            let r = bridge(&sys).clip(&text);
            // Assert
            let sent = body(&sys, 0)["value"].as_str().map_or(0, str::len);
            assert!(r.is_ok());
            assert_eq!(sent, config::CLIP_MAX_BYTES);
            assert_eq!(body(&sys, 0)["op"], "clip");
        }
    }

    mod busy {
        use super::*;

        #[test]
        fn a_mounted_partition_is_busy() {
            // Arrange
            let part = node("sdb1", "part", r#""mountpoints":["/media/x"]"#);
            let d = disk(&format!(r#""children":[{part}]"#));
            // Act / Assert
            assert!(busy(&d));
        }

        #[test]
        fn an_open_mapper_is_busy_without_a_mount() {
            // Arrange
            let crypt = node("cryptic-vaults_sdb1", "crypt", "");
            let part = node("sdb1", "part", &format!(r#""children":[{crypt}]"#));
            let d = disk(&format!(r#""children":[{part}]"#));
            // Act / Assert
            assert!(busy(&d));
        }

        #[test]
        fn a_plain_disk_is_not_busy() {
            // Arrange / Act / Assert
            assert!(!busy(&disk("")));
        }
    }

    mod mac_drive {
        use super::*;

        #[test]
        fn matches_by_the_binary_scsi_serial() {
            // Arrange
            let d = disk("");
            let sys = FakeSys::new().with_bytes(
                "/sys/block/sdb/device/vpd_pg80",
                &[0, 0x80, 0, 4, b'A', b'A', b'1', b'1'],
            );
            let drives = parse_drives(DRIVES);
            // Act
            let found = mac_drive(&drives, &sys, &d);
            // Assert
            assert_eq!(found.map(|m| m.id), Some("AA11".to_string()));
        }

        #[test]
        fn no_serial_matches_nothing() {
            // Arrange
            let drives = parse_drives(DRIVES);
            // Act / Assert
            assert_eq!(mac_drive(&drives, &FakeSys::new(), &disk("")), None);
        }
    }

    mod mac_share {
        use super::*;

        #[test]
        fn is_the_folder_name_of_the_first_media_mount() {
            // Arrange
            let a = node("sdb1", "part", r#""mountpoints":["/boot/x"]"#);
            let b = node("sdb2", "part", r#""mountpoints":["/media/CTEST"]"#);
            let d = disk(&format!(r#""children":[{a},{b}]"#));
            // Act / Assert
            assert_eq!(mac_share(&d), Some("CTEST".to_string()));
        }

        #[test]
        fn nothing_under_media_gives_none() {
            // Arrange / Act / Assert
            assert_eq!(mac_share(&disk("")), None);
        }
    }

    fn rig(runner: FakeRunner, sys: FakeSys) -> Rig {
        Rig::new(runner, sys)
    }

    fn shares(clock: &Arc<FakeClock>) -> MacShares {
        MacShares::new(MacPaths::default()).with_clock(clock.clone())
    }

    /// A `FakeSys` that notes the temp folder of every `write_atomic_via`.
    struct ViaSpy {
        inner: FakeSys,
        tmp_dirs: Mutex<Vec<PathBuf>>,
    }

    impl Sys for ViaSpy {
        fn mkdir_p(&self, p: &Path, m: u32) -> std::io::Result<()> {
            self.inner.mkdir_p(p, m)
        }
        fn rmdir(&self, p: &Path) -> std::io::Result<()> {
            self.inner.rmdir(p)
        }
        fn remove_file(&self, p: &Path) -> std::io::Result<()> {
            self.inner.remove_file(p)
        }
        fn chown(&self, p: &Path, u: u32, g: u32) -> std::io::Result<()> {
            self.inner.chown(p, u, g)
        }
        fn is_symlink(&self, p: &Path) -> std::io::Result<bool> {
            self.inner.is_symlink(p)
        }
        fn path_exists(&self, p: &Path) -> bool {
            self.inner.path_exists(p)
        }
        fn chmod(&self, p: &Path, m: u32) -> std::io::Result<()> {
            self.inner.chmod(p, m)
        }
        fn statvfs_free(&self, p: &Path) -> std::io::Result<u64> {
            self.inner.statvfs_free(p)
        }
        fn read_to_string(&self, p: &Path) -> std::io::Result<String> {
            self.inner.read_to_string(p)
        }
        fn read_bytes(&self, p: &Path) -> std::io::Result<Vec<u8>> {
            self.inner.read_bytes(p)
        }
        fn read_link(&self, p: &Path) -> std::io::Result<PathBuf> {
            self.inner.read_link(p)
        }
        fn glob(&self, pattern: &str) -> Vec<PathBuf> {
            self.inner.glob(pattern)
        }
        fn is_mountpoint(&self, p: &Path) -> bool {
            self.inner.is_mountpoint(p)
        }
        fn dir_is_empty(&self, p: &Path) -> std::io::Result<bool> {
            self.inner.dir_is_empty(p)
        }
        fn open_write(
            &self,
            p: &Path,
            excl: bool,
        ) -> std::io::Result<Box<dyn crate::sys::SysWrite>> {
            self.inner.open_write(p, excl)
        }
        fn write_atomic(&self, p: &Path, d: &[u8], m: u32) -> std::io::Result<()> {
            self.inner.write_atomic(p, d, m)
        }
        fn write_atomic_via(
            &self,
            tmp_dir: &Path,
            p: &Path,
            d: &[u8],
            m: u32,
        ) -> std::io::Result<()> {
            if let Ok(mut dirs) = self.tmp_dirs.lock() {
                dirs.push(tmp_dir.to_path_buf());
            }
            self.inner.write_atomic(p, d, m)
        }
    }

    mod share_temp_file {
        use super::*;

        #[test]
        fn share_writes_its_temp_file_beside_shares_not_in_it() {
            // Arrange
            let clock = Arc::new(FakeClock::new(Duration::ZERO));
            let rig = rig(FakeRunner::new(), FakeSys::new());
            let spy = ViaSpy {
                inner: rig.sys.clone(),
                tmp_dirs: Mutex::new(Vec::new()),
            };
            let (tx, _rx) = std::sync::mpsc::channel();
            let ctx = Ctx::new(&rig.runner, &spy, tx, rig.cancel.clone());
            // Act
            let r = shares(&clock).share(&ctx, "CTEST", "/media/CTEST");
            // Assert
            assert!(r.is_ok());
            let dirs = spy.tmp_dirs.lock().map(|d| d.clone()).unwrap_or_default();
            assert_eq!(dirs, vec![PathBuf::from("/ctl")]);
        }
    }

    mod share {
        use super::*;

        #[test]
        fn writes_the_share_file_the_conf_and_reloads_smbd() {
            // Arrange
            let clock = Arc::new(FakeClock::new(Duration::ZERO));
            let rig = rig(FakeRunner::new(), FakeSys::new());
            // Act
            let r = shares(&clock).share(&rig.ctx(), "CTEST", "/media/CTEST");
            // Assert
            assert!(r.is_ok());
            assert_eq!(
                rig.sys
                    .read_to_string(Path::new("/ctl/shares/CTEST"))
                    .ok()
                    .as_deref(),
                Some("/media/CTEST")
            );
            assert_eq!(
                rig.sys.written("/etc/samba/shares.conf"),
                Some(b"[CTEST]\n  path = /media/CTEST\n".to_vec())
            );
            assert_eq!(rig.commands(), ["smbcontrol smbd reload-config"]);
            assert!(rig
                .logs()
                .contains(&"shared to the Mac as CTEST".to_string()));
        }

        #[test]
        fn a_name_that_is_a_path_is_refused() {
            // Arrange
            let clock = Arc::new(FakeClock::new(Duration::ZERO));
            let rig = rig(FakeRunner::new(), FakeSys::new());
            // Act
            let r = shares(&clock).share(&rig.ctx(), "../x", "/media/x");
            // Assert
            assert!(r.is_err() && !rig.sys.exists("/ctl/shares/../x"));
        }
    }

    mod unshare {
        use super::*;

        const STATUS_BUSY: &str = "Service  pid  Machine\nCTEST  12  mac\n";

        #[test]
        fn removes_the_file_waits_for_smbd_then_closes_and_reloads() {
            // Arrange
            let clock = Arc::new(FakeClock::new(Duration::ZERO));
            let runner = FakeRunner::new().on(
                &["smbstatus", "-S"],
                vec![
                    Ok(Output::ok(STATUS_BUSY)),
                    Ok(Output::ok(STATUS_BUSY)),
                    Ok(Output::ok("Service  pid  Machine\nOTHER 1 x\n")),
                ],
            );
            let sys = FakeSys::new().with_file("/ctl/shares/CTEST", "/media/CTEST");
            let rig = rig(runner, sys);
            // Act
            let r = shares(&clock).unshare(&rig.ctx(), "CTEST", "/media/CTEST");
            // Assert
            assert!(r.is_ok());
            assert!(!rig.sys.exists("/ctl/shares/CTEST"));
            assert_eq!(clock.sleeps(), vec![Duration::from_millis(250); 2]);
            let cmds = rig.commands();
            assert_eq!(
                cmds[cmds.len() - 2..],
                [
                    "smbcontrol smbd close-share CTEST",
                    "smbcontrol smbd reload-config"
                ]
            );
            assert!(rig.logs().contains(&"Mac let go of CTEST".to_string()));
        }

        #[test]
        fn a_share_that_is_not_there_is_nothing_to_do() {
            // Arrange
            let clock = Arc::new(FakeClock::new(Duration::ZERO));
            let rig = rig(FakeRunner::new(), FakeSys::new());
            // Act
            let r = shares(&clock).unshare(&rig.ctx(), "CTEST", "/media/CTEST");
            // Assert
            assert!(r.is_ok() && rig.commands().is_empty());
        }

        #[test]
        fn still_in_use_after_twenty_seconds_restores_the_file_and_fails() {
            // Arrange
            let clock = Arc::new(FakeClock::new(Duration::ZERO));
            let runner = FakeRunner::new().always(&["smbstatus", "-S"], Output::ok(STATUS_BUSY));
            let sys = FakeSys::new().with_file("/ctl/shares/CTEST", "/media/CTEST");
            let rig = rig(runner, sys);
            // Act
            let r = shares(&clock).unshare(&rig.ctx(), "CTEST", "/media/CTEST");
            // Assert
            assert_eq!(
                r.err().map(|e| e.user),
                Some("the Mac still has CTEST open — close its files and try again".to_string())
            );
            assert_eq!(clock.sleeps().len(), 80);
            assert_eq!(
                rig.sys
                    .read_to_string(Path::new("/ctl/shares/CTEST"))
                    .ok()
                    .as_deref(),
                Some("/media/CTEST")
            );
            assert!(!rig.commands().iter().any(|c| c.contains("close-share")));
        }
    }
}
