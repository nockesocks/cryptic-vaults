//! Mounting and unmounting: finding a device again, choosing the folder, and taking a whole tree down.

use std::path::{Path, PathBuf};

use crate::config;
use crate::ctx::Ctx;
use crate::device::{self, Dev};
use crate::error::OpError;
use crate::naming;
use crate::runner::Cmd;

use super::{base_name, luks, Env};

/// The device with this path, read afresh from lsblk (`None` when it is gone).
pub fn find(ctx: &Ctx, env: &Env, path: &str) -> Result<Option<Dev>, OpError> {
    let (roots, _) = device::load_devices(ctx.runner, ctx.sys, env.macos)?;
    Ok(device::find(&roots, path).cloned())
}

/// Whether exFAT needs the FUSE driver: the kernel lacks it. Fails when no helper exists either.
fn use_exfat_fuse(ctx: &Ctx) -> Result<bool, OpError> {
    let listed = ctx
        .sys
        .read_to_string(Path::new(config::PROC_FILESYSTEMS))
        .map(|t| {
            t.lines()
                .any(|l| l.trim_end().ends_with("exfat") && !l.trim_end().ends_with("fuse.exfat"))
        })
        .unwrap_or(false);
    if listed {
        return Ok(false);
    }
    let helper = config::RUNNER_PATH.split(':').any(|d| {
        ctx.sys
            .path_exists(&Path::new(d).join(config::EXFAT_FUSE_HELPER))
    });
    if helper {
        Ok(true)
    } else {
        Err(OpError::new(config::EXFAT_UNSUPPORTED))
    }
}

fn in_use(ctx: &Ctx, target: &Path) -> bool {
    ctx.sys.is_mountpoint(target)
        || (ctx.sys.path_exists(target) && matches!(ctx.sys.dir_is_empty(target), Ok(false)))
}

/// The folder a mount goes to: the one asked for (it must be free), else `<base>/<name>` with `_1`, `_2`, ...
/// added while the folder is taken.
fn choose_target(ctx: &Ctx, env: &Env, d: &Dev, wanted: Option<&str>) -> Result<PathBuf, OpError> {
    if let Some(wanted) = wanted.filter(|t| !t.is_empty()) {
        let target: PathBuf = Path::new(wanted).components().collect();
        if ctx.sys.is_mountpoint(&target) {
            return Err(OpError::new(format!(
                "{} already has something mounted on it",
                target.display()
            )));
        }
        if in_use(ctx, &target) {
            return Err(OpError::new(format!(
                "{} is not empty — pick another folder",
                target.display()
            )));
        }
        return Ok(target);
    }
    let first = naming::default_mountpoint(
        &env.mount_base,
        &[Some(d.label.as_str())],
        Some(d.uuid.as_str()),
        &d.kname,
    );
    let name = base_name(&first.to_string_lossy());
    let mut target = first;
    let mut i = 1;
    while in_use(ctx, &target) {
        target = env.mount_base.join(format!("{name}_{i}"));
        i += 1;
    }
    Ok(target)
}

