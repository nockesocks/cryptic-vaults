//! The details panel's content: facts about a device, its disk, USB path, partitions, LUKS header and health.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::config;
use crate::device::Dev;
use crate::naming::human;
use crate::runner::{Cmd, RunError, Runner};
use crate::sys::{read_trimmed, Sys};

/// A titled block. Printed, it is `intro` lines, then one line per row, each indented two spaces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub title: String,
    pub intro: Vec<String>,
    /// Width the key is padded to when the row is printed.
    pub key_width: usize,
    pub rows: Vec<(String, String)>,
}

impl Section {
    fn new(title: impl Into<String>, key_width: usize) -> Self {
        Section {
            title: title.into(),
            intro: Vec::new(),
            key_width,
            rows: Vec::new(),
        }
    }

    /// A row whose empty value shows as a dash.
    fn kv(&mut self, key: &str, value: &str) {
        let value = if value.is_empty() {
            config::EMPTY_CELL
        } else {
            value
        };
        self.rows.push((key.to_string(), value.to_string()));
    }

    /// The section's body as plain text lines.
    pub fn lines(&self) -> Vec<String> {
        let w = self.key_width;
        self.intro
            .iter()
            .map(|l| format!("  {l}"))
            .chain(self.rows.iter().map(|(k, v)| format!("  {k:<w$}{v}")))
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Details {
    pub sections: Vec<Section>,
}

// ───────────── sysfs ─────────────

/// The real path of `path`: every symbolic link followed, using only `Sys`.
fn resolve(sys: &dyn Sys, path: &Path) -> PathBuf {
    fn parts(p: &Path) -> Vec<String> {
        p.components()
            .filter_map(|c| match c {
                std::path::Component::Normal(n) => Some(n.to_string_lossy().into_owned()),
                std::path::Component::ParentDir => Some("..".to_string()),
                _ => None,
            })
            .rev()
            .collect()
    }
    let mut pending = parts(path);
    let mut current = PathBuf::from("/");
    let mut hops = 0;
    while let Some(part) = pending.pop() {
        if part == ".." {
            current.pop();
            continue;
        }
        let next = current.join(&part);
        if hops < config::SYMLINK_HOPS_MAX {
            if let Ok(target) = sys.read_link(&next) {
                hops += 1;
                if target.is_absolute() {
                    current = PathBuf::from("/");
                }
                pending.extend(parts(&target));
                continue;
            }
        }
        current = next;
    }
    current
}

struct UsbInfo {
    busnum: String,
    devnum: String,
    id_vendor: String,
    id_product: String,
    manufacturer: String,
    product: String,
    serial: String,
    speed: String,
    version: String,
    driver: String,
}

/// The USB device above a disk: walks up from the disk's sysfs node to the first folder with an `idVendor` file.
fn usb_info(sys: &dyn Sys, kname: &str) -> Option<UsbInfo> {
    let start = format!("{}/{kname}/device", config::SYSFS_BLOCK);
    let mut dir = resolve(sys, Path::new(&start));
    let root = Path::new(config::SYSFS_DEVICES);
    while dir.starts_with(root) && dir != root {
        if sys.read_to_string(&dir.join("idVendor")).is_ok() {
            let get = |name: &str| read_trimmed(sys, &dir.join(name));
            let mut drivers: Vec<String> = sys
                .glob(&format!("{}/*:*/driver", dir.display()))
                .iter()
                .filter_map(|d| {
                    resolve(sys, d)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                })
                .collect();
            drivers.sort();
            drivers.dedup();
            return Some(UsbInfo {
                busnum: get("busnum"),
                devnum: get("devnum"),
                id_vendor: get("idVendor"),
                id_product: get("idProduct"),
                manufacturer: get("manufacturer"),
                product: get("product"),
                serial: get("serial"),
                speed: get("speed"),
                version: get("version"),
                driver: drivers.join(","),
            });
        }
        dir.pop();
    }
    None
}

/// lsblk's serial, else the SCSI unit serial (VPD page 0x80, binary) with its four header bytes dropped.
/// The Mac wrapper sets each drive's SCSI serial to its id, so this is how a disk is matched to a Mac drive.
pub fn scsi_serial(sys: &dyn Sys, disk: &Dev) -> String {
    if !disk.disk().info.serial.is_empty() {
        return disk.disk().info.serial.clone();
    }
    let path = format!(
        "{}/{}/{}",
        config::SYSFS_BLOCK,
        disk.disk().info.kname,
        config::SYSFS_VPD_SERIAL
    );
    sys.read_bytes(Path::new(&path))
        .map(|b| {
            let body = b.get(config::VPD_HEADER_CHARS..).unwrap_or_default();
            String::from_utf8_lossy(body).trim().to_string()
        })
        .unwrap_or_default()
}

// ───────────── luksDump ─────────────

fn keep_luks_line(line: &str) -> bool {
    if config::LUKS_DUMP_KEEP_PREFIXES
        .iter()
        .any(|p| line.starts_with(p))
    {
        return true;
    }
    if let Some(rest) = line.strip_prefix(config::LUKS_DUMP_KEYSLOT_PREFIX) {
        let digits = rest.chars().take_while(char::is_ascii_digit).count();
        if digits > 0 && rest[digits..].starts_with(config::LUKS_DUMP_KEYSLOT_ENABLED) {
            return true;
        }
    }
    let trimmed = line.trim_start();
    if trimmed.len() == line.len() {
        return false;
    }
    if config::LUKS_DUMP_KEEP_INDENTED
        .iter()
        .any(|k| trimmed.strip_prefix(k).is_some_and(|r| r.starts_with(':')))
    {
        return true;
    }
    let digits = trimmed.chars().take_while(char::is_ascii_digit).count();
    digits > 0 && trimmed[digits..].starts_with(config::LUKS_DUMP_LUKS2_SLOT)
}

/// The header lines worth showing from `cryptsetup luksDump <path>` (no passphrase needed); when none match, the error text or "unreadable".
pub fn luks_dump_lines(runner: &dyn Runner, path: &str) -> Vec<String> {
    let cmd = Cmd::new(&[config::CRYPTSETUP, "luksDump", path])
        .check(false)
        .max_output(config::LUKS_DUMP_MAX_OUTPUT);
    let Ok(out) = runner.run(cmd) else {
        return vec![config::LUKS_DUMP_UNREADABLE.to_string()];
    };
    let kept: Vec<String> = out
        .stdout
        .lines()
        .filter(|l| keep_luks_line(l))
        .map(|l| l.trim_end().to_string())
        .collect();
    if !kept.is_empty() {
        return kept;
    }
    let err = out.stderr.trim();
    vec![if err.is_empty() {
        config::LUKS_DUMP_UNREADABLE
    } else {
        err
    }
    .to_string()]
}

// ───────────── health ─────────────

type Rows = Vec<(String, String)>;

fn row(key: &str, value: impl Into<String>) -> (String, String) {
    (key.to_string(), value.into())
}

/// A JSON value as text; numbers and strings only, anything else is a dash.
fn show(v: Option<&Value>) -> String {
    match v {
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::String(s)) => s.clone(),
        _ => config::EMPTY_CELL.to_string(),
    }
}

/// A non-zero number, as text.
fn nonzero(v: Option<&Value>) -> Option<String> {
    match v {
        Some(Value::Number(n)) if n.as_f64().is_some_and(|f| f != 0.0) => Some(n.to_string()),
        _ => None,
    }
}

fn smart_rows_from(j: &Value, rows: &mut Rows) {
    let passed = j
        .pointer("/smart_status/passed")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    rows.push(row("SMART", if passed { "PASSED" } else { "FAILED" }));
    if let Some(t) = nonzero(j.pointer("/temperature/current")) {
        rows.push(row("Temperature", format!("{t} °C")));
    }
    if let Some(h) = nonzero(j.pointer("/power_on_time/hours")) {
        rows.push(row("Power-on", format!("{h} h")));
    }
    if let Some(n) = j
        .get("nvme_smart_health_information_log")
        .filter(|n| n.as_object().is_some_and(|o| !o.is_empty()))
    {
        rows.push(row(
            "Wear (used)",
            format!("{} %", show(n.get("percentage_used"))),
        ));
        rows.push(row(
            "Spare",
            format!("{} %", show(n.get("available_spare"))),
        ));
        rows.push(row("Media errors", show(n.get("media_errors"))));
        rows.push(row("Unsafe shutdowns", show(n.get("unsafe_shutdowns"))));
    }
    let table = j
        .pointer("/ata_smart_attributes/table")
        .and_then(Value::as_array);
    for a in table.into_iter().flatten() {
        let id = a.get("id").and_then(Value::as_u64);
        let name = a.get("name").and_then(Value::as_str);
        let raw = a.pointer("/raw/value");
        if let (Some(id), Some(name), Some(raw)) = (id, name, raw) {
            if config::SMART_ATTRIBUTE_IDS.contains(&id) {
                rows.push(row(&name.replace('_', " "), show(Some(raw))));
            }
        }
    }
}

/// The SMART rows: one `smartctl` call, a second with `-d sat` when the first has no SMART status.
fn smart_rows(runner: &dyn Runner, disk_path: &str, macos: bool) -> Rows {
    if macos {
        return vec![row("SMART", config::SMART_MAC)];
    }
    for extra in [&[][..], &config::SMARTCTL_SAT_ARGS[..]] {
        let mut argv = vec![config::SMARTCTL];
        argv.extend(config::SMARTCTL_ARGS);
        argv.extend(extra);
        argv.push(disk_path);
        let cmd = Cmd::new(&argv)
            .check(false)
            .deadline(config::SMARTCTL_DEADLINE)
            .max_output(config::SMARTCTL_MAX_OUTPUT);
        let out = match runner.run(cmd) {
            Ok(out) => out,
            Err(RunError::Spawn { .. }) => return vec![row("SMART", config::SMART_MISSING)],
            Err(_) => continue,
        };
        let Ok(j) = serde_json::from_str::<Value>(&out.stdout) else {
            continue;
        };
        if j.get("smart_status").is_none() {
            continue;
        }
        let mut rows = Rows::new();
        smart_rows_from(&j, &mut rows);
        return rows;
    }
    vec![row("SMART", config::SMART_UNSUPPORTED)]
}

fn hex_count(text: &str) -> Option<u64> {
    let digits = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))
        .unwrap_or(text);
    u64::from_str_radix(digits, 16).ok()
}

