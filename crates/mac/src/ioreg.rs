//! Which USB device a disk hangs off: the walk over `ioreg`'s property list.

use std::io::Cursor;

use plist::{Dictionary, Value};

use crate::config;
use crate::error::Error;
use crate::host::Host;

/// The USB device above a disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsbOwner {
    pub serial: String,
    pub vendor: Option<String>,
}

const SERIAL_KEYS: [&str; 2] = ["USB Serial Number", "kUSBSerialNumberString"];
const VENDOR_KEYS: [&str; 2] = ["USB Vendor Name", "kUSBVendorString"];

/// A non-empty string, or a non-zero number as text.
fn text(value: &Value) -> Option<String> {
    match value {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Integer(i) => i.as_unsigned().filter(|n| *n != 0).map(|n| n.to_string()),
        _ => None,
    }
}

/// The first usable value among `keys`.
fn first_of(dict: &Dictionary, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| dict.get(k).and_then(text))
}

fn walk(node: &Value, disk: &str, usb: Option<UsbOwner>, depth: usize) -> Option<UsbOwner> {
    if depth > config::IOREG_MAX_DEPTH {
        return None;
    }
    match node {
        Value::Dictionary(dict) => {
            let usb = match first_of(dict, &SERIAL_KEYS) {
                Some(serial) => Some(UsbOwner {
                    serial,
                    vendor: first_of(dict, &VENDOR_KEYS),
                }),
                None => usb,
            };
            if dict.get("BSD Name").and_then(Value::as_string) == Some(disk) {
                return usb;
            }
            dict.values()
                .find_map(|child| walk(child, disk, usb.clone(), depth + 1))
        }
        Value::Array(items) => items
            .iter()
            .find_map(|child| walk(child, disk, usb.clone(), depth + 1)),
        _ => None,
    }
}

/// The USB device (serial and vendor) whose subtree holds the disk called `disk`, from the text of
/// `ioreg -a`. Unreadable text, or a disk with no serial above it, is `None`.
pub fn find_usb_owner(tree: &str, disk: &str) -> Option<UsbOwner> {
    let value = Value::from_reader(Cursor::new(tree.as_bytes())).ok()?;
    walk(&value, disk, None, 0)
}

/// `ioreg` for the USB devices (property list text); empty when it fails.
pub fn usb_tree(host: &Host) -> Result<String, Error> {
    let mut argv = vec![config::IOREG];
    argv.extend(config::IOREG_ARGS);
    let out = host.as_root(&argv, config::DISKUTIL_DEADLINE, config::PLIST_MAX_OUTPUT)?;
    Ok(out.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diskutil::fixtures;

    mod find_usb_owner {
        use super::*;

        #[test]
        fn finds_serial_and_vendor_of_the_device_above_the_disk() {
            // Arrange
            let tree = fixtures::ioreg(Some("ABC-123"), Some("SanDisk"), "disk4");
            // Act
            let owner = find_usb_owner(&tree, "disk4");
            // Assert
            assert_eq!(
                owner,
                Some(UsbOwner {
                    serial: "ABC-123".into(),
                    vendor: Some("SanDisk".into())
                })
            );
        }

        #[test]
        fn alternative_keys_are_read() {
            // Arrange
            let tree = fixtures::ioreg(None, None, "disk4").replace(
                "<dict><key>IORegistryEntryChildren</key><array><dict><key>IORegistryEntryChildren</key>",
                "<dict><key>kUSBSerialNumberString</key><string>S9</string><key>kUSBVendorString</key><string>Kingston</string><key>IORegistryEntryChildren</key><array><dict><key>IORegistryEntryChildren</key>",
            );
            // Act
            let owner = find_usb_owner(&tree, "disk4");
            // Assert
            assert_eq!(
                owner.map(|o| (o.serial, o.vendor)),
                Some(("S9".into(), Some("Kingston".into())))
            );
        }

        #[test]
        fn device_without_vendor_has_none() {
            // Arrange
            let tree = fixtures::ioreg(Some("S1"), None, "disk4");
            // Act / Assert
            assert_eq!(find_usb_owner(&tree, "disk4").map(|o| o.vendor), Some(None));
        }

        #[test]
        fn disk_without_a_serial_above_it_is_none() {
            // Arrange
            let tree = fixtures::ioreg(None, Some("Vendor"), "disk4");
            // Act / Assert
            assert_eq!(find_usb_owner(&tree, "disk4"), None);
        }

        #[test]
        fn other_disk_name_is_none() {
            // Arrange
            let tree = fixtures::ioreg(Some("S1"), None, "disk4");
            // Act / Assert
            assert_eq!(find_usb_owner(&tree, "disk9"), None);
        }

        #[test]
        fn unreadable_or_empty_text_is_none() {
            // Arrange / Act / Assert
            assert_eq!(find_usb_owner("", "disk4"), None);
            assert_eq!(find_usb_owner("nonsense", "disk4"), None);
        }

        #[test]
        fn numeric_serial_is_read_as_text() {
            // Arrange
            let tree = fixtures::ioreg(None, None, "disk4").replace(
                "<dict><key>IORegistryEntryChildren</key><array><dict><key>IORegistryEntryChildren</key>",
                "<dict><key>USB Serial Number</key><integer>12345</integer><key>IORegistryEntryChildren</key><array><dict><key>IORegistryEntryChildren</key>",
            );
            // Act / Assert
            assert_eq!(
                find_usb_owner(&tree, "disk4").map(|o| o.serial),
                Some("12345".to_string())
            );
        }

        #[test]
        fn too_deep_a_tree_is_not_searched() {
            // Arrange
            let depth = config::IOREG_MAX_DEPTH + 10;
            let open = "<array>".repeat(depth);
            let close = "</array>".repeat(depth);
            let tree = format!("<plist version=\"1.0\">{open}<dict><key>BSD Name</key><string>disk4</string></dict>{close}</plist>");
            // Act / Assert
            assert_eq!(find_usb_owner(&tree, "disk4"), None);
        }
    }
}
