//! Handing a stick to the VM and taking it back: the raw disk node, then QEMU's monitor.

use std::path::Path;

use serde_json::{json, Value};

use crate::access;
use crate::bridge::Bridge;
use crate::config;
use crate::diskutil;
use crate::error::Error;
use crate::identity::QemuProps;
use crate::qmp::Qmp;

/// The QEMU node and device id of a disk.
pub fn node_name(disk: &str) -> String {
    format!("{}{disk}", config::HOT_PLUG_NODE_PREFIX)
}

pub fn raw_device(disk: &str) -> String {
    format!("{}{disk}", config::RAW_DEVICE_PREFIX)
}

/// `blockdev-add` arguments: the raw device as a block node.
pub fn blockdev_add_args(disk: &str) -> Value {
    json!({
        "driver": "raw",
        "node-name": node_name(disk),
        "file": {"driver": "host_device", "filename": raw_device(disk)},
    })
}

/// `device_add` arguments: a SCSI disk on the VM's bus with the stick's own identity and sector size.
pub fn device_add_args(disk: &str, qemu: &QemuProps) -> Value {
    json!({
        "driver": config::SCSI_DRIVER,
        "bus": config::SCSI_BUS,
        "drive": node_name(disk),
        "id": node_name(disk),
        "vendor": qemu.vendor,
        "product": qemu.product,
        "serial": qemu.serial,
        "logical_block_size": qemu.logical_block_size,
        "physical_block_size": qemu.physical_block_size,
        "rotation_rate": qemu.rotation_rate,
    })
}

/// Whether `query-block`'s answer still lists a device whose id ends with `node`.
fn still_attached(blocks: &Value, node: &str) -> bool {
    blocks.as_array().is_some_and(|list| {
        list.iter().any(|b| {
            b.get("qdev")
                .and_then(Value::as_str)
                .is_some_and(|q| q.ends_with(node))
        })
    })
}

impl Bridge {
    /// Takes the disk from macOS and gives it to the VM. When macOS refuses raw access (Full Disk Access), the
    /// drive stays on the Mac with an error the TUI shows; Load in the drives pane retries.
    pub fn plug(&mut self, disk: &str) -> Result<(), Error> {
        let host = self.host.clone();
        diskutil::unmount_disk(&host, disk)?; // it's Cryptic Vaults' now
        let node = raw_device(disk);
        // QEMU runs as the user: the node is theirs until unplug or replug.
        if let Err(e) = host
            .fs
            .chown(Path::new(&node), Some(host.session.user.uid), None)
        {
            if e.kind() != std::io::ErrorKind::PermissionDenied {
                return Err(Error::io(format!("changing the owner of {node}"), e));
            }
            let advice = access::denied_message_now(&host);
            host.log.write(&format!("bridge: {e:?} — {advice}"));
            if let Some(drive) = self.info.get_mut(disk) {
                drive.error = Some(advice);
            }
            return Ok(());
        }
        self.chowned.insert(disk.to_string());
        if let Err(e) = self.attach(disk) {
            // The node must not stay the user's: give it back, whatever went wrong.
            if let Err(restore) = self.give_back(disk) {
                host.log.write(&format!("bridge: {restore}"));
            }
            return Err(e);
        }
        self.disks.insert(disk.to_string());
        Ok(())
    }

    /// The QEMU side of a plug, once the node belongs to the user.
    fn attach(&mut self, disk: &str) -> Result<(), Error> {
        let host = self.host.clone();
        let Some(drive) = self.info.get_mut(disk) else {
            return Err(Error::Other(format!("{disk} is not a known drive")));
        };
        drive.error = None;
        let qemu = drive.identity.qemu.clone();
        let mut qmp = Qmp::open(host.qmp.as_ref())?;
        qmp.cmd("blockdev-add", blockdev_add_args(disk))?;
        if let Err(e) = qmp.cmd("device_add", device_add_args(disk, &qemu)) {
            // Don't leave the block node behind: a retry would fail on its name.
            let _ = qmp.cmd("blockdev-del", json!({"node-name": node_name(disk)}));
            return Err(e.into());
        }
        Ok(())
    }

