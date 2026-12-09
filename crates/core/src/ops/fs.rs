//! Filesystems: which can be made, making one, relabelling, and giving the new root to the user.

use std::path::Path;

use crate::config;
use crate::ctx::Ctx;
use crate::error::OpError;
use crate::runner::Cmd;
use crate::sys::Sys;
use crate::user::User;

/// The filesystems that can be made here: those whose `mkfs` program is on the fixed tool path.
pub fn available_fs(sys: &dyn Sys) -> Vec<&'static str> {
    config::MKFS
        .iter()
        .filter(|m| {
            config::RUNNER_PATH
                .split(':')
                .any(|dir| sys.path_exists(&Path::new(dir).join(m.binary)))
        })
        .map(|m| m.fstype)
        .collect()
}

/// Makes filesystem `fs` on `path`. A FAT label is upper case and cut to 11 characters; an empty label is left out.
pub fn mkfs(ctx: &Ctx, path: &str, fs: &str, label: &str) -> Result<(), OpError> {
    let Some(entry) = config::MKFS.iter().find(|m| m.fstype == fs) else {
        return Err(OpError::new(format!("unknown filesystem {fs}")));
    };
    let mut argv: Vec<String> = vec![entry.binary.to_string()];
    argv.extend(entry.force_flag.map(str::to_string));
    if !label.is_empty() {
        argv.push(entry.label_flag.to_string());
        argv.push(if fs == config::FS_VFAT {
            label
                .to_uppercase()
                .chars()
                .take(config::VFAT_LABEL_MAX_CHARS)
                .collect()
        } else {
            label.to_string()
        });
    }
    argv.push(path.to_string());
    ctx.run(Cmd::new(&argv).deadline(config::MKFS_DEADLINE))?;
    Ok(())
}

/// What a relabel is pointed at: btrfs wants the mount point when the filesystem is mounted, every other one the device.
pub fn relabel_target<'a>(fstype: &str, fsdev: &'a str, mounts: &'a [String]) -> &'a str {
    match mounts.first() {
        Some(mount) if fstype == config::FS_BTRFS => mount,
        _ => fsdev,
    }
}

/// Sets the filesystem label with that filesystem's own tool.
pub fn relabel(ctx: &Ctx, fstype: &str, target: &str, label: &str) -> Result<(), OpError> {
    let Some(labeler) = config::LABELERS.iter().find(|l| l.fstype == fstype) else {
        return Err(OpError::new(format!(
            "cannot change the label of a {fstype} filesystem"
        )));
    };
    let argv: Vec<String> = labeler
        .argv
        .iter()
        .map(|a| a.replace("{dev}", target).replace("{label}", label))
        .collect();
    ctx.run(Cmd::new(&argv))?;
    Ok(())
}