/// Mounts `path` and returns its mount point. `None` means there was nothing to mount (no filesystem, a LUKS
/// container, LVM, swap): that is logged, not an error. A device that is already mounted returns where.
pub fn mount_dev(
    ctx: &Ctx,
    env: &Env,
    path: &str,
    target: Option<&str>,
) -> Result<Option<String>, OpError> {
    ctx.settle();
    let found = find(ctx, env, path)?;
    let fstype = found.as_ref().map(|d| d.fstype.as_str()).unwrap_or("");
    let Some(d) = found
        .as_ref()
        .filter(|_| !fstype.is_empty() && !config::NOT_MOUNTABLE_FS.contains(&fstype))
    else {
        let what = if fstype.is_empty() {
            "no filesystem"
        } else {
            fstype
        };
        ctx.warn(&format!(
            "{path}: nothing mountable ({what}) — left unmounted"
        ));
        return Ok(None);
    };
    if let Some(first) = d.mounts.first() {
        return Ok(Some(first.clone()));
    }
    let target = choose_target(ctx, env, d, target)?;
    ctx.sys
        .mkdir_p(&target, config::MOUNT_DIR_MODE)
        .map_err(|e| {
            OpError::with_detail(
                format!("could not create {}", target.display()),
                e.to_string(),
            )
        })?;
    let target = target.to_string_lossy().into_owned();
    let mut argv: Vec<String> = vec!["mount".into()];
    if config::FOREIGN_OWNER_FS.contains(&fstype) {
        argv.push("-o".into());
        argv.push(format!(
            "uid={},gid={},umask=077",
            env.user.uid, env.user.gid
        ));
    }
    if fstype == config::FS_EXFAT && (env.macos || use_exfat_fuse(ctx)?) {
        argv.splice(
            1..1,
            ["-t".to_string(), config::MAC_EXFAT_MOUNT_TYPE.to_string()],
        );
    }
    argv.push(path.to_string());
    argv.push(target.clone());
    ctx.run(Cmd::new(&argv))?;
    ctx.ok(&format!("mounted {path} → {target}"));
    if let (true, Some(hooks)) = (env.macos, env.hooks) {
        hooks.share(ctx, &base_name(&target), &target)?;
    }
    Ok(Some(target))
}