    /// Makes root the owner of the raw node again (when it is still there). Only root changed it, so only root
    /// changes it back.
    pub fn give_back(&mut self, disk: &str) -> Result<(), Error> {
        let host = self.host.clone();
        let device = raw_device(disk);
        let result = if host.session.is_root && host.fs.exists(Path::new(&device)) {
            host.fs
                .chown(Path::new(&device), Some(0), None)
                .map_err(|e| Error::io(format!("changing the owner of {device}"), e))
        } else {
            Ok(())
        };
        if result.is_ok() {
            self.chowned.remove(disk);
        }
        result
    }

    /// Detaches the disk from the VM (device_del finishes asynchronously, so it waits up to 5 s) and gives the
    /// node back to root. A monitor that says no or hangs up is not an error here.
    pub fn unplug(&mut self, disk: &str) -> Result<(), Error> {
        let host = self.host.clone();
        let node = node_name(disk);
        let outcome = Qmp::open(host.qmp.as_ref())
            .map_err(Error::from)
            .and_then(|mut qmp| {
                let detached = (|| {
                    qmp.cmd("device_del", json!({"id": node}))?;
                    for _ in 0..config::UNPLUG_POLLS {
                        if !still_attached(&qmp.cmd("query-block", json!({}))?, &node) {
                            break;
                        }
                        host.clock.sleep(config::UNPLUG_POLL_INTERVAL);
                    }
                    qmp.cmd("blockdev-del", json!({"node-name": node}))
                })();
                match detached {
                    Err(e) if !e.is_runtime() => Err(e.into()),
                    _ => Ok(()),
                }
            });
        // Whatever the monitor said, the node goes back to root.
        let restored = self.give_back(disk);
        match (outcome, restored) {
            (Err(e), Err(restore)) => {
                host.log.write(&format!("bridge: {restore}"));
                return Err(e);
            }
            (Err(e), Ok(())) => return Err(e),
            (Ok(()), Err(restore)) => return Err(restore),
            (Ok(()), Ok(())) => {}
        }
        self.disks.remove(disk);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::io::ErrorKind;

    use cryptic_vaults_core::runner::FakeRunner;
    use cryptic_vaults_core::secret::Secret;

    use super::*;
    use crate::bridge::Drive;
    use crate::diskutil::DiskInfo;
    use crate::identity::build_identity;
    use crate::testkit::{FakeFs, FakeQmp, Kit};

    fn stick_bridge(kit: &Kit, block: u64) -> Bridge {
        let info = DiskInfo {
            media_name: "Flash Drive".into(),
            size: 64,
            block_size: block,
        };
        let owner = crate::ioreg::UsbOwner {
            serial: "SER1".into(),
            vendor: Some("SanDisk".into()),
        };
        let mut b = Bridge::new(kit.host.clone(), Secret::from_string("pw".into()));
        b.info.insert(
            "disk4".into(),
            Drive {
                identity: build_identity(&info, Some(&owner)),
                error: None,
            },
        );
        b
    }

    mod plug {
        use super::*;

        #[test]
        fn unmounts_chowns_and_adds_block_node_then_device_with_the_sticks_identity() {
            // Arrange
            let kit = Kit::new(FakeRunner::new());
            let mut b = stick_bridge(&kit, 512);
            // Act
            let r = b.plug("disk4");
            // Assert
            assert!(r.is_ok(), "{r:?}");
            assert!(b.disks.contains("disk4"));
            assert_eq!(
                kit.runner.argvs()[0],
                ["/usr/sbin/diskutil", "unmountDisk", "disk4"]
            );
            assert_eq!(kit.fs.ops(), ["chown /dev/rdisk4 Some(501) None"]);
            assert_eq!(
                kit.qmp.commands(),
                ["qmp_capabilities", "blockdev-add", "device_add"]
            );
            assert_eq!(
                kit.qmp.request_of("blockdev-add"),
                Some(json!({"execute": "blockdev-add", "arguments": {
                    "driver": "raw", "node-name": "c_disk4",
                    "file": {"driver": "host_device", "filename": "/dev/rdisk4"}}}))
            );
            assert_eq!(
                kit.qmp.request_of("device_add"),
                Some(json!({"execute": "device_add", "arguments": {
                    "driver": "scsi-hd", "bus": "scsi0.0", "drive": "c_disk4", "id": "c_disk4",
                    "vendor": "SanDisk", "product": "Flash Drive", "serial": "SER1",
                    "logical_block_size": 512, "physical_block_size": 512, "rotation_rate": 1}}))
            );
        }

        #[test]
        fn four_k_drive_reaches_qemu_with_4096_block_sizes() {
            // Arrange
            let kit = Kit::new(FakeRunner::new());
            let mut b = stick_bridge(&kit, 4096);
            // Act
            let _ = b.plug("disk4");
            // Assert
            let args = kit
                .qmp
                .request_of("device_add")
                .map(|r| r["arguments"].clone())
                .unwrap_or_default();
            assert_eq!(
                (&args["logical_block_size"], &args["physical_block_size"]),
                (&json!(4096), &json!(4096))
            );
        }

        #[test]
        fn macos_refusal_keeps_the_drive_on_the_mac_with_an_error_and_a_log_line() {
            // Arrange
            let fs = FakeFs::new().failing_kind("chown", ErrorKind::PermissionDenied);
            let kit = Kit::with_fs(FakeRunner::new(), fs);
            let mut b = stick_bridge(&kit, 512);
            // Act
            let r = b.plug("disk4");
            // Assert
            assert!(r.is_ok());
            assert!(b.disks.is_empty());
            assert_eq!(kit.qmp.connections(), 0);
            let error = b.info["disk4"].error.clone().unwrap_or_default();
            assert!(error.starts_with("macOS denied access to the drive."));
            assert!(kit.log_text().contains(&format!("— {error}")));
        }

        #[test]
        fn a_later_success_clears_the_error() {
            // Arrange
            let kit = Kit::new(FakeRunner::new());
            let mut b = stick_bridge(&kit, 512);
            if let Some(d) = b.info.get_mut("disk4") {
                d.error = Some("old".into());
            }
            // Act
            let _ = b.plug("disk4");
            // Assert
            assert_eq!(b.info["disk4"].error, None);
        }

        #[test]
        fn other_chown_failures_are_errors() {
            // Arrange
            let fs = FakeFs::new().failing_kind("chown", ErrorKind::NotFound);
            let kit = Kit::with_fs(FakeRunner::new(), fs);
            let mut b = stick_bridge(&kit, 512);
            // Act
            let r = b.plug("disk4");
            // Assert
            assert!(matches!(r, Err(ref e) if !e.is_permission()));
            assert!(b.disks.is_empty());
        }

        #[test]
        fn device_add_refused_removes_the_block_node_and_reports() {
            // Arrange
            let qmp = FakeQmp::new().failing("device_add", "Bus not found");
            let kit = Kit::with_fs_qmp(FakeRunner::new(), FakeFs::new(), qmp);
            let mut b = stick_bridge(&kit, 512);
            // Act
            let r = b.plug("disk4");
            // Assert
            assert_eq!(
                r.err().map(|e| e.to_string()).as_deref(),
                Some("device_add: Bus not found")
            );
            assert!(b.disks.is_empty());
            assert_eq!(
                kit.qmp.commands().last().map(String::as_str),
                Some("blockdev-del")
            );
        }

        #[test]
        fn blockdev_add_refused_is_an_error_and_nothing_is_attached() {
            // Arrange
            let qmp = FakeQmp::new().failing("blockdev-add", "Could not open '/dev/rdisk4'");
            let kit = Kit::with_fs_qmp(FakeRunner::new(), FakeFs::new(), qmp);
            let mut b = stick_bridge(&kit, 512);
            // Act
            let r = b.plug("disk4");
            // Assert
            assert!(r.is_err());
            assert!(b.disks.is_empty());
            assert!(!kit.qmp.commands().contains(&"device_add".to_string()));
        }

        #[test]
        fn every_failure_after_the_chown_gives_the_node_back_to_root() {
            // Arrange
            let cases = [
                FakeQmp::new().failing("blockdev-add", "no"),
                FakeQmp::new().failing("device_add", "no"),
                FakeQmp::new().refusing(ErrorKind::ConnectionRefused),
            ];
            for qmp in cases {
                let fs = FakeFs::new().with_file("/dev/rdisk4", "");
                let kit = Kit::with_fs_qmp(FakeRunner::new(), fs, qmp);
                let mut b = stick_bridge(&kit, 512);
                // Act
                let r = b.plug("disk4");
                // Assert
                assert!(r.is_err());
                assert_eq!(
                    kit.fs.ops(),
                    [
                        "chown /dev/rdisk4 Some(501) None",
                        "chown /dev/rdisk4 Some(0) None"
                    ]
                );
                assert!(b.chowned.is_empty());
            }
        }

        #[test]
        fn a_drive_that_is_not_known_gives_the_node_back() {
            // Arrange
            let fs = FakeFs::new().with_file("/dev/rdisk4", "");
            let kit = Kit::with_fs(FakeRunner::new(), fs);
            let mut b = stick_bridge(&kit, 512);
            b.info.clear();
            // Act
            let r = b.plug("disk4");
            // Assert
            assert!(r.is_err());
            assert_eq!(
                kit.fs.ops().last().map(String::as_str),
                Some("chown /dev/rdisk4 Some(0) None")
            );
        }

        #[test]
        fn a_successful_plug_keeps_the_node_listed_as_handed_over() {
            // Arrange
            let kit = Kit::new(FakeRunner::new());
            let mut b = stick_bridge(&kit, 512);
            // Act
            let r = b.plug("disk4");
            // Assert
            assert!(r.is_ok());
            assert!(b.chowned.contains("disk4"));
        }

        #[test]
        fn monitor_unreachable_is_an_error() {
            // Arrange
            let qmp = FakeQmp::new().refusing(ErrorKind::ConnectionRefused);
            let kit = Kit::with_fs_qmp(FakeRunner::new(), FakeFs::new(), qmp);
            let mut b = stick_bridge(&kit, 512);
            // Act
            let r = b.plug("disk4");
            // Assert
            assert!(r.is_err() && b.disks.is_empty());
        }
    }

    mod unplug {
        use super::*;

        fn plugged(kit: &Kit) -> Bridge {
            let mut b = stick_bridge(kit, 512);
            b.disks.insert("disk4".into());
            b
        }

        #[test]
        fn deletes_the_device_waits_for_it_to_go_then_deletes_the_node_and_gives_the_node_back() {
            // Arrange
            let qmp = FakeQmp::new().replying(
                "query-block",
                json!([{"qdev": "/machine/peripheral/c_disk4"}]),
            );
            let fs = FakeFs::new().with_file("/dev/rdisk4", "");
            let kit = Kit::with_fs_qmp(FakeRunner::new(), fs, qmp);
            let mut b = plugged(&kit);
            // Act
            let r = b.unplug("disk4");
            // Assert (the device never leaves in this script: all 50 polls are used up)
            assert!(r.is_ok(), "{r:?}");
            assert!(b.disks.is_empty());
            assert_eq!(kit.clock.sleeps(), 50);
            assert_eq!(
                kit.qmp.commands().last().map(String::as_str),
                Some("blockdev-del")
            );
            assert_eq!(
                kit.qmp.request_of("device_del"),
                Some(json!({"execute": "device_del", "arguments": {"id": "c_disk4"}}))
            );
            assert_eq!(kit.fs.ops(), ["chown /dev/rdisk4 Some(0) None"]);
        }

        #[test]
        fn stops_polling_as_soon_as_the_device_is_gone() {
            // Arrange
            let qmp = FakeQmp::new()
                .replying("query-block", json!([{"qdev": "c_disk4"}]))
                .replying("query-block", json!([{"qdev": "c_disk9"}, {"device": "x"}]));
            let kit = Kit::with_fs_qmp(FakeRunner::new(), FakeFs::new(), qmp);
            let mut b = plugged(&kit);
            // Act
            let r = b.unplug("disk4");
            // Assert
            assert!(r.is_ok());
            assert_eq!(kit.clock.sleeps(), 1);
            let polls = kit
                .qmp
                .commands()
                .iter()
                .filter(|c| *c == "query-block")
                .count();
            assert_eq!(polls, 2);
        }

        #[test]
        fn monitor_refusal_is_swallowed_and_the_disk_is_forgotten() {
            // Arrange
            let qmp = FakeQmp::new().failing("device_del", "Device 'c_disk4' not found");
            let kit = Kit::with_fs_qmp(FakeRunner::new(), FakeFs::new(), qmp);
            let mut b = plugged(&kit);
            // Act
            let r = b.unplug("disk4");
            // Assert
            assert!(r.is_ok());
            assert!(b.disks.is_empty());
        }

        #[test]
        fn hangup_is_swallowed() {
            // Arrange
            let qmp = FakeQmp::new().closing_at("device_del");
            let kit = Kit::with_fs_qmp(FakeRunner::new(), FakeFs::new(), qmp);
            let mut b = plugged(&kit);
            // Act / Assert
            assert!(b.unplug("disk4").is_ok());
        }

        #[test]
        fn garbage_from_the_monitor_is_an_error_and_the_disk_stays_listed() {
            // Arrange
            let qmp = FakeQmp::new().garbage_at("device_del");
            let kit = Kit::with_fs_qmp(FakeRunner::new(), FakeFs::new(), qmp);
            let mut b = plugged(&kit);
            // Act
            let r = b.unplug("disk4");
            // Assert
            assert!(r.is_err());
            assert!(b.disks.contains("disk4"));
        }

        #[test]
        fn failures_of_the_monitor_still_give_the_node_back_to_root() {
            // Arrange
            let cases = [
                FakeQmp::new().garbage_at("device_del"),
                FakeQmp::new().refusing(ErrorKind::NotFound),
            ];
            for qmp in cases {
                let fs = FakeFs::new().with_file("/dev/rdisk4", "");
                let kit = Kit::with_fs_qmp(FakeRunner::new(), fs, qmp);
                let mut b = plugged(&kit);
                b.chowned.insert("disk4".into());
                // Act
                let r = b.unplug("disk4");
                // Assert
                assert!(r.is_err() && b.disks.contains("disk4"));
                assert_eq!(kit.fs.ops(), ["chown /dev/rdisk4 Some(0) None"]);
                assert!(b.chowned.is_empty());
            }
        }

        #[test]
        fn a_failed_give_back_does_not_hide_the_monitor_error() {
            // Arrange
            let qmp = FakeQmp::new().garbage_at("device_del");
            let fs = FakeFs::new().with_file("/dev/rdisk4", "").failing("chown");
            let kit = Kit::with_fs_qmp(FakeRunner::new(), fs, qmp);
            let mut b = plugged(&kit);
            // Act
            let r = b.unplug("disk4");
            // Assert
            assert!(matches!(r, Err(Error::Qmp(_))));
            assert!(kit.log_text().contains("changing the owner of /dev/rdisk4"));
        }

        #[test]
        fn unreachable_monitor_is_an_error() {
            // Arrange
            let qmp = FakeQmp::new().refusing(ErrorKind::NotFound);
            let kit = Kit::with_fs_qmp(FakeRunner::new(), FakeFs::new(), qmp);
            let mut b = plugged(&kit);
            // Act / Assert
            assert!(b.unplug("disk4").is_err());
            assert!(b.disks.contains("disk4"));
        }

        #[test]
        fn node_that_is_gone_is_not_chowned() {
            // Arrange
            let kit = Kit::new(FakeRunner::new());
            let mut b = plugged(&kit);
            // Act
            let _ = b.unplug("disk4");
            // Assert
            assert!(kit.fs.ops().is_empty());
        }

        #[test]
        fn not_root_does_not_chown() {
            // Arrange
            let fs = FakeFs::new().with_file("/dev/rdisk4", "");
            let kit = Kit::build(FakeRunner::new(), fs, FakeQmp::new(), |s| s.is_root = false);
            let mut b = plugged(&kit);
            // Act
            let _ = b.unplug("disk4");
            // Assert
            assert!(kit.fs.ops().is_empty());
        }
    }

    mod names {
        use super::*;

        #[test]
        fn node_and_raw_device_names() {
            // Arrange / Act / Assert
            assert_eq!(node_name("disk4"), "c_disk4");
            assert_eq!(raw_device("disk4"), "/dev/rdisk4");
        }

        #[test]
        fn still_attached_matches_the_end_of_the_qdev_only() {
            // Arrange
            let blocks = json!([{"qdev": "/machine/peripheral/c_disk4/x"}, {"qdev": null}, {}]);
            let hit = json!([{"qdev": "/machine/peripheral/c_disk4"}]);
            // Act / Assert
            assert!(!still_attached(&blocks, "c_disk4"));
            assert!(still_attached(&hit, "c_disk4"));
            assert!(!still_attached(&json!("nope"), "c_disk4"));
        }
    }
}
