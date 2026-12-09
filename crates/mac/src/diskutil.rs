//! What `diskutil` says about the Mac's external disks (property lists), and the two commands that hand a disk
//! over to the VM and back.

use std::collections::BTreeSet;
use std::io::Cursor;

use plist::{Dictionary, Value};

use crate::config;
use crate::error::Error;
use crate::host::Host;

/// The whole-disk names (`disk4`) in the answer of `diskutil list -plist`. A missing key is no disks.
pub fn parse_whole_disks(text: &str) -> Result<BTreeSet<String>, Error> {
    let value = Value::from_reader(Cursor::new(text.as_bytes()))
        .map_err(|e| Error::Other(format!("diskutil list: unreadable answer ({e})")))?;
    let disks = value
        .as_dictionary()
        .and_then(|d| d.get("WholeDisks"))
        .and_then(Value::as_array);
    Ok(disks
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_string())
        .filter(|name| is_disk_name(name))
        .map(str::to_string)
        .collect())
}

/// `disk` and digits (`disk4`): a name that goes into a device path and a QEMU id, so nothing else passes.
pub fn is_disk_name(name: &str) -> bool {
    name.strip_prefix("disk")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Every external physical whole disk, as `diskN`. A failing `diskutil` is an error, never "no disks": the
/// caller would take every drive for pulled.
pub fn external_disks(host: &Host) -> Result<BTreeSet<String>, Error> {
    let argv = [config::DISKUTIL, "list", "-plist", "external", "physical"];
    let out = host.as_root(&argv, config::DISKUTIL_DEADLINE, config::PLIST_MAX_OUTPUT)?;
    if out.code != 0 {
        return Err(Error::Other(format!(
            "diskutil list failed (exit {})",
            out.code
        )));
    }
    if out.stdout.trim().is_empty() {
        return Ok(BTreeSet::new());
    }
    parse_whole_disks(&out.stdout)
}

/// The parts of `diskutil info -plist` that identify a drive.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DiskInfo {
    pub media_name: String,
    pub size: u64,
    pub block_size: u64,
}

/// A non-negative whole number under `key`, else 0.
fn number(dict: &Dictionary, key: &str) -> u64 {
    match dict.get(key) {
        Some(Value::Integer(i)) => i.as_unsigned().unwrap_or(0),
        Some(Value::Real(r)) if *r >= 0.0 => *r as u64,
        _ => 0,
    }
}

/// Reads `diskutil info -plist`. An empty or unreadable answer gives the defaults (no name, size 0, 512-byte
/// sectors), so a stick that vanished mid-scan still gets an identity.
pub fn parse_info(text: &str) -> DiskInfo {
    let value = Value::from_reader(Cursor::new(text.as_bytes())).ok();
    let Some(dict) = value.as_ref().and_then(Value::as_dictionary) else {
        return DiskInfo {
            block_size: config::DEFAULT_BLOCK_SIZE,
            ..DiskInfo::default()
        };
    };
    let size = match number(dict, "TotalSize") {
        0 => number(dict, "Size"),
        total => total,
    };
    let block_size = match number(dict, "DeviceBlockSize") {
        0 => config::DEFAULT_BLOCK_SIZE,
        block => block,
    };
    DiskInfo {
        media_name: dict
            .get("MediaName")
            .and_then(Value::as_string)
            .unwrap_or("")
            .trim()
            .to_string(),
        size,
        block_size,
    }
}

pub fn info(host: &Host, disk: &str) -> Result<DiskInfo, Error> {
    let argv = [config::DISKUTIL, "info", "-plist", disk];
    let out = host.as_root(&argv, config::DISKUTIL_DEADLINE, config::PLIST_MAX_OUTPUT)?;
    Ok(parse_info(&out.stdout))
}

/// Takes the disk away from macOS (it is Cryptic Vaults' now).
pub fn unmount_disk(host: &Host, disk: &str) -> Result<(), Error> {
    host.as_root(
        &[config::DISKUTIL, "unmountDisk", disk],
        config::DISKUTIL_DEADLINE,
        config::MAX_OUTPUT,
    )
    .map(drop)
}

/// Gives the disk back to macOS.
pub fn mount_disk(host: &Host, disk: &str) -> Result<(), Error> {
    host.as_root(
        &[config::DISKUTIL, "mountDisk", disk],
        config::DISKUTIL_DEADLINE,
        config::MAX_OUTPUT,
    )
    .map(drop)
}

#[cfg(test)]
pub(crate) mod fixtures {
    const HEAD: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">";

    pub fn list(disks: &[&str]) -> String {
        let items: String = disks
            .iter()
            .map(|d| format!("<string>{d}</string>"))
            .collect();
        format!("{HEAD}<dict><key>AllDisks</key><array>{items}<string>{0}s1</string></array><key>WholeDisks</key><array>{items}</array></dict></plist>", disks.first().unwrap_or(&"disk0"))
    }

    /// `diskutil info -plist` of a stick: media name, total size and sector size.
    pub fn info(media: &str, total: u64, block: u64) -> String {
        format!("{HEAD}<dict><key>MediaName</key><string>{media}</string><key>TotalSize</key><integer>{total}</integer><key>Size</key><integer>1</integer><key>DeviceBlockSize</key><integer>{block}</integer></dict></plist>")
    }