/// Gives the root of a new filesystem to the invoking user, except on filesystems that take their owner from mount options.
pub fn chown_root(ctx: &Ctx, user: &User, mnt: Option<&str>, fs: &str) -> Result<(), OpError> {
    let Some(mnt) = mnt.filter(|m| !m.is_empty()) else {
        return Ok(());
    };
    if config::FOREIGN_OWNER_FS.contains(&fs) {
        return Ok(());
    }
    ctx.sys
        .chown(Path::new(mnt), user.uid, user.gid)
        .map_err(|e| {
            OpError::with_detail(
                format!("could not give {mnt} to {}", user.name),
                e.to_string(),
            )
        })?;
    ctx.info(&format!("filesystem root owned by {}", user.name));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::testkit::{user, Rig};
    use super::*;
    use crate::runner::{FakeRunner, Output};
    use crate::sys::fake::SysOp;
    use crate::sys::FakeSys;
    use std::io::ErrorKind;

    mod available_fs {
        use super::*;

        #[test]
        fn lists_the_table_entries_whose_binary_is_on_the_fixed_path() {
            // Arrange
            let sys = FakeSys::new()
                .with_file("/usr/sbin/mkfs.ext4", "")
                .with_file("/sbin/mkfs.btrfs", "")
                .with_file("/usr/bin/mkfs.vfat", "");
            // Act
            let all = available_fs(&sys);
            // Assert
            assert_eq!(all, ["ext4", "btrfs", "vfat"]);
        }

        #[test]
        fn a_binary_outside_the_fixed_path_does_not_count() {
            // Arrange
            let sys = FakeSys::new().with_file("/opt/bin/mkfs.xfs", "");
            // Act
            let all = available_fs(&sys);
            // Assert
            assert!(all.is_empty());
        }
    }

    mod mkfs {
        use super::*;

        fn argv_for(fs: &str, label: &str) -> String {
            let rig = Rig::new(FakeRunner::new(), FakeSys::new());
            mkfs(&rig.ctx(), "/dev/mapper/m", fs, label).unwrap_or(());
            rig.commands().remove(0)
        }

        #[test]
        fn every_filesystem_has_its_force_and_label_flags() {
            // Arrange / Act
            let all: Vec<String> = ["ext4", "btrfs", "xfs", "exfat", "vfat", "ntfs"]
                .iter()
                .map(|fs| argv_for(fs, "data"))
                .collect();
            // Assert
            assert_eq!(
                all,
                [
                    "mkfs.ext4 -F -L data /dev/mapper/m",
                    "mkfs.btrfs -f -L data /dev/mapper/m",
                    "mkfs.xfs -f -L data /dev/mapper/m",
                    "mkfs.exfat -n data /dev/mapper/m",
                    "mkfs.vfat -n DATA /dev/mapper/m",
                    "mkfs.ntfs -Q -L data /dev/mapper/m",
                ]
            );
        }

        #[test]
        fn empty_label_is_left_out() {
            // Arrange / Act
            let argv = argv_for("ext4", "");
            // Assert
            assert_eq!(argv, "mkfs.ext4 -F /dev/mapper/m");
        }

        #[test]
        fn vfat_label_is_upper_case_and_cut_to_11_characters() {
            // Arrange / Act
            let argv = argv_for("vfat", "my long label here");
            // Assert
            assert_eq!(argv, "mkfs.vfat -n MY LONG LAB /dev/mapper/m");
        }

        #[test]
        fn uses_the_long_mkfs_deadline_and_checks() {
            // Arrange
            let rig = Rig::new(FakeRunner::new(), FakeSys::new());
            // Act
            let res = mkfs(&rig.ctx(), "/dev/x", "ext4", "l");
            // Assert
            assert!(res.is_ok() && rig.runner.calls()[0].check);
        }

        #[test]
        fn failing_mkfs_is_an_error_with_stderr_detail() {
            // Arrange
            let runner = FakeRunner::new().always(&["mkfs.ext4"], Output::fail(1, "no space\n"));
            let rig = Rig::new(runner, FakeSys::new());
            // Act
            let res = mkfs(&rig.ctx(), "/dev/x", "ext4", "l");
            // Assert
            assert_eq!(
                res.err(),
                Some(OpError::with_detail(
                    "mkfs.ext4 failed (exit 1)",
                    "no space\n"
                ))
            );
        }

        #[test]
        fn unknown_filesystem_is_refused_before_anything_runs() {
            // Arrange
            let rig = Rig::new(FakeRunner::new(), FakeSys::new());
            // Act
            let res = mkfs(&rig.ctx(), "/dev/x", "zfs", "l");
            // Assert
            assert_eq!(
                res.err().map(|e| e.user),
                Some("unknown filesystem zfs".to_string())
            );
            assert!(rig.runner.calls().is_empty());
        }
    }

    mod relabel {
        use super::*;

        #[test]
        fn every_filesystem_uses_its_own_tool() {
            // Arrange
            let cases = [
                ("ext2", "e2label /dev/p1 L"),
                ("ext3", "e2label /dev/p1 L"),
                ("ext4", "e2label /dev/p1 L"),
                ("btrfs", "btrfs filesystem label /dev/p1 L"),
                ("exfat", "exfatlabel /dev/p1 L"),
                ("vfat", "fatlabel /dev/p1 L"),
                ("ntfs", "ntfslabel /dev/p1 L"),
                ("xfs", "xfs_admin -L L /dev/p1"),
            ];
            // Act
            let got: Vec<String> = cases
                .iter()
                .map(|(fs, _)| {
                    let rig = Rig::new(FakeRunner::new(), FakeSys::new());
                    relabel(&rig.ctx(), fs, "/dev/p1", "L").unwrap_or(());
                    rig.commands().remove(0)
                })
                .collect();
            // Assert
            let want: Vec<String> = cases.iter().map(|(_, a)| a.to_string()).collect();
            assert_eq!(got, want);
        }

        #[test]
        fn unknown_filesystem_is_refused() {
            // Arrange
            let rig = Rig::new(FakeRunner::new(), FakeSys::new());
            // Act
            let res = relabel(&rig.ctx(), "f2fs", "/dev/p1", "L");
            // Assert
            assert!(res.is_err() && rig.runner.calls().is_empty());
        }

        #[test]
        fn failing_tool_is_an_error() {
            // Arrange
            let runner = FakeRunner::new().always(&["e2label"], Output::fail(1, "x"));
            let rig = Rig::new(runner, FakeSys::new());
            // Act
            let res = relabel(&rig.ctx(), "ext4", "/dev/p1", "L");
            // Assert
            assert_eq!(
                res.err().map(|e| e.user),
                Some("e2label failed (exit 1)".to_string())
            );
        }
    }

    mod relabel_target {
        use super::*;

        #[test]
        fn mounted_btrfs_uses_the_mount_point() {
            // Arrange
            let mounts = vec!["/run/media/ann/x".to_string()];
            // Act
            let t = relabel_target("btrfs", "/dev/p1", &mounts);
            // Assert
            assert_eq!(t, "/run/media/ann/x");
        }

        #[test]
        fn unmounted_btrfs_uses_the_device() {
            // Arrange / Act
            let t = relabel_target("btrfs", "/dev/p1", &[]);
            // Assert
            assert_eq!(t, "/dev/p1");
        }

        #[test]
        fn mounted_ext4_still_uses_the_device() {
            // Arrange
            let mounts = vec!["/m".to_string()];
            // Act
            let t = relabel_target("ext4", "/dev/p1", &mounts);
            // Assert
            assert_eq!(t, "/dev/p1");
        }
    }

    mod chown_root {
        use super::*;

        #[test]
        fn ext4_root_goes_to_the_user_and_is_logged() {
            // Arrange
            let rig = Rig::new(FakeRunner::new(), FakeSys::new());
            // Act
            let res = chown_root(&rig.ctx(), &user(), Some("/m/x"), "ext4");
            // Assert
            assert!(res.is_ok());
            assert_eq!(rig.sys.ops(), [SysOp::Chown("/m/x".into(), 1000, 1001)]);
            assert_eq!(rig.logs(), ["filesystem root owned by ann"]);
        }

        #[test]
        fn foreign_owner_filesystems_are_skipped() {
            // Arrange
            let rig = Rig::new(FakeRunner::new(), FakeSys::new());
            // Act
            let results: Vec<_> = ["vfat", "exfat", "ntfs", "ntfs3"]
                .iter()
                .map(|fs| chown_root(&rig.ctx(), &user(), Some("/m/x"), fs))
                .collect();
            // Assert
            assert!(results.iter().all(Result::is_ok));
            assert!(rig.sys.ops().is_empty() && rig.logs().is_empty());
        }

        #[test]
        fn no_mount_point_does_nothing() {
            // Arrange
            let rig = Rig::new(FakeRunner::new(), FakeSys::new());
            // Act
            let res = chown_root(&rig.ctx(), &user(), None, "ext4");
            // Assert
            assert!(res.is_ok() && rig.sys.ops().is_empty());
        }

        #[test]
        fn chown_failure_is_an_error() {
            // Arrange
            let sys = FakeSys::new().failing("chown", ErrorKind::PermissionDenied);
            let rig = Rig::new(FakeRunner::new(), sys);
            // Act
            let res = chown_root(&rig.ctx(), &user(), Some("/m/x"), "btrfs");
            // Assert
            assert_eq!(
                res.err().map(|e| e.user),
                Some("could not give /m/x to ann".to_string())
            );
        }
    }
}
