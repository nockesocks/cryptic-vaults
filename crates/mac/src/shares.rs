//! Share-back: each drive the TUI unlocks is shared by Samba inside the VM and mounted on the Mac, in the mount
//! folder, over SMB on the VM's loopback port.

use cryptic_vaults_core::secret::Secret;
use zeroize::Zeroizing;

use crate::bridge::Bridge;
use crate::config;
use crate::error::Error;
use crate::host::UserCmd;

/// The `//user:password@host:port/share` address `mount_smbfs` takes. The password is on the command line, as
/// before; the text is wiped when dropped.
pub fn smb_url(password: &Secret, share: &str) -> Zeroizing<String> {
    Zeroizing::new(format!(
        "//{}:{}@{}/{share}",
        config::SMB_USER,
        String::from_utf8_lossy(password.as_bytes()),
        config::SMB_ADDRESS
    ))
}

/// A share name the wrapper will build a folder and an address from: not empty, no leading `.` (hidden names are
/// temp files, and `.` and `..`), no `/` and no control character.
pub fn share_name_ok(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && !name.contains('/')
        && !name.chars().any(char::is_control)
}

impl Bridge {
    /// Mounts every share the container offers and releases every one it withdrew. A mount that fails is tried
    /// again next round.
    pub fn sync_shares(&mut self) -> Result<(), Error> {
        let host = self.host.clone();
        let dir = &host.paths.shares;
        let wanted: std::collections::BTreeSet<String> = host
            .fs
            .list(dir)
            .map_err(|e| Error::io(format!("reading {}", dir.display()), e))?
            .into_iter()
            .filter(|n| share_name_ok(n))
            .collect();
        let new: Vec<String> = wanted.difference(&self.mounted).cloned().collect();
        for name in new {
            let target = self.base.join(&name);
            let target = target.to_string_lossy();
            host.as_user(UserCmd::new(&[config::MKDIR, "-p", &target]))?;
            let url = smb_url(&self.smb_password, &name);
            let mount =
                UserCmd::new(&[config::MOUNT_SMBFS, "-N", url.as_str(), &target]).check(false);
            if host.as_user(mount)?.code == 0 {
                self.mounted.insert(name);
            }
        }
        let withdrawn: Vec<String> = self.mounted.difference(&wanted).cloned().collect();
        for name in withdrawn {
            self.release(&name, false)?;
        }
        Ok(())
    }