/// SMART plus what the kernel knows: device state, I/O error count, a sensor temperature when SMART gave none.
fn health(runner: &dyn Runner, sys: &dyn Sys, disk: &Dev, macos: bool) -> Rows {
    let mut rows = smart_rows(runner, &disk.disk().info.path, macos);
    let k = &disk.disk().info.kname;
    let base = format!("{}/{k}/device", config::SYSFS_BLOCK);
    let state = read_trimmed(sys, Path::new(&format!("{base}/state")));
    if !state.is_empty() {
        rows.push(row("Device state", state));
    }
    let errors = read_trimmed(sys, Path::new(&format!("{base}/ioerr_cnt")));
    if let Some(n) = hex_count(&errors) {
        rows.push(row("I/O errors", n.to_string()));
    }
    let sensors = [
        sys.glob(&format!("{base}/hwmon*/temp1_input")),
        sys.glob(&format!("{base}/device/hwmon/*/temp1_input")),
    ]
    .concat();
    for s in sensors {
        if rows.iter().any(|(k, _)| k == "Temperature") {
            break;
        }
        if let Ok(milli) = read_trimmed(sys, &s).parse::<i64>() {
            rows.push(row(
                "Temperature",
                format!("{:.0} °C (sensor)", milli as f64 / 1000.0),
            ));
        }
    }
    rows
}

// ───────────── sections ─────────────

/// `31,913,934,848`
fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn yes_no(b: bool) -> &'static str {
    if b {
        "yes"
    } else {
        "no"
    }
}

fn device_section(dev: &Dev, sys: &dyn Sys) -> Section {
    let mut s = Section::new(format!("Device  {}", dev.path), config::DETAILS_KEY_WIDTH);
    let fs = format!(
        "{} {}",
        if dev.fstype.is_empty() {
            config::EMPTY_CELL
        } else {
            &dev.fstype
        },
        dev.fsver
    );
    let label = if dev.label.is_empty() {
        &dev.partlabel
    } else {
        &dev.label
    };
    s.kv("Type", &dev.dev_type);
    s.kv(
        "Size",
        &format!("{}  ({} bytes)", human(Some(dev.size)), thousands(dev.size)),
    );
    s.kv("Filesystem", fs.trim_end());
    s.kv("Label", label);
    s.kv("UUID", &dev.uuid);
    s.kv("Mounted at", &dev.mounts.join(", "));
    let backing = dev.backing_file(sys);
    if !backing.is_empty() {
        s.kv("Backing file", &backing);
    }
    s
}

fn disk_section(dev: &Dev, sys: &dyn Sys) -> Section {
    let disk = &dev.disk().info;
    let mut s = Section::new(format!("Disk  {}", disk.path), config::DETAILS_KEY_WIDTH);
    s.kv("Model", &disk.model);
    s.kv("Vendor", disk.vendor.trim());
    s.kv("Serial", &scsi_serial(sys, dev));
    s.kv("WWN", &disk.wwn);
    s.kv("Transport", &disk.tran);
    s.kv(
        "Media",
        if disk.rota {
            "rotational (HDD)"
        } else {
            "solid-state"
        },
    );
    s.kv("Removable", yes_no(disk.rm || disk.hotplug));
    s.kv("Read-only", yes_no(disk.ro));
    s.kv("Partition table", &disk.pttype);
    s.kv(
        "System disk",
        if dev.is_system() {
            "YES — protected"
        } else {
            "no"
        },
    );
    s
}

