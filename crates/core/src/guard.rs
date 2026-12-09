//! The checks every action passes before it touches a drive.

use std::fmt;

use crate::config;
use crate::device::Dev;

/// How loudly the refusal is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Warning,
    Error,
}

/// Why an action was not allowed to start. `Display` is the text the user sees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    NeedsRoot,
    NoDrive,
    /// Carries the path of the system disk.
    SystemDisk(String),
    ReadOnlyDrive,
}

impl Refusal {
    pub fn severity(&self) -> Severity {
        match self {
            Refusal::NoDrive => Severity::Warning,
            _ => Severity::Error,
        }
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::NeedsRoot => f.write_str(config::REFUSE_NEEDS_ROOT),
            Refusal::NoDrive => f.write_str(config::REFUSE_NO_DRIVE),
            Refusal::SystemDisk(path) => write!(f, "{path}{}", config::REFUSE_SYSTEM_DISK),
            Refusal::ReadOnlyDrive => f.write_str(config::REFUSE_READ_ONLY),
        }
    }
}

impl std::error::Error for Refusal {}

/// Only the read-only mode check, for actions that act on no row (attach a container file).
pub fn guard_readonly(readonly: bool) -> Result<(), Refusal> {
    if readonly {
        Err(Refusal::NeedsRoot)
    } else {
        Ok(())
    }
}

/// May this action run on `dev`? Read-only mode first, then a missing selection, then (for destructive actions) the system disk and a read-only drive.
pub fn guard(dev: Option<&Dev>, destructive: bool, readonly: bool) -> Result<(), Refusal> {
    guard_readonly(readonly)?;
    let dev = dev.ok_or(Refusal::NoDrive)?;
    if destructive && dev.is_system() {
        return Err(Refusal::SystemDisk(dev.disk().info.path.clone()));
    }
    if destructive && dev.disk().info.ro {
        return Err(Refusal::ReadOnlyDrive);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::{find, parse_devices};

    fn host() -> Vec<Dev> {
        parse_devices(include_str!("../tests/fixtures/linux_host.json"), false).unwrap()
    }

    mod guard {
        use super::*;

        #[test]
        fn readonly_mode_refuses_with_needs_root() {
            // Arrange
            let roots = host();
            let dev = find(&roots, "/dev/sda1");
            // Act
            let r = guard(dev, false, true);
            // Assert
            assert_eq!(r, Err(Refusal::NeedsRoot));
            assert_eq!(
                r.unwrap_err().to_string(),
                "needs root — start cryptic-vaults without --no-sudo"
            );
        }

        #[test]
        fn readonly_mode_wins_over_missing_drive() {
            // Arrange / Act
            let r = guard(None, true, true);
            // Assert
            assert_eq!(r, Err(Refusal::NeedsRoot));
        }

        #[test]
        fn no_selection_refuses_with_warning() {
            // Arrange / Act
            let r = guard(None, false, false).unwrap_err();
            // Assert
            assert_eq!(r.to_string(), "no drive selected");
            assert_eq!(r.severity(), Severity::Warning);
        }

        #[test]
        fn destructive_on_system_partition_refuses_naming_the_disk() {
            // Arrange
            let roots = host();
            let dev = find(&roots, "/dev/nvme0n1p3");
            // Act
            let r = guard(dev, true, false).unwrap_err();
            // Assert
            assert_eq!(r.to_string(), "/dev/nvme0n1 is your system disk — refusing");
            assert_eq!(r.severity(), Severity::Error);
        }

        #[test]
        fn non_destructive_on_system_disk_is_allowed() {
            // Arrange
            let roots = host();
            let dev = find(&roots, "/dev/nvme0n1");
            // Act
            let r = guard(dev, false, false);
            // Assert
            assert_eq!(r, Ok(()));
        }

        #[test]
        fn destructive_on_read_only_disk_refuses() {
            // Arrange
            let roots = host();
            let dev = find(&roots, "/dev/sdc");
            // Act
            let r = guard(dev, true, false).unwrap_err();
            // Assert
            assert_eq!(r.to_string(), "drive is read-only");
            assert_eq!(r.severity(), Severity::Error);
        }

        #[test]
        fn non_destructive_on_read_only_disk_is_allowed() {
            // Arrange
            let roots = host();
            let dev = find(&roots, "/dev/sdc");
            // Act
            let r = guard(dev, false, false);
            // Assert
            assert_eq!(r, Ok(()));
        }

        #[test]
        fn destructive_on_ordinary_usb_stick_is_allowed() {
            // Arrange
            let roots = host();
            let dev = find(&roots, "/dev/sda1");
            // Act
            let r = guard(dev, true, false);
            // Assert
            assert_eq!(r, Ok(()));
        }

        #[test]
        fn system_check_comes_before_read_only_check() {
            // Arrange
            let json = r#"{"blockdevices":[{"name":"sdz","kname":"sdz","path":"/dev/sdz","type":"disk","size":1,"ro":true,"mountpoints":["/"]}]}"#;
            let roots = parse_devices(json, false).unwrap();
            // Act
            let r = guard(roots.first(), true, false);
            // Assert
            assert_eq!(r, Err(Refusal::SystemDisk("/dev/sdz".into())));
        }
    }

    mod guard_readonly {
        use super::*;

        #[test]
        fn readonly_refuses_and_normal_allows() {
            // Arrange / Act / Assert
            assert_eq!(guard_readonly(true), Err(Refusal::NeedsRoot));
            assert_eq!(guard_readonly(false), Ok(()));
        }
    }
}
