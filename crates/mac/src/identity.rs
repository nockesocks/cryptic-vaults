//! A stick's identity: its name, size and the vendor, product and serial the VM shows for it. Inside the VM the
//! stick is a plain SCSI disk, so the wrapper passes what macOS knows about it.

use crate::config;
use crate::diskutil::{self, DiskInfo};
use crate::error::Error;
use crate::host::Host;
use crate::ioreg::{self, UsbOwner};

/// The properties of the `scsi-hd` device QEMU creates for the stick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QemuProps {
    pub vendor: String,
    pub product: String,
    pub serial: String,
    /// The drive's real sector size: macOS refuses raw reads that are not whole sectors, so a 4096-byte-sector
    /// drive shown as 512 fails ext4's superblock read and its partition table is written in units macOS
    /// does not read.
    pub logical_block_size: u64,
    pub physical_block_size: u64,
    pub rotation_rate: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    /// The USB serial number (else a hash of name and size): how `drives.json` remembers the stick.
    pub id: String,
    pub name: String,
    pub size: u64,
    pub qemu: QemuProps,
}

fn first_chars(text: &str, count: usize) -> String {
    text.chars().take(count).collect()
}

/// Letters, digits (any script), `_`, `.` and `-` only: a serial number becomes part of a file key and a QEMU id.
fn sanitize_serial(serial: &str) -> String {
    let clean: String = serial
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '-'))
        .collect();
    first_chars(&clean, config::DRIVE_ID_MAX_CHARS)
}

/// A hash of name and size, for a stick that has no serial number (two identical no-name sticks count as one
/// drive). SHA-1 here only makes a short stable label; nothing depends on it being collision-proof.
fn fallback_id(name: &str, size: u64) -> String {
    let digest = sha1_smol::Sha1::from(format!("{name}{size}").as_bytes())
        .digest()
        .to_string();
    format!(
        "{}{}",
        config::DRIVE_ID_FALLBACK_PREFIX,
        first_chars(&digest, config::DRIVE_ID_FALLBACK_HEX_CHARS)
    )
}

/// Puts the identity together from what `diskutil` and `ioreg` said.
pub fn build_identity(info: &DiskInfo, owner: Option<&UsbOwner>) -> Identity {
    let mut name = if info.media_name.is_empty() {
        config::DEFAULT_DRIVE_NAME.to_string()
    } else {
        info.media_name.clone()
    };
    let (mut vendor, mut product) = match name.split_once(' ') {
        Some((v, p)) => (v.to_string(), p.to_string()),
        None => (name.clone(), String::new()),
    };
    // macOS's media name often leaves the maker out ("USB Flash Drive")
    if let Some(usb_vendor) = owner.and_then(|o| o.vendor.as_deref()) {
        product = name.clone();
        vendor = usb_vendor.to_string();
        if !name.starts_with(usb_vendor) {
            name = format!("{usb_vendor} {name}");
        }
    }
    let serial = owner.map_or("", |o| o.serial.as_str());
    let mut id = sanitize_serial(serial);
    if id.is_empty() {
        id = fallback_id(&name, info.size);
    }
    let product = if product.is_empty() {
        name.clone()
    } else {
        product
    };
    let vendor = if vendor.is_empty() {
        config::DEFAULT_QEMU_VENDOR.to_string()
    } else {
        vendor
    };
    Identity {
        qemu: QemuProps {
            vendor: first_chars(&vendor, config::QEMU_VENDOR_MAX_CHARS),
            product: first_chars(&product, config::QEMU_PRODUCT_MAX_CHARS),
            serial: id.clone(),
            logical_block_size: info.block_size,
            physical_block_size: info.block_size,
            rotation_rate: config::QEMU_ROTATION_RATE,
        },
        id,
        name,
        size: info.size,
    }
}

/// Asks macOS about the stick and builds its identity.
pub fn usb_identity(host: &Host, disk: &str) -> Result<Identity, Error> {
    let info = diskutil::info(host, disk)?;
    let tree = ioreg::usb_tree(host)?;
    let owner = ioreg::find_usb_owner(&tree, disk);
    Ok(build_identity(&info, owner.as_ref()))
}

#[cfg(test)]
mod tests {
    use cryptic_vaults_core::runner::{FakeRunner, Output};

    use super::*;
    use crate::diskutil::fixtures;
    use crate::testkit::Kit;

    fn info(name: &str, size: u64, block: u64) -> DiskInfo {
        DiskInfo {
            media_name: name.into(),
            size,
            block_size: block,
        }
    }

    fn owner(serial: &str, vendor: Option<&str>) -> UsbOwner {
        UsbOwner {
            serial: serial.into(),
            vendor: vendor.map(str::to_string),
        }
    }

    mod build_identity {
        use super::*;

        #[test]
        fn serial_becomes_the_id_and_the_vendor_is_put_in_front_of_the_name() {
            // Arrange
            let i = info("Flash Drive", 32_000_000_000, 512);
            // Act
            let id = build_identity(&i, Some(&owner("0123ABC", Some("SanDisk"))));
            // Assert
            assert_eq!(id.id, "0123ABC");
            assert_eq!(id.name, "SanDisk Flash Drive");
            assert_eq!(id.qemu.vendor, "SanDisk");
            assert_eq!(id.qemu.product, "Flash Drive");
            assert_eq!(id.qemu.serial, "0123ABC");
            assert_eq!(id.size, 32_000_000_000);
        }