fn usb_section(u: &UsbInfo) -> Section {
    let mut s = Section::new("USB", config::DETAILS_KEY_WIDTH);
    s.intro.push(format!(
        "Bus {:0>3} Device {:0>3}: ID {}:{} {} {}",
        u.busnum, u.devnum, u.id_vendor, u.id_product, u.manufacturer, u.product
    ));
    s.kv("Speed", &format!("{} Mb/s  (USB {})", u.speed, u.version));
    s.kv("Driver", &u.driver);
    s.kv("Serial", &u.serial);
    s
}

fn partitions_section(dev: &Dev) -> Section {
    let mut s = Section::new("Partitions", config::DETAILS_PARTS_KEY_WIDTH);
    let w = config::DETAILS_PARTS_KEY_WIDTH;
    s.intro.push(format!(
        "{:<w$}{:>7}  {:<12}{:<11}{}",
        "NAME", "SIZE", "FSTYPE", "LABEL", "MOUNT"
    ));
    for (depth, d) in &dev.disk().parts {
        let name = format!("{}{}", "  ".repeat(depth.saturating_sub(1)), d.name);
        let fstype = if d.fstype.is_empty() {
            config::EMPTY_CELL
        } else {
            &d.fstype
        };
        let label: String = d.label.chars().take(10).collect();
        s.rows.push((
            name,
            format!(
                "{:>7}  {fstype:<12}{label:<11}{}",
                human(Some(d.size)),
                d.mounts.join(",")
            ),
        ));
    }
    s
}

/// The LUKS device whose header applies: the device itself, or the encrypted volume a mapper opens.
fn luks_device(dev: &Dev) -> Option<String> {
    if dev.is_luks() {
        return Some(dev.path.clone());
    }
    if dev.dev_type == config::DEV_CRYPT {
        return dev
            .parent
            .as_ref()
            .filter(|p| p.is_luks())
            .map(|p| p.path.clone());
    }
    None
}

impl Details {
    /// Everything the panel shows for `dev`. Calls `cryptsetup luksDump` (LUKS only) and `smartctl` (not on macOS); never fails: a tool that cannot answer becomes a row saying so.
    pub fn build(dev: &Dev, runner: &dyn Runner, sys: &dyn Sys, macos: bool) -> Details {
        let mut sections = vec![device_section(dev, sys), disk_section(dev, sys)];
        if let Some(u) = usb_info(sys, &dev.disk().info.kname) {
            sections.push(usb_section(&u));
        }
        if !dev.disk().parts.is_empty() {
            sections.push(partitions_section(dev));
        }
        if let Some(path) = luks_device(dev) {
            let mut s = Section::new(format!("LUKS header  {path}"), 0);
            s.intro = luks_dump_lines(runner, &path);
            sections.push(s);
        }
        let mut h = Section::new("Health", config::DETAILS_KEY_WIDTH);
        h.rows = health(runner, sys, dev, macos);
        sections.push(h);
        Details { sections }
    }