    /// `ioreg -a` for one USB device with a disk below it; `serial` and `vendor` are the device's keys.
    pub fn ioreg(serial: Option<&str>, vendor: Option<&str>, bsd: &str) -> String {
        let serial = serial
            .map(|s| format!("<key>USB Serial Number</key><string>{s}</string>"))
            .unwrap_or_default();
        let vendor = vendor
            .map(|v| format!("<key>USB Vendor Name</key><string>{v}</string>"))
            .unwrap_or_default();
        format!(
            "{HEAD}<array><dict><key>IORegistryEntryName</key><string>root hub</string><key>IORegistryEntryChildren</key><array>\
             <dict><key>BSD Name</key><string>disk0</string></dict>\
             <dict>{serial}{vendor}<key>IORegistryEntryChildren</key><array><dict><key>IORegistryEntryChildren</key><array>\
             <dict><key>BSD Name</key><string>{bsd}</string></dict></array></dict></array></dict>\
             </array></dict></array></plist>"
        )
    }
}

#[cfg(test)]
mod tests {
    use cryptic_vaults_core::runner::{FakeRunner, Output};

    use super::*;
    use crate::testkit::Kit;

    mod parse_whole_disks {
        use super::*;

        #[test]
        fn reads_the_whole_disks_not_the_partitions() {
            // Arrange
            let text = fixtures::list(&["disk4", "disk5"]);
            // Act
            let disks = parse_whole_disks(&text);
            // Assert
            let names: Vec<String> = disks.map(|d| d.into_iter().collect()).unwrap_or_default();
            assert_eq!(names, ["disk4", "disk5"]);
        }

        #[test]
        fn names_that_are_not_whole_disks_are_dropped() {
            // Arrange
            let text = fixtures::list(&["disk4", "../etc", "disk4s1", "disk", "diskX"]);
            // Act
            let disks = parse_whole_disks(&text);
            // Assert
            assert_eq!(
                disks.map(|d| d.into_iter().collect::<Vec<_>>()).ok(),
                Some(vec!["disk4".to_string()])
            );
        }

        #[test]
        fn missing_key_is_no_disks() {
            // Arrange
            let text = "<plist version=\"1.0\"><dict></dict></plist>";
            // Act / Assert
            assert_eq!(parse_whole_disks(text).map(|d| d.len()).ok(), Some(0));
        }

        #[test]
        fn garbage_is_an_error() {
            // Arrange / Act
            let r = parse_whole_disks("not a plist");
            // Assert
            assert!(matches!(r, Err(Error::Other(m)) if m.contains("diskutil list")));
        }
    }

    mod external_disks {
        use super::*;

        #[test]
        fn asks_diskutil_for_external_physical_disks() {
            // Arrange
            let runner = FakeRunner::new().always(
                &[config::DISKUTIL, "list"],
                Output::ok(&fixtures::list(&["disk4"])),
            );
            let kit = Kit::new(runner);
            // Act
            let disks = external_disks(&kit.host);
            // Assert
            assert_eq!(
                disks.map(|d| d.into_iter().collect::<Vec<_>>()).ok(),
                Some(vec!["disk4".to_string()])
            );
            assert_eq!(
                kit.runner.argvs()[0],
                [
                    "/usr/sbin/diskutil",
                    "list",
                    "-plist",
                    "external",
                    "physical"
                ]
            );
        }

        #[test]
        fn failing_diskutil_is_an_error_not_no_disks() {
            // Arrange
            let runner = FakeRunner::new().always(&[config::DISKUTIL], Output::fail(1, "boom"));
            let kit = Kit::new(runner);
            // Act
            let r = external_disks(&kit.host);
            // Assert
            assert!(matches!(r, Err(Error::Other(m)) if m.contains("exit 1")));
        }

        #[test]
        fn empty_answer_means_no_disks() {
            // Arrange
            let kit = Kit::new(FakeRunner::new());
            // Act / Assert
            assert_eq!(external_disks(&kit.host).map(|d| d.len()).ok(), Some(0));
        }
    }

    mod parse_info {
        use super::*;

        #[test]
        fn reads_name_size_and_sector_size() {
            // Arrange
            let text = fixtures::info("  Flash Drive ", 31_914_983_424, 4096);
            // Act
            let info = parse_info(&text);
            // Assert
            assert_eq!(
                info,
                DiskInfo {
                    media_name: "Flash Drive".into(),
                    size: 31_914_983_424,
                    block_size: 4096
                }
            );
        }

        #[test]
        fn size_falls_back_to_size_and_sector_to_512() {
            // Arrange
            let text = "<plist version=\"1.0\"><dict><key>Size</key><integer>1000</integer></dict></plist>";
            // Act
            let info = parse_info(text);
            // Assert
            assert_eq!(
                (info.size, info.block_size, info.media_name.as_str()),
                (1000, 512, "")
            );
        }

        #[test]
        fn empty_or_unreadable_answer_gives_defaults() {
            // Arrange / Act / Assert
            for text in ["", "garbage", "<plist version=\"1.0\"><array/></plist>"] {
                assert_eq!(
                    parse_info(text),
                    DiskInfo {
                        media_name: String::new(),
                        size: 0,
                        block_size: 512
                    },
                    "{text}"
                );
            }
        }
    }

    mod hand_over {
        use super::*;

        #[test]
        fn unmount_and_mount_disk_run_diskutil_as_root() {
            // Arrange
            let kit = Kit::new(FakeRunner::new());
            // Act
            let a = unmount_disk(&kit.host, "disk4");
            let b = mount_disk(&kit.host, "disk4");
            // Assert
            assert!(a.is_ok() && b.is_ok());
            assert_eq!(
                kit.runner.argvs(),
                [
                    vec!["/usr/sbin/diskutil", "unmountDisk", "disk4"],
                    vec!["/usr/sbin/diskutil", "mountDisk", "disk4"]
                ]
            );
        }
    }
}