/// Unmounts everything under `dev`, deepest first, and locks any open encryption mapping and swap.
/// A mount folder under the mount base is removed once it is empty.
pub fn umount_tree(ctx: &Ctx, env: &Env, dev: &Dev) -> Result<(), OpError> {
    for d in dev.walk().into_iter().rev() {
        for m in &d.mounts {
            if m == config::SWAP_MOUNT {
                ctx.run(Cmd::new(&["swapoff", &d.path]))?;
                continue;
            }
            if let (true, Some(hooks)) = (env.macos, env.hooks) {
                hooks.unshare(ctx, &base_name(m), m)?;
            }
            ctx.run(Cmd::new(&["umount", m]))?;
            if Path::new(m).starts_with(&env.mount_base) {
                // Not removed when it is not empty or already gone: nothing to report.
                let _ = ctx.sys.rmdir(Path::new(m));
            }
        }
        if d.dev_type == config::DEV_CRYPT {
            luks::close(ctx, &d.name)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::testkit::{env, lsblk, node, user, FakeClock, FakeHooks, Rig};
    use super::*;
    use crate::device::parse_devices;
    use crate::runner::{FakeRunner, Output};
    use crate::sys::fake::SysOp;
    use crate::sys::FakeSys;
    use std::io::ErrorKind;
    use std::time::Duration;

    fn clock() -> FakeClock {
        FakeClock::new(Duration::ZERO)
    }

    fn fs_node(kname: &str, extra: &str) -> Output {
        lsblk(&node(kname, "part", extra))
    }

    fn tree(json: &str) -> Dev {
        parse_devices(&lsblk(json).stdout, false)
            .unwrap_or_default()
            .remove(0)
    }

    mod find {
        use super::*;

        #[test]
        fn returns_the_device_with_that_path() {
            // Arrange
            let runner =
                FakeRunner::new().always(&["lsblk"], fs_node("sdb1", r#""fstype":"ext4""#));
            let rig = Rig::new(runner, FakeSys::new());
            let c = clock();
            // Act
            let d = find(&rig.ctx(), &env(&c), "/dev/sdb1");
            // Assert
            assert_eq!(
                d.ok().flatten().map(|d| d.fstype.clone()),
                Some("ext4".to_string())
            );
        }

        #[test]
        fn unknown_path_is_none() {
            // Arrange
            let runner = FakeRunner::new().always(&["lsblk"], fs_node("sdb1", ""));
            let rig = Rig::new(runner, FakeSys::new());
            let c = clock();
            // Act
            let d = find(&rig.ctx(), &env(&c), "/dev/sdz9");
            // Assert
            assert!(matches!(d, Ok(None)));
        }

        #[test]
        fn lsblk_failure_is_an_error() {
            // Arrange
            let runner = FakeRunner::new().always(&["lsblk"], Output::fail(1, "x"));
            let rig = Rig::new(runner, FakeSys::new());
            let c = clock();
            // Act
            let d = find(&rig.ctx(), &env(&c), "/dev/sdb1");
            // Assert
            assert!(d.is_err());
        }

        #[test]
        fn mac_host_adds_the_properties_flag() {
            // Arrange
            let rig = Rig::new(
                FakeRunner::new().always(&["lsblk"], lsblk("")),
                FakeSys::new(),
            );
            let e = Env::new(user(), "/media".into(), true);
            // Act
            let _ = find(&rig.ctx(), &e, "/dev/x");
            // Assert
            assert!(rig.commands()[0].starts_with("lsblk --properties-by file,blkid -J"));
        }
    }

    mod mount_dev {
        use super::*;

        fn rig_with(extra: &str) -> Rig {
            let runner = FakeRunner::new().always(&["lsblk"], fs_node("sdb1", extra));
            Rig::new(runner, FakeSys::new())
        }

        const KERNEL_EXFAT: &str = "nodev\tsysfs\n\text4\n\texfat\n";
        const KERNEL_PLAIN: &str = "nodev\tsysfs\n\text4\n";

        fn rig_exfat(extra: &str, kernel: &str) -> Rig {
            let runner = FakeRunner::new().always(&["lsblk"], fs_node("sdb1", extra));
            Rig::new(
                runner,
                FakeSys::new().with_file(config::PROC_FILESYSTEMS, kernel),
            )
        }

        fn mount_cmd(rig: &Rig) -> Option<String> {
            rig.commands().into_iter().find(|c| c.starts_with("mount "))
        }

        #[test]
        fn ext4_with_label_mounts_under_the_base_without_options() {
            // Arrange
            let rig = rig_with(r#""fstype":"ext4","label":"my disk","uuid":"abcdef12-3456""#);
            let c = clock();
            // Act
            let r = mount_dev(&rig.ctx(), &env(&c), "/dev/sdb1", None);
            // Assert
            assert_eq!(r.ok().flatten().as_deref(), Some("/run/media/ann/my_disk"));
            assert_eq!(
                mount_cmd(&rig).as_deref(),
                Some("mount /dev/sdb1 /run/media/ann/my_disk")
            );
            assert_eq!(rig.commands()[0], "udevadm settle");
            assert_eq!(
                rig.sys.ops(),
                [SysOp::Mkdir("/run/media/ann/my_disk".into(), 0o755)]
            );
            assert_eq!(
                rig.logs().last().map(String::as_str),
                Some("mounted /dev/sdb1 → /run/media/ann/my_disk")
            );
        }

        #[test]
        fn without_label_the_folder_is_the_first_8_characters_of_the_uuid() {
            // Arrange
            let rig = rig_with(r#""fstype":"ext4","uuid":"abcdef12-3456""#);
            let c = clock();
            // Act
            let r = mount_dev(&rig.ctx(), &env(&c), "/dev/sdb1", None);
            // Assert
            assert_eq!(r.ok().flatten().as_deref(), Some("/run/media/ann/abcdef12"));
        }

        #[test]
        fn without_label_or_uuid_the_folder_is_the_kernel_name() {
            // Arrange
            let rig = rig_with(r#""fstype":"ext4""#);
            let c = clock();
            // Act
            let r = mount_dev(&rig.ctx(), &env(&c), "/dev/sdb1", None);
            // Assert
            assert_eq!(r.ok().flatten().as_deref(), Some("/run/media/ann/sdb1"));
        }

        #[test]
        fn taken_folders_get_numbered_suffixes() {
            // Arrange
            let rig = {
                let runner = FakeRunner::new().always(
                    &["lsblk"],
                    fs_node("sdb1", r#""fstype":"ext4","label":"x""#),
                );
                let sys = FakeSys::new()
                    .with_mountpoint("/run/media/ann/x")
                    .with_dir("/run/media/ann/x_1")
                    .with_file("/run/media/ann/x_1/file", "");
                Rig::new(runner, sys)
            };
            let c = clock();
            // Act
            let r = mount_dev(&rig.ctx(), &env(&c), "/dev/sdb1", None);
            // Assert
            assert_eq!(r.ok().flatten().as_deref(), Some("/run/media/ann/x_2"));
        }

        #[test]
        fn an_empty_existing_folder_is_reused() {
            // Arrange
            let runner = FakeRunner::new().always(
                &["lsblk"],
                fs_node("sdb1", r#""fstype":"ext4","label":"x""#),
            );
            let rig = Rig::new(runner, FakeSys::new().with_dir("/run/media/ann/x"));
            let c = clock();
            // Act
            let r = mount_dev(&rig.ctx(), &env(&c), "/dev/sdb1", None);
            // Assert
            assert_eq!(r.ok().flatten().as_deref(), Some("/run/media/ann/x"));
        }

        #[test]
        fn given_target_is_used_as_it_is() {
            // Arrange
            let rig = rig_with(r#""fstype":"ext4""#);
            let c = clock();
            // Act
            let r = mount_dev(&rig.ctx(), &env(&c), "/dev/sdb1", Some("/mnt/data/"));
            // Assert
            assert_eq!(r.ok().flatten().as_deref(), Some("/mnt/data"));
            assert_eq!(
                mount_cmd(&rig).as_deref(),
                Some("mount /dev/sdb1 /mnt/data")
            );
        }

        #[test]
        fn target_that_is_a_mount_point_is_refused() {
            // Arrange
            let runner =
                FakeRunner::new().always(&["lsblk"], fs_node("sdb1", r#""fstype":"ext4""#));
            let rig = Rig::new(runner, FakeSys::new().with_mountpoint("/mnt/data"));
            let c = clock();
            // Act
            let r = mount_dev(&rig.ctx(), &env(&c), "/dev/sdb1", Some("/mnt/data"));
            // Assert
            assert_eq!(
                r.err().map(|e| e.user),
                Some("/mnt/data already has something mounted on it".to_string())
            );
            assert!(mount_cmd(&rig).is_none() && rig.sys.ops().is_empty());
        }

        #[test]
        fn target_with_files_in_it_is_refused() {
            // Arrange
            let runner =
                FakeRunner::new().always(&["lsblk"], fs_node("sdb1", r#""fstype":"ext4""#));
            let sys = FakeSys::new()
                .with_dir("/mnt/data")
                .with_file("/mnt/data/a", "");
            let rig = Rig::new(runner, sys);
            let c = clock();
            // Act
            let r = mount_dev(&rig.ctx(), &env(&c), "/dev/sdb1", Some("/mnt/data"));
            // Assert
            assert_eq!(
                r.err().map(|e| e.user),
                Some("/mnt/data is not empty — pick another folder".to_string())
            );
        }

        #[test]
        fn foreign_owner_filesystems_get_uid_gid_umask_options() {
            // Arrange
            let c = clock();
            let results: Vec<(String, Option<String>)> = ["vfat", "exfat", "ntfs", "ntfs3"]
                .iter()
                .map(|fs| {
                    let rig = rig_exfat(&format!(r#""fstype":"{fs}""#), KERNEL_EXFAT);
                    let _ = mount_dev(&rig.ctx(), &env(&c), "/dev/sdb1", None);
                    (fs.to_string(), mount_cmd(&rig))
                })
                .collect();
            // Assert
            for (fs, cmd) in results {
                assert_eq!(
                    cmd.as_deref(),
                    Some("mount -o uid=1000,gid=1001,umask=077 /dev/sdb1 /run/media/ann/sdb1"),
                    "{fs}"
                );
            }
        }

        #[test]
        fn mac_exfat_adds_exfat_fuse_before_the_options() {
            // Arrange
            let rig = rig_with(r#""fstype":"exfat""#);
            let e = Env::new(user(), "/media".into(), true);
            // Act
            let r = mount_dev(&rig.ctx(), &e, "/dev/sdb1", None);
            // Assert
            assert!(r.is_ok());
            assert_eq!(
                mount_cmd(&rig).as_deref(),
                Some("mount -t exfat-fuse -o uid=1000,gid=1001,umask=077 /dev/sdb1 /media/sdb1")
            );
        }

        #[test]
        fn kernel_without_exfat_and_helper_present_uses_exfat_fuse() {
            // Arrange
            let runner =
                FakeRunner::new().always(&["lsblk"], fs_node("sdb1", r#""fstype":"exfat""#));
            let sys = FakeSys::new()
                .with_file(config::PROC_FILESYSTEMS, KERNEL_PLAIN)
                .with_file("/usr/sbin/mount.exfat-fuse", "");
            let rig = Rig::new(runner, sys);
            let c = clock();
            // Act
            let r = mount_dev(&rig.ctx(), &env(&c), "/dev/sdb1", None);
            // Assert
            assert!(r.is_ok());
            assert_eq!(
                mount_cmd(&rig).as_deref(),
                Some("mount -t exfat-fuse -o uid=1000,gid=1001,umask=077 /dev/sdb1 /run/media/ann/sdb1")
            );
        }

        #[test]
        fn kernel_without_exfat_and_no_helper_is_refused() {
            // Arrange
            let rig = rig_exfat(r#""fstype":"exfat""#, KERNEL_PLAIN);
            let c = clock();
            // Act
            let r = mount_dev(&rig.ctx(), &env(&c), "/dev/sdb1", None);
            // Assert
            assert_eq!(
                r.err().map(|e| e.user),
                Some(config::EXFAT_UNSUPPORTED.to_string())
            );
            assert!(mount_cmd(&rig).is_none());
        }

        #[test]
        fn mac_ext4_has_no_exfat_fuse_and_linux_exfat_neither() {
            // Arrange
            let mac = rig_with(r#""fstype":"ext4""#);
            let linux = rig_exfat(r#""fstype":"exfat""#, KERNEL_EXFAT);
            let c = clock();
            // Act
            let _ = mount_dev(
                &mac.ctx(),
                &Env::new(user(), "/media".into(), true),
                "/dev/sdb1",
                None,
            );
            let _ = mount_dev(&linux.ctx(), &env(&c), "/dev/sdb1", None);
            // Assert
            assert_eq!(
                mount_cmd(&mac).as_deref(),
                Some("mount /dev/sdb1 /media/sdb1")
            );
            assert!(!mount_cmd(&linux).unwrap_or_default().contains("-t"));
        }

        #[test]
        fn mac_calls_the_share_hook_with_name_and_path_after_mounting() {
            // Arrange
            let rig = rig_with(r#""fstype":"ext4","label":"pics""#);
            let hooks = FakeHooks::default();
            let e = Env::new(user(), "/media".into(), true).with_hooks(&hooks);
            // Act
            let r = mount_dev(&rig.ctx(), &e, "/dev/sdb1", None);
            // Assert
            assert!(r.is_ok());
            assert_eq!(
                *hooks.calls.lock().unwrap_or_else(|e| e.into_inner()),
                ["share pics /media/pics"]
            );
        }

        #[test]
        fn linux_never_calls_the_hooks() {
            // Arrange
            let rig = rig_with(r#""fstype":"ext4""#);
            let hooks = FakeHooks::default();
            let c = clock();
            let e = env(&c).with_hooks(&hooks);
            // Act
            let _ = mount_dev(&rig.ctx(), &e, "/dev/sdb1", None);
            // Assert
            assert!(hooks.calls.lock().map(|c| c.is_empty()).unwrap_or(false));
        }

        #[test]
        fn device_without_filesystem_logs_a_warning_and_returns_none() {
            // Arrange
            let rig = rig_with("");
            let c = clock();
            // Act
            let r = mount_dev(&rig.ctx(), &env(&c), "/dev/sdb1", None);
            // Assert
            assert!(matches!(r, Ok(None)));
            assert_eq!(
                rig.logs(),
                ["/dev/sdb1: nothing mountable (no filesystem) — left unmounted"]
            );
            assert!(mount_cmd(&rig).is_none());
        }

        #[test]
        fn luks_lvm_and_swap_are_not_mountable() {
            // Arrange
            let c = clock();
            // Act
            let logs: Vec<String> = ["crypto_LUKS", "LVM2_member", "swap"]
                .iter()
                .map(|fs| {
                    let rig = rig_with(&format!(r#""fstype":"{fs}""#));
                    let r = mount_dev(&rig.ctx(), &env(&c), "/dev/sdb1", None);
                    assert!(matches!(r, Ok(None)));
                    rig.logs().remove(0)
                })
                .collect();
            // Assert
            assert_eq!(
                logs,
                [
                    "/dev/sdb1: nothing mountable (crypto_LUKS) — left unmounted",
                    "/dev/sdb1: nothing mountable (LVM2_member) — left unmounted",
                    "/dev/sdb1: nothing mountable (swap) — left unmounted",
                ]
            );
        }

        #[test]
        fn vanished_device_is_nothing_mountable() {
            // Arrange
            let runner = FakeRunner::new().always(&["lsblk"], lsblk(""));
            let rig = Rig::new(runner, FakeSys::new());
            let c = clock();
            // Act
            let r = mount_dev(&rig.ctx(), &env(&c), "/dev/sdb1", None);
            // Assert
            assert!(matches!(r, Ok(None)));
        }

        #[test]
        fn already_mounted_returns_the_first_mount_point_and_runs_no_mount() {
            // Arrange
            let rig = rig_with(r#""fstype":"ext4","mountpoints":["/mnt/a","/mnt/b"]"#);
            let c = clock();
            // Act
            let r = mount_dev(&rig.ctx(), &env(&c), "/dev/sdb1", Some("/elsewhere"));
            // Assert
            assert_eq!(r.ok().flatten().as_deref(), Some("/mnt/a"));
            assert!(mount_cmd(&rig).is_none() && rig.sys.ops().is_empty());
        }

        #[test]
        fn mount_failure_is_the_python_error_with_the_stderr_line() {
            // Arrange
            let runner = FakeRunner::new()
                .always(&["lsblk"], fs_node("sdb1", r#""fstype":"ext4""#))
                .always(&["mount"], Output::fail(32, "wrong fs type\n"));
            let rig = Rig::new(runner, FakeSys::new());
            let c = clock();
            // Act
            let r = mount_dev(&rig.ctx(), &env(&c), "/dev/sdb1", None);
            // Assert
            assert_eq!(
                r.err().map(|e| e.user),
                Some("mount failed (exit 32)".to_string())
            );
            assert!(rig.logs().contains(&"wrong fs type".to_string()));
        }

        #[test]
        fn mkdir_failure_is_an_error_before_mount_runs() {
            // Arrange
            let runner =
                FakeRunner::new().always(&["lsblk"], fs_node("sdb1", r#""fstype":"ext4""#));
            let sys = FakeSys::new().failing("mkdir_p", ErrorKind::PermissionDenied);
            let rig = Rig::new(runner, sys);
            let c = clock();
            // Act
            let r = mount_dev(&rig.ctx(), &env(&c), "/dev/sdb1", None);
            // Assert
            assert!(r.is_err() && mount_cmd(&rig).is_none());
        }
    }

    mod umount_tree {
        use super::*;

        fn crypt_tree(mount: &str) -> Dev {
            let crypt = node(
                "cryptic-vaults_sdb1",
                "crypt",
                &format!(r#""mountpoints":["{mount}"]"#),
            );
            let part = node(
                "sdb1",
                "part",
                &format!(r#""fstype":"crypto_LUKS","children":[{crypt}]"#),
            );
            tree(&node("sdb", "disk", &format!(r#""children":[{part}]"#)))
        }

        #[test]
        fn unmounts_deepest_first_removes_the_folder_and_locks_the_mapper() {
            // Arrange
            let dev = crypt_tree("/run/media/ann/vault");
            let sys = FakeSys::new().with_dir("/run/media/ann/vault");
            let rig = Rig::new(FakeRunner::new(), sys);
            let c = clock();
            // Act
            let r = umount_tree(&rig.ctx(), &env(&c), &dev);
            // Assert
            assert!(r.is_ok());
            assert_eq!(
                rig.commands(),
                [
                    "umount /run/media/ann/vault",
                    "cryptsetup close cryptic-vaults_sdb1"
                ]
            );
            assert_eq!(rig.sys.ops(), [SysOp::Rmdir("/run/media/ann/vault".into())]);
        }

        #[test]
        fn folder_outside_the_mount_base_is_left_alone() {
            // Arrange
            let dev = crypt_tree("/mnt/mine");
            let sys = FakeSys::new().with_dir("/mnt/mine");
            let rig = Rig::new(FakeRunner::new(), sys);
            let c = clock();
            // Act
            let r = umount_tree(&rig.ctx(), &env(&c), &dev);
            // Assert
            assert!(r.is_ok() && rig.sys.ops().is_empty());
        }

        #[test]
        fn rmdir_failure_is_ignored() {
            // Arrange
            let dev = crypt_tree("/run/media/ann/vault");
            let sys = FakeSys::new().failing("rmdir", ErrorKind::PermissionDenied);
            let rig = Rig::new(FakeRunner::new(), sys);
            let c = clock();
            // Act
            let r = umount_tree(&rig.ctx(), &env(&c), &dev);
            // Assert
            assert!(r.is_ok());
        }

        #[test]
        fn swap_is_turned_off_not_unmounted() {
            // Arrange
            let part = node(
                "sdb2",
                "part",
                r#""fstype":"swap","mountpoints":["[SWAP]"]"#,
            );
            let dev = tree(&node("sdb", "disk", &format!(r#""children":[{part}]"#)));
            let rig = Rig::new(FakeRunner::new(), FakeSys::new());
            let c = clock();
            // Act
            let r = umount_tree(&rig.ctx(), &env(&c), &dev);
            // Assert
            assert!(r.is_ok());
            assert_eq!(rig.commands(), ["swapoff /dev/sdb2"]);
        }

        #[test]
        fn busy_target_stops_with_the_exit_code_and_logs_the_stderr_line() {
            // Arrange
            let dev = crypt_tree("/run/media/ann/vault");
            let runner =
                FakeRunner::new().always(&["umount"], Output::fail(32, "target is busy\n"));
            let rig = Rig::new(runner, FakeSys::new());
            let c = clock();
            // Act
            let r = umount_tree(&rig.ctx(), &env(&c), &dev);
            // Assert
            assert_eq!(
                r.err().map(|e| e.user),
                Some("umount failed (exit 32)".to_string())
            );
            assert!(rig.logs().contains(&"target is busy".to_string()));
            assert!(!rig.commands().iter().any(|c| c.starts_with("cryptsetup")));
        }

        #[test]
        fn nothing_mounted_runs_nothing() {
            // Arrange
            let dev = tree(&node("sdb", "disk", ""));
            let rig = Rig::new(FakeRunner::new(), FakeSys::new());
            let c = clock();
            // Act
            let r = umount_tree(&rig.ctx(), &env(&c), &dev);
            // Assert
            assert!(r.is_ok() && rig.runner.calls().is_empty());
        }

        #[test]
        fn mac_unshares_before_each_umount() {
            // Arrange
            let dev = crypt_tree("/media/vault");
            let hooks = FakeHooks::default();
            let e = Env::new(user(), "/media".into(), true).with_hooks(&hooks);
            let rig = Rig::new(FakeRunner::new(), FakeSys::new());
            // Act
            let r = umount_tree(&rig.ctx(), &e, &dev);
            // Assert
            assert!(r.is_ok());
            assert_eq!(
                *hooks.calls.lock().unwrap_or_else(|e| e.into_inner()),
                ["unshare vault /media/vault"]
            );
            assert_eq!(rig.commands()[0], "umount /media/vault");
        }

        #[test]
        fn mac_unshare_failure_stops_before_umount() {
            // Arrange
            let dev = crypt_tree("/media/vault");
            let hooks = FakeHooks {
                fail_unshare: true,
                ..FakeHooks::default()
            };
            let e = Env::new(user(), "/media".into(), true).with_hooks(&hooks);
            let rig = Rig::new(FakeRunner::new(), FakeSys::new());
            // Act
            let r = umount_tree(&rig.ctx(), &e, &dev);
            // Assert
            assert!(r.is_err() && rig.runner.calls().is_empty());
        }
    }
}