    pub fn section(&self, title_start: &str) -> Option<&Section> {
        self.sections
            .iter()
            .find(|s| s.title.starts_with(title_start))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::{find, parse_devices};
    use crate::runner::{FakeRunner, Output};
    use crate::sys::FakeSys;

    fn host() -> Vec<Dev> {
        parse_devices(include_str!("../tests/fixtures/linux_host.json"), false).unwrap()
    }

    const KERNEL_DIR: &str =
        "/sys/devices/pci0000:00/0000:00:14.0/usb1/1-1/1-1:1.0/host6/target6:0:0/6:0:0:0";

    /// sdb sits behind a USB device, the way the kernel links it.
    fn usb_sys() -> FakeSys {
        let usb = "/sys/devices/pci0000:00/0000:00:14.0/usb1/1-1";
        FakeSys::new()
            .with_link(
                "/sys/block/sdb",
                "../devices/pci0000:00/0000:00:14.0/usb1/1-1/1-1:1.0/host6/target6:0:0/6:0:0:0/block/sdb",
            )
            .with_link(&format!("{KERNEL_DIR}/block/sdb/device"), "../../../6:0:0:0")
            .with_file(&format!("{usb}/idVendor"), "0951\n")
            .with_file(&format!("{usb}/idProduct"), "1666\n")
            .with_file(&format!("{usb}/busnum"), "1\n")
            .with_file(&format!("{usb}/devnum"), "4\n")
            .with_file(&format!("{usb}/manufacturer"), "Kingston\n")
            .with_file(&format!("{usb}/product"), "DataTraveler\n")
            .with_file(&format!("{usb}/serial"), "0123456789\n")
            .with_file(&format!("{usb}/speed"), "480\n")
            .with_file(&format!("{usb}/version"), " 2.10\n")
            .with_link(
                &format!("{usb}/1-1:1.0/driver"),
                "../../../../../../bus/usb/drivers/usb-storage",
            )
    }

    fn smart_ok() -> String {
        r#"{"smart_status":{"passed":true},"temperature":{"current":34},"power_on_time":{"hours":1200}}"#
            .to_string()
    }

    fn runner_ok() -> FakeRunner {
        FakeRunner::new().always(&["smartctl"], Output::ok(&smart_ok()))
    }

    fn section_rows<'a>(d: &'a Details, title: &str) -> &'a [(String, String)] {
        &d.section(title).unwrap().rows
    }

    fn value<'a>(rows: &'a [(String, String)], key: &str) -> &'a str {
        rows.iter()
            .find(|(k, _)| k == key)
            .map_or("<none>", |(_, v)| v)
    }

    mod thousands {
        use super::*;

        #[test]
        fn groups_digits_by_three() {
            // Arrange / Act / Assert
            assert_eq!(thousands(0), "0");
            assert_eq!(thousands(999), "999");
            assert_eq!(thousands(1000), "1,000");
            assert_eq!(thousands(31913934848), "31,913,934,848");
            assert_eq!(thousands(123456), "123,456");
        }
    }

    mod resolve {
        use super::*;

        #[test]
        fn follows_relative_and_absolute_links_and_dotdot() {
            // Arrange
            let sys = FakeSys::new()
                .with_link("/a/b", "../c")
                .with_link("/c/d", "/e/f");
            // Act
            let p = resolve(&sys, Path::new("/a/b/d/g/../h"));
            // Assert
            assert_eq!(p, PathBuf::from("/e/f/h"));
        }

        #[test]
        fn plain_path_is_unchanged() {
            // Arrange / Act
            let p = resolve(&FakeSys::new(), Path::new("/x/y/z"));
            // Assert
            assert_eq!(p, PathBuf::from("/x/y/z"));
        }

        #[test]
        fn link_loop_stops_instead_of_hanging() {
            // Arrange
            let sys = FakeSys::new().with_link("/a", "/a");
            // Act
            let p = resolve(&sys, Path::new("/a/b"));
            // Assert
            assert_eq!(p, PathBuf::from("/a/b"));
        }
    }

    mod usb_info {
        use super::*;

        #[test]
        fn disk_behind_usb_gives_the_usb_device() {
            // Arrange
            let sys = usb_sys();
            // Act
            let u = usb_info(&sys, "sdb").unwrap();
            // Assert
            assert_eq!(
                (
                    u.busnum.as_str(),
                    u.devnum.as_str(),
                    u.id_vendor.as_str(),
                    u.id_product.as_str()
                ),
                ("1", "4", "0951", "1666")
            );
            assert_eq!(u.driver, "usb-storage");
            assert_eq!(u.version, "2.10");
            assert_eq!(u.serial, "0123456789");
        }

        #[test]
        fn disk_without_sysfs_gives_none() {
            // Arrange / Act
            let u = usb_info(&FakeSys::new(), "sda");
            // Assert
            assert!(u.is_none());
        }

        #[test]
        fn path_outside_sys_devices_gives_none() {
            // Arrange
            let sys = FakeSys::new().with_link("/sys/block/sdz/device", "/elsewhere/x");
            // Act / Assert
            assert!(usb_info(&sys, "sdz").is_none());
        }

        #[test]
        fn pci_disk_without_idvendor_gives_none() {
            // Arrange
            let sys = FakeSys::new().with_link(
                "/sys/block/nvme0n1/device",
                "/sys/devices/pci0000:00/0000:00:1d.0/nvme/nvme0",
            );
            // Act / Assert
            assert!(usb_info(&sys, "nvme0n1").is_none());
        }

        #[test]
        fn several_drivers_are_sorted_and_joined() {
            // Arrange
            let usb = "/sys/devices/usb1/1-1";
            let sys = FakeSys::new()
                .with_link(
                    "/sys/block/sdq/device",
                    "/sys/devices/usb1/1-1/1-1:1.0/host0",
                )
                .with_file(&format!("{usb}/idVendor"), "1")
                .with_link(
                    &format!("{usb}/1-1:1.0/driver"),
                    "/bus/usb/drivers/usb-storage",
                )
                .with_link(&format!("{usb}/1-1:1.1/driver"), "/bus/usb/drivers/uas");
            // Act
            let u = usb_info(&sys, "sdq").unwrap();
            // Assert
            assert_eq!(u.driver, "uas,usb-storage");
            assert_eq!(u.manufacturer, "");
        }
    }

    mod scsi_serial {
        use super::*;

        #[test]
        fn lsblk_serial_wins() {
            // Arrange
            let json = r#"{"blockdevices":[{"name":"s","kname":"s","path":"/dev/s","type":"disk","size":1,"serial":"ABC"}]}"#;
            let roots = parse_devices(json, false).unwrap();
            let sys = FakeSys::new().with_file("/sys/block/s/device/vpd_pg80", "....XYZ");
            // Act / Assert
            assert_eq!(scsi_serial(&sys, &roots[0]), "ABC");
        }

        #[test]
        fn empty_serial_falls_back_to_vpd_page_without_its_header() {
            // Arrange
            let roots = host();
            let sys = FakeSys::new().with_file(
                "/sys/block/sdc/device/vpd_pg80",
                "\u{0}\u{1}\u{0}\u{8}drive-42\n",
            );
            // Act
            let s = scsi_serial(&sys, find(&roots, "/dev/sdc").unwrap());
            // Assert
            assert_eq!(s, "drive-42");
        }

        #[test]
        fn binary_page_is_read_as_bytes() {
            // Arrange
            let roots = host();
            let sys = FakeSys::new().with_bytes(
                "/sys/block/sdc/device/vpd_pg80",
                &[0x00, 0x80, 0x00, 0x14, b'A', b'A', b'1', b'1', b' ', b' '],
            );
            // Act
            let s = scsi_serial(&sys, find(&roots, "/dev/sdc").unwrap());
            // Assert
            assert_eq!(s, "AA11");
        }

        #[test]
        fn page_shorter_than_its_header_gives_empty() {
            // Arrange
            let roots = host();
            let sys = FakeSys::new().with_bytes("/sys/block/sdc/device/vpd_pg80", &[1, 2]);
            // Act / Assert
            assert_eq!(scsi_serial(&sys, find(&roots, "/dev/sdc").unwrap()), "");
        }

        #[test]
        fn nothing_readable_gives_empty() {
            // Arrange
            let roots = host();
            // Act / Assert
            assert_eq!(scsi_serial(&FakeSys::new(), &roots[3]), "");
        }

        #[test]
        fn a_partition_uses_its_disks_serial_and_path() {
            // Arrange
            let roots = host();
            let sys = FakeSys::new().with_file("/sys/block/sdb/device/vpd_pg80", "1234abc");
            // Act
            let s = scsi_serial(&sys, find(&roots, "/dev/sdb1").unwrap());
            // Assert
            assert_eq!(s, "abc");
            assert_eq!(scsi_serial(&sys, &roots[3]), "");
        }
    }

    mod luks_dump_lines {
        use super::*;

        const DUMP: &str = "LUKS header information\nVersion:       \t2\nEpoch:         \t5\nUUID:          \tabcd\nLabel:         \tvault\nSubsystem:      (no subsystem)\nFlags:       \t(no flags)\n\nData segments:\n  0: crypt\n\toffset: 16777216 [bytes]\n\tcipher: aes-xts-plain64\n\tsector: 512 [bytes]\n\nKeyslots:\n  0: luks2\n\tKey:        512 bits\n\tCipher:     aes-xts-plain64\n\tPBKDF:      argon2id\n\tTime cost:  4\n\tMemory:     1048576\n\tHash:       sha256\nTokens:\nDigests:\n  0: pbkdf2\n\tHash:       sha256\nKey Slot 1: ENABLED\nKey Slot 2: DISABLED\n";

        fn dump(out: Output) -> Vec<String> {
            let runner = FakeRunner::new().always(&["cryptsetup", "luksDump"], out);
            luks_dump_lines(&runner, "/dev/sdb1")
        }

        #[test]
        fn keeps_only_the_wanted_lines_trimmed_on_the_right() {
            // Arrange / Act
            let kept = dump(Output::ok(
                &DUMP.replace("Label:         \tvault", "Label:         \tvault   "),
            ));
            // Assert
            assert!(kept.contains(&"Label:         \tvault".to_string()));
            assert!(kept.iter().any(|l| l == "Version:       \t2"));
            assert!(kept.iter().any(|l| l == "Data segments:"));
            assert!(kept.iter().any(|l| l == "Keyslots:"));
            assert!(kept.iter().any(|l| l == "  0: luks2"));
            assert!(kept.iter().any(|l| l == "Key Slot 1: ENABLED"));
            assert!(kept
                .iter()
                .any(|l| l.trim_start().starts_with("Time cost:")));
            assert!(kept.iter().any(|l| l.trim_start().starts_with("cipher:")));
            assert!(kept.iter().any(|l| l.trim_start().starts_with("Memory:")));
        }

        #[test]
        fn drops_other_lines() {
            // Arrange / Act
            let kept = dump(Output::ok(DUMP));
            // Assert
            for gone in [
                "LUKS header information",
                "Epoch",
                "Flags",
                "Tokens:",
                "Digests:",
                "Key Slot 2: DISABLED",
                "  0: crypt",
                "  0: pbkdf2",
            ] {
                assert!(!kept.iter().any(|l| l.contains(gone)), "{gone}");
            }
            assert!(!kept.iter().any(|l| l.contains("offset")));
            assert!(!kept.iter().any(|l| l.contains("Key:")));
        }

        #[test]
        fn calls_cryptsetup_unchecked_with_the_path() {
            // Arrange
            let runner = FakeRunner::new();
            // Act
            luks_dump_lines(&runner, "/dev/sdb1");
            // Assert
            let calls = runner.calls();
            assert_eq!(calls[0].argv, ["cryptsetup", "luksDump", "/dev/sdb1"]);
            assert!(!calls[0].check);
        }

        #[test]
        fn nothing_matching_gives_the_error_text() {
            // Arrange / Act
            let kept = dump(Output::fail(
                1,
                "Device /dev/sdb1 is not a valid LUKS device.\n",
            ));
            // Assert
            assert_eq!(kept, ["Device /dev/sdb1 is not a valid LUKS device."]);
        }

        #[test]
        fn nothing_matching_and_no_error_gives_unreadable() {
            // Arrange / Act / Assert
            assert_eq!(dump(Output::ok("")), ["unreadable"]);
        }

        #[test]
        fn runner_error_gives_unreadable() {
            // Arrange
            let runner = FakeRunner::new().on(
                &["cryptsetup"],
                vec![Err(RunError::Timeout {
                    argv0: "cryptsetup".into(),
                })],
            );
            // Act / Assert
            assert_eq!(luks_dump_lines(&runner, "/dev/x"), ["unreadable"]);
        }
    }

    mod keep_luks_line {
        use super::*;

        #[test]
        fn key_slot_needs_digits_and_enabled() {
            // Arrange / Act / Assert
            assert!(keep_luks_line("Key Slot 0: ENABLED"));
            assert!(keep_luks_line("Key Slot 12: ENABLED"));
            assert!(!keep_luks_line("Key Slot : ENABLED"));
            assert!(!keep_luks_line("Key Slot 0: DISABLED"));
        }

        #[test]
        fn indented_keys_need_indent_and_colon() {
            // Arrange / Act / Assert
            assert!(keep_luks_line("\tHash:       sha256"));
            assert!(keep_luks_line(" Cipher: x"));
            assert!(!keep_luks_line("Hash:       sha256"));
            assert!(!keep_luks_line("\tHashes: x"));
            assert!(!keep_luks_line(""));
        }

        #[test]
        fn luks2_slot_line_needs_indent_and_number() {
            // Arrange / Act / Assert
            assert!(keep_luks_line("  0: luks2"));
            assert!(!keep_luks_line("0: luks2"));
            assert!(!keep_luks_line("  x: luks2"));
        }
    }

    mod smart_rows {
        use super::*;

        fn run(out: &str) -> Rows {
            let runner = FakeRunner::new().always(&["smartctl"], Output::ok(out));
            smart_rows(&runner, "/dev/sda", false)
        }

        #[test]
        fn passed_with_temperature_and_hours() {
            // Arrange / Act
            let rows = run(&smart_ok());
            // Assert
            assert_eq!(
                rows,
                [
                    row("SMART", "PASSED"),
                    row("Temperature", "34 °C"),
                    row("Power-on", "1200 h")
                ]
            );
        }

        #[test]
        fn failed_status_and_missing_passed_both_say_failed() {
            // Arrange / Act
            let a = run(r#"{"smart_status":{"passed":false}}"#);
            let b = run(r#"{"smart_status":{}}"#);
            // Assert
            assert_eq!(a, [row("SMART", "FAILED")]);
            assert_eq!(b, a);
        }

        #[test]
        fn zero_temperature_and_hours_are_left_out() {
            // Arrange / Act
            let rows = run(
                r#"{"smart_status":{"passed":true},"temperature":{"current":0},"power_on_time":{"hours":0}}"#,
            );
            // Assert
            assert_eq!(rows, [row("SMART", "PASSED")]);
        }

        #[test]
        fn nvme_log_adds_four_rows() {
            // Arrange / Act
            let rows = run(
                r#"{"smart_status":{"passed":true},"nvme_smart_health_information_log":
                {"percentage_used":3,"available_spare":100,"media_errors":0,"unsafe_shutdowns":7}}"#,
            );
            // Assert
            assert_eq!(
                rows[1..],
                [
                    row("Wear (used)", "3 %"),
                    row("Spare", "100 %"),
                    row("Media errors", "0"),
                    row("Unsafe shutdowns", "7")
                ]
            );
        }

        #[test]
        fn nvme_log_with_missing_values_shows_dashes() {
            // Arrange / Act
            let rows = run(
                r#"{"smart_status":{"passed":true},"nvme_smart_health_information_log":{"media_errors":1}}"#,
            );
            // Assert
            assert_eq!(rows[1], row("Wear (used)", "— %"));
            assert_eq!(rows[3], row("Media errors", "1"));
        }

        #[test]
        fn empty_nvme_log_adds_nothing() {
            // Arrange / Act
            let rows =
                run(r#"{"smart_status":{"passed":true},"nvme_smart_health_information_log":{}}"#);
            // Assert
            assert_eq!(rows.len(), 1);
        }

        #[test]
        fn ata_attributes_show_only_known_ids_with_spaces() {
            // Arrange / Act
            let rows = run(
                r#"{"smart_status":{"passed":true},"ata_smart_attributes":{"table":[
                {"id":1,"name":"Raw_Read_Error_Rate","raw":{"value":0}},
                {"id":5,"name":"Reallocated_Sector_Ct","raw":{"value":8}},
                {"id":187,"name":"Reported_Uncorrect","raw":{"value":0}},
                {"id":197,"name":"Current_Pending_Sector","raw":{"value":2}},
                {"id":198,"name":"Offline_Uncorrectable","raw":{"value":1}},
                {"id":231,"name":"SSD_Life_Left","raw":{"value":90}},
                {"id":233,"name":"Media_Wearout_Indicator","raw":{"value":95}},
                {"id":9,"name":"Power_On_Hours","raw":{"value":10}},
                {"id":5,"name":"No_Raw"},
                {"name":"No_Id","raw":{"value":1}}]}}"#,
            );
            // Assert
            let keys: Vec<&str> = rows[1..].iter().map(|(k, _)| k.as_str()).collect();
            assert_eq!(
                keys,
                [
                    "Reallocated Sector Ct",
                    "Reported Uncorrect",
                    "Current Pending Sector",
                    "Offline Uncorrectable",
                    "SSD Life Left",
                    "Media Wearout Indicator"
                ]
            );
            assert_eq!(rows[1].1, "8");
        }

        #[test]
        fn first_try_without_status_retries_with_sat() {
            // Arrange
            let runner = FakeRunner::new().on(
                &["smartctl"],
                vec![
                    Ok(Output::ok(r#"{"smartctl":{}}"#)),
                    Ok(Output::ok(&smart_ok())),
                ],
            );
            // Act
            let rows = smart_rows(&runner, "/dev/sda", false);
            // Assert
            assert_eq!(rows[0], row("SMART", "PASSED"));
            let argvs = runner.argvs();
            assert_eq!(argvs[0], ["smartctl", "-j", "-H", "-A", "/dev/sda"]);
            assert_eq!(
                argvs[1],
                ["smartctl", "-j", "-H", "-A", "-d", "sat", "/dev/sda"]
            );
        }

        #[test]
        fn not_json_twice_is_unsupported() {
            // Arrange
            let runner = FakeRunner::new().always(&["smartctl"], Output::ok("not json"));
            // Act
            let rows = smart_rows(&runner, "/dev/sda", false);
            // Assert
            assert_eq!(rows, [row("SMART", "unsupported by device/bridge")]);
            assert_eq!(runner.argvs().len(), 2);
        }

        #[test]
        fn timeout_on_first_try_still_tries_sat() {
            // Arrange
            let runner = FakeRunner::new().on(
                &["smartctl"],
                vec![
                    Err(RunError::Timeout {
                        argv0: "smartctl".into(),
                    }),
                    Ok(Output::ok(&smart_ok())),
                ],
            );
            // Act
            let rows = smart_rows(&runner, "/dev/sda", false);
            // Assert
            assert_eq!(rows[0], row("SMART", "PASSED"));
        }

        #[test]
        fn smartctl_not_installed_says_so_after_one_call() {
            // Arrange
            let runner = FakeRunner::new().on(
                &["smartctl"],
                vec![Err(RunError::Spawn {
                    argv0: "smartctl".into(),
                    source: std::io::Error::from(std::io::ErrorKind::NotFound),
                })],
            );
            // Act
            let rows = smart_rows(&runner, "/dev/sda", false);
            // Assert
            assert_eq!(
                rows,
                [row("SMART", "smartctl missing — pacman -S smartmontools")]
            );
            assert_eq!(runner.argvs().len(), 1);
        }

        #[test]
        fn macos_makes_no_call() {
            // Arrange
            let runner = FakeRunner::new();
            // Act
            let rows = smart_rows(&runner, "/dev/sda", true);
            // Assert
            assert_eq!(rows, [row("SMART", "not available on macOS")]);
            assert!(runner.argvs().is_empty());
        }

        #[test]
        fn smartctl_runs_unchecked() {
            // Arrange
            let runner = runner_ok();
            // Act
            smart_rows(&runner, "/dev/sda", false);
            // Assert
            assert!(!runner.calls()[0].check);
        }
    }

    mod health {
        use super::*;

        fn run(sys: &FakeSys) -> Rows {
            let roots = host();
            health(&runner_ok(), sys, find(&roots, "/dev/sdc").unwrap(), false)
        }

        #[test]
        fn device_state_and_hex_io_errors_are_added() {
            // Arrange
            let sys = FakeSys::new()
                .with_file("/sys/block/sdc/device/state", "running\n")
                .with_file("/sys/block/sdc/device/ioerr_cnt", "0x1f\n");
            // Act
            let rows = run(&sys);
            // Assert
            assert_eq!(value(&rows, "Device state"), "running");
            assert_eq!(value(&rows, "I/O errors"), "31");
        }

        #[test]
        fn io_errors_without_prefix_and_garbage() {
            // Arrange
            let ok = FakeSys::new().with_file("/sys/block/sdc/device/ioerr_cnt", "a");
            let bad = FakeSys::new().with_file("/sys/block/sdc/device/ioerr_cnt", "zz");
            // Act / Assert
            assert_eq!(value(&run(&ok), "I/O errors"), "10");
            assert_eq!(value(&run(&bad), "I/O errors"), "<none>");
        }

        #[test]
        fn sensor_temperature_is_used_only_without_smart_temperature() {
            // Arrange
            let sys =
                FakeSys::new().with_file("/sys/block/sdc/device/hwmon3/temp1_input", "41500\n");
            let roots = host();
            let none = FakeRunner::new().always(&["smartctl"], Output::ok("x"));
            // Act
            let with_smart = run(&sys);
            let without = health(&none, &sys, find(&roots, "/dev/sdc").unwrap(), false);
            // Assert
            assert_eq!(value(&with_smart, "Temperature"), "34 °C");
            assert_eq!(value(&without, "Temperature"), "42 °C (sensor)");
        }

        #[test]
        fn second_sensor_location_is_found_and_only_one_row_is_added() {
            // Arrange
            let sys = FakeSys::new()
                .with_file(
                    "/sys/block/sdc/device/device/hwmon/hwmon1/temp1_input",
                    "30000",
                )
                .with_file(
                    "/sys/block/sdc/device/device/hwmon/hwmon2/temp1_input",
                    "50000",
                );
            let roots = host();
            let none = FakeRunner::new();
            // Act
            let rows = health(&none, &sys, find(&roots, "/dev/sdc").unwrap(), false);
            // Assert
            let temps: Vec<_> = rows.iter().filter(|(k, _)| k == "Temperature").collect();
            assert_eq!(temps.len(), 1);
            assert_eq!(temps[0].1, "30 °C (sensor)");
        }

        #[test]
        fn unreadable_sensor_adds_no_row() {
            // Arrange
            let sys = FakeSys::new().with_file("/sys/block/sdc/device/hwmon0/temp1_input", "hot");
            let roots = host();
            // Act
            let rows = health(
                &FakeRunner::new(),
                &sys,
                find(&roots, "/dev/sdc").unwrap(),
                true,
            );
            // Assert
            assert_eq!(rows, [row("SMART", "not available on macOS")]);
        }

        #[test]
        fn partition_asks_about_its_disk() {
            // Arrange
            let roots = host();
            let runner = runner_ok();
            // Act
            health(
                &runner,
                &FakeSys::new(),
                find(&roots, "/dev/sda1").unwrap(),
                false,
            );
            // Assert
            assert_eq!(runner.argvs()[0].last().unwrap(), "/dev/sda");
        }
    }

    mod build {
        use super::*;

        #[test]
        fn locked_luks_partition_on_usb_has_every_section_in_order() {
            // Arrange
            let roots = host();
            let dev = find(&roots, "/dev/sdb1").unwrap();
            let runner = runner_ok().always(&["cryptsetup"], Output::ok("Version:  2\nUUID:  u\n"));
            // Act
            let d = Details::build(dev, &runner, &usb_sys(), false);
            // Assert
            let titles: Vec<&str> = d.sections.iter().map(|s| s.title.as_str()).collect();
            assert_eq!(
                titles,
                [
                    "Device  /dev/sdb1",
                    "Disk  /dev/sdb",
                    "USB",
                    "Partitions",
                    "LUKS header  /dev/sdb1",
                    "Health"
                ]
            );
        }

        #[test]
        fn device_section_rows_and_labels() {
            // Arrange
            let roots = host();
            let dev = find(&roots, "/dev/sdb1").unwrap();
            // Act
            let d = Details::build(dev, &runner_ok(), &FakeSys::new(), false);
            // Assert
            let rows = section_rows(&d, "Device");
            let keys: Vec<&str> = rows.iter().map(|(k, _)| k.as_str()).collect();
            assert_eq!(
                keys,
                ["Type", "Size", "Filesystem", "Label", "UUID", "Mounted at"]
            );
            assert_eq!(value(rows, "Type"), "part");
            assert_eq!(
                value(rows, "Size"),
                format!("{}  (31,913,934,848 bytes)", human(Some(31913934848)))
            );
            assert_eq!(value(rows, "Filesystem"), "crypto_LUKS 2");
            assert_eq!(value(rows, "Label"), "vault-disk");
            assert_eq!(value(rows, "UUID"), "l-2");
            assert_eq!(value(rows, "Mounted at"), "—");
        }

        #[test]
        fn label_falls_back_to_partition_label_and_empty_values_are_dashes() {
            // Arrange
            let roots = host();
            // Act
            let a = Details::build(
                find(&roots, "/dev/sda1").unwrap(),
                &runner_ok(),
                &FakeSys::new(),
                false,
            );
            let c = Details::build(
                find(&roots, "/dev/sdc").unwrap(),
                &runner_ok(),
                &FakeSys::new(),
                false,
            );
            // Assert
            assert_eq!(value(section_rows(&a, "Device"), "Label"), "secret");
            assert_eq!(value(section_rows(&c, "Device"), "Filesystem"), "—");
            assert_eq!(value(section_rows(&c, "Device"), "UUID"), "—");
        }

        #[test]
        fn mounted_device_lists_its_mounts_joined() {
            // Arrange
            let roots = host();
            let dev = find(&roots, "/dev/mapper/cryptic-vaults_sdb1").unwrap();
            // Act
            let d = Details::build(dev, &runner_ok(), &FakeSys::new(), false);
            // Assert
            assert_eq!(
                value(section_rows(&d, "Device"), "Mounted at"),
                "/run/media/ann/vault"
            );
            assert_eq!(value(section_rows(&d, "Device"), "Filesystem"), "ext4 1.0");
        }

        #[test]
        fn loop_device_shows_its_backing_file() {
            // Arrange
            let roots = host();
            let sys = FakeSys::new().with_file(
                "/sys/block/loop0/loop/backing_file",
                "/home/ann/vault.luks\n",
            );
            // Act
            let d = Details::build(
                find(&roots, "/dev/loop0").unwrap(),
                &runner_ok(),
                &sys,
                false,
            );
            // Assert
            assert_eq!(
                value(section_rows(&d, "Device"), "Backing file"),
                "/home/ann/vault.luks"
            );
            let plain = Details::build(
                find(&roots, "/dev/sdb1").unwrap(),
                &runner_ok(),
                &sys,
                false,
            );
            assert_eq!(
                value(section_rows(&plain, "Device"), "Backing file"),
                "<none>"
            );
        }

        #[test]
        fn disk_section_rows() {
            // Arrange
            let roots = host();
            let dev = find(&roots, "/dev/sda1").unwrap();
            // Act
            let d = Details::build(dev, &runner_ok(), &FakeSys::new(), false);
            // Assert
            let rows = section_rows(&d, "Disk");
            assert_eq!(value(rows, "Model"), "Ultra");
            assert_eq!(value(rows, "Vendor"), "SanDisk");
            assert_eq!(value(rows, "Serial"), "4C53");
            assert_eq!(value(rows, "WWN"), "0x5001");
            assert_eq!(value(rows, "Transport"), "usb");
            assert_eq!(value(rows, "Media"), "solid-state");
            assert_eq!(value(rows, "Removable"), "yes");
            assert_eq!(value(rows, "Read-only"), "no");
            assert_eq!(value(rows, "Partition table"), "gpt");
            assert_eq!(value(rows, "System disk"), "no");
        }

        #[test]
        fn disk_section_for_read_only_rotational_system_disk() {
            // Arrange
            let json = r#"{"blockdevices":[{"name":"sdh","kname":"sdh","path":"/dev/sdh","type":"disk","size":5,
                "rota":true,"ro":true,"mountpoints":["/"]}]}"#;
            let roots = parse_devices(json, false).unwrap();
            // Act
            let d = Details::build(&roots[0], &runner_ok(), &FakeSys::new(), false);
            // Assert
            let rows = section_rows(&d, "Disk");
            assert_eq!(value(rows, "Media"), "rotational (HDD)");
            assert_eq!(value(rows, "Read-only"), "yes");
            assert_eq!(value(rows, "System disk"), "YES — protected");
            assert_eq!(value(rows, "Removable"), "no");
            assert_eq!(value(rows, "Serial"), "—");
        }

        #[test]
        fn hotplug_alone_counts_as_removable() {
            // Arrange
            let roots = host();
            // Act
            let d = Details::build(
                find(&roots, "/dev/sdc").unwrap(),
                &runner_ok(),
                &FakeSys::new(),
                false,
            );
            // Assert
            assert_eq!(value(section_rows(&d, "Disk"), "Removable"), "yes");
        }

        #[test]
        fn usb_section_formats_bus_line_and_rows() {
            // Arrange
            let roots = host();
            let dev = find(&roots, "/dev/sdb1").unwrap();
            // Act
            let d = Details::build(dev, &runner_ok(), &usb_sys(), false);
            // Assert
            let usb = d.section("USB").unwrap();
            assert_eq!(
                usb.intro,
                ["Bus 001 Device 004: ID 0951:1666 Kingston DataTraveler"]
            );
            assert_eq!(value(&usb.rows, "Speed"), "480 Mb/s  (USB 2.10)");
            assert_eq!(value(&usb.rows, "Driver"), "usb-storage");
            assert_eq!(value(&usb.rows, "Serial"), "0123456789");
        }

        #[test]
        fn no_usb_section_for_a_non_usb_disk() {
            // Arrange
            let roots = host();
            // Act
            let d = Details::build(&roots[0], &runner_ok(), &usb_sys(), false);
            // Assert
            assert!(d.section("USB").is_none());
        }

        #[test]
        fn partitions_section_lists_the_whole_disk_with_indent() {
            // Arrange
            let roots = host();
            let dev = find(&roots, "/dev/sdb1").unwrap();
            // Act
            let d = Details::build(dev, &runner_ok(), &FakeSys::new(), false);
            // Assert
            let p = d.section("Partitions").unwrap();
            assert_eq!(p.rows.len(), 2);
            assert_eq!(p.rows[0].0, "sdb1");
            assert_eq!(p.rows[1].0, "  cryptic-vaults_sdb1");
            assert_eq!(
                p.rows[0].1,
                format!(
                    "{:>7}  {:<12}{:<11}{}",
                    human(Some(31913934848)),
                    "crypto_LUKS",
                    "vault-disk",
                    ""
                )
            );
            assert!(p.rows[1].1.ends_with("/run/media/ann/vault"));
            assert!(p.rows[1]
                .1
                .contains(&format!("{:<12}{:<11}", "ext4", "vault")));
        }

        #[test]
        fn partitions_header_and_lines_are_aligned_text() {
            // Arrange
            let roots = host();
            let dev = find(&roots, "/dev/nvme0n1").unwrap();
            // Act
            let d = Details::build(dev, &runner_ok(), &FakeSys::new(), false);
            // Assert
            let lines = d.section("Partitions").unwrap().lines();
            assert_eq!(
                lines[0],
                format!(
                    "  {:<14}{:>7}  {:<12}{:<11}{}",
                    "NAME", "SIZE", "FSTYPE", "LABEL", "MOUNT"
                )
            );
            assert_eq!(
                lines[1],
                format!(
                    "  {:<14}{:>7}  {:<12}{:<11}{}",
                    "nvme0n1p1", "512.0M", "vfat", "EFI", "/boot/efi"
                )
            );
        }

        #[test]
        fn long_labels_are_cut_to_ten_and_blank_fstype_is_a_dash() {
            // Arrange
            let json = r#"{"blockdevices":[{"name":"d","kname":"d","path":"/dev/d","type":"disk","size":1,
                "children":[{"name":"d1","kname":"d1","path":"/dev/d1","type":"part","size":1,"label":"ABCDEFGHIJKLMNOP"}]}]}"#;
            let roots = parse_devices(json, false).unwrap();
            // Act
            let d = Details::build(&roots[0], &runner_ok(), &FakeSys::new(), false);
            // Assert
            let v = &d.section("Partitions").unwrap().rows[0].1;
            assert_eq!(v, &format!("{:>7}  {:<12}{:<11}", "1B", "—", "ABCDEFGHIJ"));
        }

        #[test]
        fn disk_without_children_has_no_partitions_section() {
            // Arrange
            let roots = host();
            // Act
            let d = Details::build(
                find(&roots, "/dev/sdc").unwrap(),
                &runner_ok(),
                &FakeSys::new(),
                false,
            );
            // Assert
            assert!(d.section("Partitions").is_none());
        }

        #[test]
        fn luks_header_for_luks_device_and_for_mapper_parent_only() {
            // Arrange
            let roots = host();
            let runner = runner_ok().always(&["cryptsetup"], Output::ok("Version:  2\n"));
            // Act
            let luks = Details::build(
                find(&roots, "/dev/sda1").unwrap(),
                &runner,
                &FakeSys::new(),
                false,
            );
            let mapper = Details::build(
                find(&roots, "/dev/mapper/cryptic-vaults_sdb1").unwrap(),
                &runner,
                &FakeSys::new(),
                false,
            );
            let plain = Details::build(
                find(&roots, "/dev/nvme0n1p3").unwrap(),
                &runner,
                &FakeSys::new(),
                false,
            );
            // Assert
            assert_eq!(
                luks.section("LUKS header").unwrap().title,
                "LUKS header  /dev/sda1"
            );
            assert_eq!(luks.section("LUKS header").unwrap().intro, ["Version:  2"]);
            assert_eq!(
                mapper.section("LUKS header").unwrap().title,
                "LUKS header  /dev/sdb1"
            );
            assert!(plain.section("LUKS header").is_none());
            assert_eq!(
                runner
                    .argvs()
                    .iter()
                    .filter(|a| a[0] == "cryptsetup")
                    .count(),
                2
            );
        }

        #[test]
        fn crypt_whose_parent_is_not_luks_has_no_header() {
            // Arrange
            let json = r#"{"blockdevices":[{"name":"d","kname":"d","path":"/dev/d","type":"disk","size":1,
                "children":[{"name":"m","kname":"m","path":"/dev/m","type":"crypt","size":1}]}]}"#;
            let roots = parse_devices(json, false).unwrap();
            // Act
            let d = Details::build(&roots[0].children[0], &runner_ok(), &FakeSys::new(), false);
            // Assert
            assert!(d.section("LUKS header").is_none());
        }

        #[test]
        fn luks_section_prints_dump_lines_with_two_space_indent() {
            // Arrange
            let roots = host();
            let runner = runner_ok().always(&["cryptsetup"], Output::fail(1, "no luks"));
            // Act
            let d = Details::build(
                find(&roots, "/dev/sda1").unwrap(),
                &runner,
                &FakeSys::new(),
                false,
            );
            // Assert
            assert_eq!(d.section("LUKS header").unwrap().lines(), ["  no luks"]);
        }

        #[test]
        fn health_section_is_last_and_prints_padded_keys() {
            // Arrange
            let roots = host();
            // Act
            let d = Details::build(
                find(&roots, "/dev/sdc").unwrap(),
                &runner_ok(),
                &FakeSys::new(),
                false,
            );
            // Assert
            let last = d.sections.last().unwrap();
            assert_eq!(last.title, "Health");
            assert_eq!(last.lines()[0], format!("  {:<18}PASSED", "SMART"));
        }

        #[test]
        fn macos_build_makes_no_smartctl_call_and_says_so() {
            // Arrange
            let roots = host();
            let runner = FakeRunner::new();
            // Act
            let d = Details::build(
                find(&roots, "/dev/sdc").unwrap(),
                &runner,
                &FakeSys::new(),
                true,
            );
            // Assert
            assert_eq!(
                value(&d.section("Health").unwrap().rows, "SMART"),
                "not available on macOS"
            );
            assert!(runner.argvs().iter().all(|a| a[0] != "smartctl"));
        }
    }

    mod section {
        use super::*;

        #[test]
        fn lines_print_intro_then_padded_rows() {
            // Arrange
            let mut s = Section::new("T", 6);
            s.intro.push("head".into());
            s.kv("k", "v");
            s.kv("long", "");
            // Act
            let lines = s.lines();
            // Assert
            assert_eq!(lines, ["  head", "  k     v", "  long  —"]);
        }
    }
}