    /// Unmounts a share and removes its folder. Returns false when the Mac still has files open on it (the
    /// share stays listed and is tried again each round, which is why the TUI waits). `force` is for teardown.
    pub fn release(&mut self, name: &str, force: bool) -> Result<bool, Error> {
        let host = self.host.clone();
        let target = self.base.join(name);
        if host.fs.is_mount(&target) {
            let shown = target.to_string_lossy();
            let argv: Vec<&str> = if force {
                vec![config::UMOUNT, "-f", &shown]
            } else {
                vec![config::UMOUNT, &shown]
            };
            if host.as_user(UserCmd::new(&argv).check(false))?.code != 0 {
                return Ok(false);
            }
        }
        // as the user, the folder is theirs: not empty or already gone is nothing to do
        let _ =
            host.as_user(UserCmd::new(&[config::RMDIR, &target.to_string_lossy()]).check(false));
        self.mounted.remove(name);
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use cryptic_vaults_core::runner::{FakeRunner, Output};

    use super::*;
    use crate::testkit::{FakeFs, Kit};

    const SHARES: &str = "/Users/ann/.config/cryptic-vaults/tui/ctl/shares";
    const BASE: &str = "/Users/ann/cryptic-vaults";

    fn bridge(kit: &Kit) -> Bridge {
        Bridge::new(kit.host.clone(), Secret::from_string("s3cret".into()))
    }

    fn share_fs(names: &[&str]) -> FakeFs {
        names.iter().fold(FakeFs::new(), |fs, n| {
            fs.with_file(&format!("{SHARES}/{n}"), "/media/x")
        })
    }

    /// The commands run as the user, from the program on.
    fn programs(kit: &Kit) -> Vec<String> {
        kit.runner
            .argvs()
            .into_iter()
            .map(|a| {
                let start = a
                    .iter()
                    .position(|w| w == "/usr/bin/env")
                    .map_or(0, |i| i + 4);
                a[start..].join(" ")
            })
            .collect()
    }

    mod sync_shares {
        use super::*;

        #[test]
        fn hidden_names_are_not_shares_so_a_temp_file_is_never_mounted() {
            // Arrange
            let kit = Kit::with_fs(FakeRunner::new(), share_fs(&[".usb.tmp", ".hidden", "usb"]));
            let mut b = bridge(&kit);
            // Act
            let r = b.sync_shares();
            // Assert
            assert!(r.is_ok());
            assert_eq!(b.mounted.iter().cloned().collect::<Vec<_>>(), ["usb"]);
        }

        #[test]
        fn new_share_gets_a_folder_and_an_smb_mount() {
            // Arrange
            let kit = Kit::with_fs(FakeRunner::new(), share_fs(&["usb"]));
            let mut b = bridge(&kit);
            // Act
            let r = b.sync_shares();
            // Assert
            assert!(r.is_ok());
            assert!(b.mounted.contains("usb"));
            assert_eq!(
                programs(&kit),
                [
                    format!("/bin/mkdir -p {BASE}/usb"),
                    format!("/sbin/mount_smbfs -N //cryptic-vaults:s3cret@127.0.0.1:4450/usb {BASE}/usb"),
                ]
            );
        }

        #[test]
        fn failed_mount_is_not_remembered_and_is_tried_again() {
            // Arrange
            let runner = FakeRunner::new().always(
                &[
                    config::SUDO,
                    "-u",
                    "ann",
                    config::ENV_TOOL,
                    "HOME=/Users/ann",
                    "USER=ann",
                    "PATH=/opt/homebrew/bin:/usr/bin",
                    config::MOUNT_SMBFS,
                ],
                Output::fail(64, "denied"),
            );
            let kit = Kit::with_fs(runner, share_fs(&["usb"]));
            let mut b = bridge(&kit);
            // Act
            let first = b.sync_shares();
            let second = b.sync_shares();
            // Assert
            assert!(first.is_ok() && second.is_ok());
            assert!(b.mounted.is_empty());
            assert_eq!(kit.runner.lines_with(config::MOUNT_SMBFS).len(), 2);
        }

        #[test]
        fn already_mounted_share_is_left_alone() {
            // Arrange
            let kit = Kit::with_fs(FakeRunner::new(), share_fs(&["usb"]));
            let mut b = bridge(&kit);
            b.mounted.insert("usb".into());
            // Act
            let r = b.sync_shares();
            // Assert
            assert!(r.is_ok());
            assert!(kit.runner.argvs().is_empty());
        }

        #[test]
        fn withdrawn_share_is_unmounted_and_its_folder_removed_as_the_user() {
            // Arrange
            let fs = FakeFs::new().with_mount(&format!("{BASE}/usb"));
            let kit = Kit::with_fs(FakeRunner::new(), fs);
            let mut b = bridge(&kit);
            b.mounted.insert("usb".into());
            // Act
            let r = b.sync_shares();
            // Assert
            assert!(r.is_ok());
            assert!(b.mounted.is_empty());
            assert_eq!(
                programs(&kit),
                [
                    format!("/sbin/umount {BASE}/usb"),
                    format!("/bin/rmdir {BASE}/usb")
                ]
            );
        }

        #[test]
        fn busy_share_stays_mounted_and_is_retried_each_round() {
            // Arrange
            let runner =
                FakeRunner::new().always(&[config::SUDO], Output::fail(1, "Resource busy"));
            let fs = FakeFs::new().with_mount(&format!("{BASE}/usb"));
            let kit = Kit::with_fs(runner, fs);
            let mut b = bridge(&kit);
            b.mounted.insert("usb".into());
            // Act
            let first = b.sync_shares();
            let second = b.sync_shares();
            // Assert
            assert!(first.is_ok() && second.is_ok());
            assert!(b.mounted.contains("usb"));
            assert_eq!(kit.runner.lines_with(config::UMOUNT).len(), 2);
            assert!(kit.fs.has_dir(&format!("{BASE}/usb")));
        }

        #[test]
        fn busy_then_free_releases_on_the_retry() {
            // Arrange
            let runner = FakeRunner::new().on(
                &[config::SUDO],
                vec![Ok(Output::fail(1, "busy")), Ok(Output::ok(""))],
            );
            let fs = FakeFs::new().with_mount(&format!("{BASE}/usb"));
            let kit = Kit::with_fs(runner, fs);
            let mut b = bridge(&kit);
            b.mounted.insert("usb".into());
            // Act
            let _ = b.sync_shares();
            let _ = b.sync_shares();
            // Assert
            assert!(b.mounted.is_empty());
        }

        #[test]
        fn mkdir_failure_is_an_error() {
            // Arrange
            let runner =
                FakeRunner::new().always(&[config::SUDO], Output::fail(1, "Permission denied"));
            let kit = Kit::with_fs(runner, share_fs(&["usb"]));
            let mut b = bridge(&kit);
            // Act
            let r = b.sync_shares();
            // Assert
            assert!(matches!(r, Err(Error::Step(_))));
            assert!(b.mounted.is_empty());
        }

        #[test]
        fn names_that_cannot_be_folders_are_ignored() {
            // Arrange
            let fs = FakeFs::new()
                .with_file(&format!("{SHARES}/.hidden"), "")
                .with_file(&format!("{SHARES}/bad\nname"), "");
            let kit = Kit::with_fs(FakeRunner::new(), fs);
            let mut b = bridge(&kit);
            // Act
            let r = b.sync_shares();
            // Assert
            assert!(r.is_ok());
            assert!(kit.runner.argvs().is_empty());
        }

        #[test]
        fn unreadable_shares_folder_is_an_error() {
            // Arrange
            let kit = Kit::with_fs(FakeRunner::new(), FakeFs::new().failing("list"));
            let mut b = bridge(&kit);
            // Act / Assert
            assert!(b.sync_shares().is_err());
        }
    }

    mod release {
        use super::*;

        #[test]
        fn force_uses_umount_dash_f() {
            // Arrange
            let fs = FakeFs::new().with_mount(&format!("{BASE}/usb"));
            let kit = Kit::with_fs(FakeRunner::new(), fs);
            let mut b = bridge(&kit);
            b.mounted.insert("usb".into());
            // Act
            let r = b.release("usb", true);
            // Assert
            assert_eq!(r.ok(), Some(true));
            assert_eq!(
                programs(&kit),
                [
                    format!("/sbin/umount -f {BASE}/usb"),
                    format!("/bin/rmdir {BASE}/usb")
                ]
            );
        }

        #[test]
        fn folder_that_is_not_a_mount_point_is_only_removed() {
            // Arrange
            let fs = FakeFs::new().with_dir(&format!("{BASE}/usb"));
            let kit = Kit::with_fs(FakeRunner::new(), fs);
            let mut b = bridge(&kit);
            b.mounted.insert("usb".into());
            // Act
            let r = b.release("usb", false);
            // Assert
            assert_eq!(r.ok(), Some(true));
            assert_eq!(programs(&kit), [format!("/bin/rmdir {BASE}/usb")]);
        }

        #[test]
        fn folder_that_cannot_be_removed_still_counts_as_released() {
            // Arrange
            let fs = FakeFs::new().with_dir(&format!("{BASE}/usb"));
            let runner = FakeRunner::new().always(&[config::SUDO], Output::fail(1, "busy"));
            let kit = Kit::with_fs(runner, fs);
            let mut b = bridge(&kit);
            b.mounted.insert("usb".into());
            // Act
            let r = b.release("usb", false);
            // Assert
            assert_eq!(r.ok(), Some(true));
            assert!(b.mounted.is_empty());
        }
    }

    mod smb_url {
        use super::*;

        #[test]
        fn has_user_password_loopback_and_share() {
            // Arrange
            let pw = Secret::from_string("pw-1_x".into());
            // Act
            let url = smb_url(&pw, "my-drive");
            // Assert
            assert_eq!(
                url.as_str(),
                "//cryptic-vaults:pw-1_x@127.0.0.1:4450/my-drive"
            );
        }
    }

    mod share_name_ok {
        use super::*;

        #[test]
        fn refuses_dots_slashes_controls_and_empty() {
            // Arrange / Act / Assert
            assert!(share_name_ok("my drive") && share_name_ok("ü-1"));
            for bad in ["", ".", "..", "a/b", "a\tb", "a\u{1b}"] {
                assert!(!share_name_ok(bad), "{bad:?}");
            }
        }
    }
}