        #[test]
        fn name_that_already_starts_with_the_vendor_is_kept() {
            // Arrange
            let i = info("SanDisk Ultra", 1, 512);
            // Act
            let id = build_identity(&i, Some(&owner("S", Some("SanDisk"))));
            // Assert
            assert_eq!(id.name, "SanDisk Ultra");
            assert_eq!(id.qemu.product, "SanDisk Ultra");
        }

        #[test]
        fn four_k_sectors_reach_both_block_sizes() {
            // Arrange
            let i = info("Portable SSD", 1_000_000_000_000, 4096);
            // Act
            let id = build_identity(&i, Some(&owner("S", None)));
            // Assert
            assert_eq!(
                (id.qemu.logical_block_size, id.qemu.physical_block_size),
                (4096, 4096)
            );
            assert_eq!(id.qemu.rotation_rate, 1);
        }

        #[test]
        fn no_serial_uses_x_and_a_hash_of_name_and_size() {
            // Arrange
            let i = info("USB Flash Drive", 8_000_000_000, 512);
            // Act
            let a = build_identity(&i, None);
            let b = build_identity(&i, None);
            let other = build_identity(&info("USB Flash Drive", 16_000_000_000, 512), None);
            // Assert
            assert!(a.id.starts_with('x') && a.id.len() == 17);
            assert!(a.id[1..].chars().all(|c| c.is_ascii_hexdigit()));
            assert_eq!(a.id, b.id);
            assert_ne!(a.id, other.id);
            assert_eq!(a.qemu.serial, a.id);
        }

        #[test]
        fn fallback_hash_is_the_first_16_hex_digits_of_sha1_of_name_and_size() {
            // Arrange
            let i = info("abc", 0, 512);
            // Act
            let id = build_identity(&i, None);
            // Assert  (sha1("abc0") = a98a3de1…)
            let expected = sha1_smol::Sha1::from(b"abc0".as_slice())
                .digest()
                .to_string();
            assert_eq!(id.id, format!("x{}", &expected[..16]));
        }

        #[test]
        fn serial_is_cleaned_and_cut_to_36_characters() {
            // Arrange
            let i = info("Disk", 1, 512);
            let serial = format!("AB CD/EF;{}", "9".repeat(60));
            // Act
            let id = build_identity(&i, Some(&owner(&serial, None)));
            // Assert
            assert_eq!(id.id.chars().count(), 36);
            assert!(id.id.starts_with("ABCDEF9"));
        }

        #[test]
        fn serial_of_only_junk_falls_back_to_the_hash() {
            // Arrange
            let i = info("Disk", 1, 512);
            // Act
            let id = build_identity(&i, Some(&owner("  /;", None)));
            // Assert
            assert!(id.id.starts_with('x'));
        }

        #[test]
        fn empty_media_name_is_usb_drive() {
            // Arrange
            let i = info("", 5, 512);
            // Act
            let id = build_identity(&i, None);
            // Assert
            assert_eq!(id.name, "USB drive");
            assert_eq!(id.qemu.vendor, "USB");
            assert_eq!(id.qemu.product, "drive");
        }

        #[test]
        fn single_word_name_is_vendor_and_product() {
            // Arrange
            let i = info("Cruzer", 5, 512);
            // Act
            let id = build_identity(&i, None);
            // Assert
            assert_eq!(
                (id.qemu.vendor.as_str(), id.qemu.product.as_str()),
                ("Cruzer", "Cruzer")
            );
        }

        #[test]
        fn qemu_vendor_and_product_are_cut_by_characters() {
            // Arrange
            let i = info("Überlangername Produktbezeichnung-sehr-lang", 5, 512);
            // Act
            let id = build_identity(&i, None);
            // Assert
            assert_eq!(id.qemu.vendor.chars().count(), 8);
            assert_eq!(id.qemu.product.chars().count(), 16);
            assert_eq!(id.qemu.vendor, "Überlang");
        }
    }

    mod usb_identity {
        use super::*;

        #[test]
        fn asks_diskutil_and_ioreg_and_combines_them() {
            // Arrange
            let runner = FakeRunner::new()
                .always(
                    &[config::DISKUTIL, "info"],
                    Output::ok(&fixtures::info("Flash Drive", 64, 4096)),
                )
                .always(
                    &[config::IOREG],
                    Output::ok(&fixtures::ioreg(Some("SER1"), Some("Kingston"), "disk4")),
                );
            let kit = Kit::new(runner);
            // Act
            let id = usb_identity(&kit.host, "disk4");
            // Assert
            let id = id.map_err(|e| e.to_string());
            assert_eq!(id.as_ref().map(|i| i.id.as_str()), Ok("SER1"));
            assert_eq!(
                id.as_ref().map(|i| i.name.as_str()),
                Ok("Kingston Flash Drive")
            );
            assert_eq!(id.map(|i| i.qemu.logical_block_size), Ok(4096));
            assert_eq!(
                kit.runner.argvs()[1],
                [
                    "/usr/sbin/ioreg",
                    "-r",
                    "-c",
                    "IOUSBHostDevice",
                    "-l",
                    "-w0",
                    "-a"
                ]
            );
        }

        #[test]
        fn no_ioreg_answer_means_no_serial() {
            // Arrange
            let runner = FakeRunner::new().always(
                &[config::DISKUTIL, "info"],
                Output::ok(&fixtures::info("USB Flash Drive", 64, 512)),
            );
            let kit = Kit::new(runner);
            // Act
            let id = usb_identity(&kit.host, "disk4");
            // Assert
            assert!(id.map(|i| i.id.starts_with('x')).unwrap_or(false));
        }
    }
}
