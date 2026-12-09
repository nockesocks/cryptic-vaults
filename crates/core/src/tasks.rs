//! The eight background tasks, each a whole user action: log text, `✔` lines and progress as in the Python app.
//! A task gets its arguments by value; the passphrases in them are wiped when the task ends.

use std::path::Path;

use crate::config;
use crate::ctx::Ctx;
use crate::device::Dev;
use crate::error::{OpError, TaskError};
use crate::naming;
use crate::ops::fs::{chown_root, mkfs, relabel, relabel_target};
use crate::ops::luks;
use crate::ops::mount::{find, mount_dev, umount_tree};
use crate::ops::part::{set_part_label, single_partition};
use crate::ops::wipe::{wipe, write_counted, Fill, WipeMode};
use crate::ops::{base_name, Env};
use crate::runner::Cmd;
use crate::secret::Secret;

fn is_disk(dev: &Dev) -> bool {
    dev.dev_type == config::DEV_DISK
}

fn wipefs(ctx: &Ctx, path: &str) -> Result<(), OpError> {
    ctx.run(Cmd::new(&["wipefs", "-a", path]))?;
    Ok(())
}

// ───────────── mount ─────────────

pub struct MountArgs<'a> {
    pub env: &'a Env<'a>,
    /// A LUKS device (locked or unlocked), an attached container, or a plain filesystem.
    pub dev: &'a Dev,
    /// Needed only while the device is still locked.
    pub pw: Option<Secret>,
    /// Where to mount; `None` or empty picks a folder under the mount base.
    pub target: Option<String>,
}

pub fn task_mount(ctx: &Ctx, args: MountArgs) -> Result<(), TaskError> {
    let (env, dev) = (args.env, args.dev);
    let mapper = match dev.mapper() {
        None if dev.is_luks() => {
            let Some(pw) = &args.pw else {
                return Err(OpError::new("a passphrase is needed to unlock this drive").into());
            };
            luks::open(ctx, &dev.path, pw, &naming::mapper_name(&dev.kname))?
        }
        Some(open) => open.path.clone(),
        None => dev.path.clone(),
    };
    if mount_dev(ctx, env, &mapper, args.target.as_deref())?.is_none() {
        return Err(OpError::new(
            "unlocked, but there is no filesystem to mount — format it with [f]",
        )
        .into());
    }
    Ok(())
}

// ───────────── unmount ─────────────

pub struct UmountArgs<'a> {
    pub env: &'a Env<'a>,
    pub dev: &'a Dev,
}

pub fn task_umount(ctx: &Ctx, args: UmountArgs) -> Result<(), TaskError> {
    umount_tree(ctx, args.env, args.dev)?;
    let locked = if args.dev.mapper().is_some() {
        " and locked"
    } else {
        ""
    };
    ctx.ok(&format!("✔ {} unmounted{locked}", args.dev.path));
    Ok(())
}

// ───────────── edit ─────────────

pub struct FsLabelChange {
    /// The filesystem's device (a mapper's path for an unlocked volume).
    pub fsdev: String,
    pub fstype: String,
    pub label: String,
}

pub struct PassphraseChange {
    pub current: Secret,
    pub new: Secret,
}

/// What an edit changes; every part is optional and they run in this order.
#[derive(Default)]
pub struct EditChanges {
    pub partname: Option<String>,
    pub lukslabel: Option<String>,
    pub fslabel: Option<FsLabelChange>,
    pub newpw: Option<PassphraseChange>,
}

pub struct EditArgs<'a> {
    pub env: &'a Env<'a>,
    pub dev: &'a Dev,
    pub changes: EditChanges,
}

pub fn task_edit(ctx: &Ctx, args: EditArgs) -> Result<(), TaskError> {
    let (env, dev, changes) = (args.env, args.dev, args.changes);
    if let Some(name) = &changes.partname {
        set_part_label(ctx, dev, name)?;
    }
    if let Some(label) = &changes.lukslabel {
        luks::set_label(ctx, &dev.path, label)?;
    }
    if let Some(change) = &changes.fslabel {
        let mounts = find(ctx, env, &change.fsdev)?
            .map(|d| d.mounts.clone())
            .unwrap_or_default();
        let target = relabel_target(&change.fstype, &change.fsdev, &mounts);
        relabel(ctx, &change.fstype, target, &change.label)?;
    }
    if let Some(change) = &changes.newpw {
        luks::change_key(ctx, &dev.path, &change.current, &change.new)?;
    }
    ctx.settle();
    ctx.ok("✔ changes saved");
    Ok(())
}

// ───────────── attach ─────────────

pub struct AttachArgs<'a> {
    pub env: &'a Env<'a>,
    pub file: String,
    pub pw: Secret,
}

/// Opens a container file and mounts it; a container without a filesystem is logged, not an error.
pub fn task_attach(ctx: &Ctx, args: AttachArgs) -> Result<(), TaskError> {
    let name = naming::container_mapper_name(&args.file);
    let mapper = luks::open(ctx, &args.file, &args.pw, &name)?;
    mount_dev(ctx, args.env, &mapper, None)?;
    Ok(())
}

// ───────────── encrypt ─────────────

pub struct EncryptArgs<'a> {
    pub env: &'a Env<'a>,
    pub dev: &'a Dev,
    pub pw: Secret,
    pub fs: String,
    pub label: String,
    /// Leave the new volume unlocked and mounted.
    pub keep_open: bool,
}

pub fn task_encrypt(ctx: &Ctx, args: EncryptArgs) -> Result<(), TaskError> {
    let (env, dev) = (args.env, args.dev);
    umount_tree(ctx, env, dev)?;
    let target = if is_disk(dev) {
        single_partition(ctx, env, &dev.path)?
    } else {
        wipefs(ctx, &dev.path)?;
        dev.path.clone()
    };
    ctx.progress(Some(config::PROGRESS_FORMATTED));
    luks::format(ctx, &target, &args.pw, &args.label)?;
    ctx.progress(Some(config::PROGRESS_ENCRYPTED));
    let name = match find(ctx, env, &target)? {
        Some(t) => naming::mapper_name(&t.kname),
        None => format!("{}{}", config::MAPPER_PREFIX, base_name(&target)),
    };
    let mapper = luks::open(ctx, &target, &args.pw, &name)?;
    mkfs(ctx, &mapper, &args.fs, &args.label)?;
    ctx.progress(Some(config::PROGRESS_FS_MADE));
    let mnt = mount_dev(ctx, env, &mapper, None)?;
    chown_root(ctx, &env.user, mnt.as_deref(), &args.fs)?;
    if !args.keep_open {
        if let Some(mnt) = &mnt {
            ctx.run(Cmd::new(&["umount", mnt]))?;
            ctx.sys.rmdir(Path::new(mnt)).map_err(|e| {
                OpError::with_detail(format!("could not remove {mnt}"), e.to_string())
            })?;
        }
        luks::close(ctx, &name)?;
    }
    ctx.ok(&format!("✔ {target} is now LUKS2-encrypted ({})", args.fs));
    Ok(())
}

// ───────────── container ─────────────

pub struct ContainerArgs<'a> {
    pub env: &'a Env<'a>,
    /// The folder the file goes in.
    pub mnt: String,
    pub filename: String,
    pub size: u64,
    pub pw: Secret,
    pub fs: String,
    pub label: String,
    /// Fill the file with random bytes instead of leaving it sparse.
    pub fill_random: bool,
}

/// Best effort: a half-written container file must not stay behind.
fn remove_partial(ctx: &Ctx, path: &str) {
    let _ = ctx.run(Cmd::new(&["rm", "-f", "--", path]).check(false));
}

pub fn task_container(ctx: &Ctx, args: ContainerArgs) -> Result<(), TaskError> {
    let env = args.env;
    let plain = !args.filename.is_empty()
        && !args.filename.contains('/')
        && args.filename != "."
        && args.filename != "..";
    if !plain {
        return Err(OpError::new("give a plain file name").into());
    }
    let path = Path::new(&args.mnt).join(&args.filename);
    let path_text = path.to_string_lossy().into_owned();
    if ctx.sys.path_exists(&path) {
        return Err(OpError::new(format!("{path_text} already exists")).into());
    }
    let free = ctx.sys.statvfs_free(Path::new(&args.mnt)).map_err(|e| {
        OpError::with_detail(
            format!("cannot read the free space of {}", args.mnt),
            e.to_string(),
        )
    })?;
    if args.size > free {
        return Err(OpError::new(format!(
            "not enough free space on {} ({} free)",
            args.mnt,
            naming::human(Some(free))
        ))
        .into());
    }
    if args.fill_random {
        let written = write_counted(ctx, env, &path_text, args.size, Fill::Random, true, 0);
        if !matches!(written, Ok(n) if n >= args.size) {
            remove_partial(ctx, &path_text);
        }
        if written? < args.size {
            return Err(OpError::new(format!("not enough free space on {}", args.mnt)).into());
        }
    } else {
        // Made here, not by fallocate or truncate: new, mode 0600, never through a symbolic link.
        ctx.sys.open_write(&path, true).map_err(|e| {
            OpError::with_detail(format!("cannot create {path_text}"), e.to_string())
        })?;
        let size = args.size.to_string();
        let allocated = ctx
            .run(Cmd::new(&["fallocate", "-l", &size, &path_text]).check(false))
            .is_ok_and(|o| o.code == 0);
        if !allocated {
            ctx.run(Cmd::new(&["truncate", "-s", &size, &path_text]))?;
        }
    }
    // exfat and vfat have no owners: failing here is fine.
    if ctx.sys.chown(&path, env.user.uid, env.user.gid).is_ok() {
        let _ = ctx.sys.chmod(&path, config::CONTAINER_FILE_MODE);
    }
    ctx.progress(Some(config::PROGRESS_CONTAINER_FILLED));
    luks::format(ctx, &path_text, &args.pw, &args.label)?;
    let name = naming::container_mapper_name(&path_text);
    let mapper = luks::open(ctx, &path_text, &args.pw, &name)?;
    mkfs(ctx, &mapper, &args.fs, &args.label)?;
    let mnt = mount_dev(ctx, env, &mapper, None)?;
    chown_root(ctx, &env.user, mnt.as_deref(), &args.fs)?;
    ctx.ok(&format!(
        "✔ container {path_text} created, unlocked and mounted"
    ));
    ctx.info("re-open later with a (attach container)");
    Ok(())
}

// ───────────── format ─────────────

pub struct FormatArgs<'a> {
    pub env: &'a Env<'a>,
    pub dev: &'a Dev,
    pub fs: String,
    pub label: String,
}

pub fn task_format(ctx: &Ctx, args: FormatArgs) -> Result<(), TaskError> {
    let (env, dev) = (args.env, args.dev);
    if dev.dev_type == config::DEV_CRYPT {
        // The mapping stays open; only its filesystem is unmounted.
        for m in dev.all_mounts() {
            ctx.run(Cmd::new(&["umount", &m]))?;
        }
    } else {
        umount_tree(ctx, env, dev)?;
    }
    let target = if is_disk(dev) {
        single_partition(ctx, env, &dev.path)?
    } else {
        wipefs(ctx, &dev.path)?;
        dev.path.clone()
    };
    mkfs(ctx, &target, &args.fs, &args.label)?;
    let mnt = mount_dev(ctx, env, &target, None)?;
    chown_root(ctx, &env.user, mnt.as_deref(), &args.fs)?;
    ctx.ok(&format!("✔ {target} formatted as {}", args.fs));
    Ok(())
}

// ───────────── wipe ─────────────

pub struct WipeArgs<'a> {
    pub env: &'a Env<'a>,
    pub dev: &'a Dev,
    pub mode: WipeMode,
}

pub fn task_wipe(ctx: &Ctx, args: WipeArgs) -> Result<(), TaskError> {
    let (env, dev) = (args.env, args.dev);
    umount_tree(ctx, env, dev)?;
    for d in dev.walk().into_iter().rev() {
        if [config::DEV_PART, config::DEV_DISK, config::DEV_LOOP].contains(&d.dev_type.as_str()) {
            ctx.run(Cmd::new(&["wipefs", "-a", &d.path]).check(false))?;
        }
    }
    wipe(ctx, env, dev, args.mode)?;
    if is_disk(dev) {
        ctx.run(Cmd::new(&["blockdev", "--rereadpt", &dev.path]).check(false))?;
    }
    ctx.ok(&format!("✔ {} wiped ({})", dev.path, args.mode.name()));
    Ok(())
}

// ───────────── quit on a Mac ─────────────

/// The disks `q` must close on a Mac before the container goes away: every one that is not the system disk and
/// has a mount or an open encryption mapping.
pub fn quit_roots(roots: &[Dev]) -> Vec<&Dev> {
    roots
        .iter()
        .filter(|r| !r.is_system() && crate::mac::busy(r))
        .collect()
}

/// Closes every drive before quitting on a Mac (the mounts live in the container, which quits with the app):
/// unmounts and locks each busy disk. With nothing open it does nothing.
pub fn quit_close_all(ctx: &Ctx, env: &Env) -> Result<(), TaskError> {
    let (roots, _) = crate::device::load_devices(ctx.runner, ctx.sys, env.macos)?;
    for root in quit_roots(&roots) {
        ctx.check_cancel()?;
        umount_tree(ctx, env, root)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ctx::TaskEvent;
    use crate::device::{self, parse_devices};
    use crate::ops::testkit::{env, lsblk, node, sized_node, user, FakeClock, FakeHooks, Rig};
    use crate::runner::{FakeRunner, Output};
    use crate::sys::fake::SysOp;
    use crate::sys::FakeSys;
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    const PW: &str = "correct horse battery";
    const MIB: u64 = 1 << 20;

    fn clock() -> FakeClock {
        FakeClock::new(Duration::ZERO)
    }

    fn pw(text: &str) -> Secret {
        Secret::from_string(text.to_string())
    }

    fn dev_at(nodes: &str, path: &str) -> Dev {
        let roots = parse_devices(&lsblk(nodes).stdout, false).unwrap_or_default();
        device::find(&roots, path)
            .cloned()
            .unwrap_or_else(|| roots[0].clone())
    }

    /// sdb → sdb1 (LUKS) → mapper (ext4, label "secure"), as lsblk shows an unlocked, unmounted drive.
    fn unlocked_tree() -> Output {
        let crypt = node(
            "cryptic-vaults_sdb1",
            "crypt",
            r#""fstype":"ext4","label":"secure""#,
        );
        let part = node(
            "sdb1",
            "part",
            &format!(r#""fstype":"crypto_LUKS","children":[{crypt}]"#),
        );
        lsblk(&node("sdb", "disk", &format!(r#""children":[{part}]"#)))
    }

    fn locked_part() -> Dev {
        let part = node("sdb1", "part", r#""fstype":"crypto_LUKS""#);
        dev_at(
            &node("sdb", "disk", &format!(r#""children":[{part}]"#)),
            "/dev/sdb1",
        )
    }

    fn cmds(rig: &Rig) -> Vec<String> {
        rig.commands()
            .into_iter()
            .filter(|c| !c.starts_with("lsblk"))
            .collect()
    }

    fn events_progress(events: &[TaskEvent]) -> Vec<f64> {
        events
            .iter()
            .filter_map(|e| match e {
                TaskEvent::Progress(Some(f)) => Some(*f),
                _ => None,
            })
            .collect()
    }

    fn texts(events: &[TaskEvent]) -> Vec<String> {
        events
            .iter()
            .filter_map(|e| match e {
                TaskEvent::Log(_, t) => Some(t.clone()),
                _ => None,
            })
            .collect()
    }

    fn clean(rig: &Rig, secrets: &[&str]) -> bool {
        let all = rig.commands().join("\n") + &texts(&rig.events()).join("\n");
        secrets.iter().all(|s| !all.contains(s))
    }

    mod task_mount {
        use super::*;

        fn unlocked_rig() -> Rig {
            Rig::new(
                FakeRunner::new().always(&["lsblk"], unlocked_tree()),
                FakeSys::new(),
            )
        }

        #[test]
        fn locked_luks_is_unlocked_then_mounted_with_the_passphrase_only_on_stdin() {
            // Arrange
            let rig = unlocked_rig();
            let c = clock();
            let e = env(&c);
            let dev = locked_part();
            // Act
            let res = task_mount(
                &rig.ctx(),
                MountArgs {
                    env: &e,
                    dev: &dev,
                    pw: Some(pw(PW)),
                    target: None,
                },
            );
            // Assert
            assert_eq!(res, Ok(()));
            assert_eq!(
                cmds(&rig),
                [
                    "cryptsetup open --type luks --key-file=- /dev/sdb1 cryptic-vaults_sdb1",
                    "udevadm settle",
                    "mount /dev/mapper/cryptic-vaults_sdb1 /run/media/ann/secure",
                ]
            );
            assert!(rig.runner.calls()[0].stdin_is(PW.as_bytes()));
            let logs = texts(&rig.events());
            assert!(
                logs.contains(&"unlocked /dev/sdb1 → /dev/mapper/cryptic-vaults_sdb1".to_string())
            );
            assert!(logs.contains(
                &"mounted /dev/mapper/cryptic-vaults_sdb1 → /run/media/ann/secure".to_string()
            ));
        }

        #[test]
        fn passphrase_is_in_no_argv_and_no_log() {
            // Arrange
            let rig = unlocked_rig();
            let c = clock();
            let e = env(&c);
            let dev = locked_part();
            // Act
            let _ = task_mount(
                &rig.ctx(),
                MountArgs {
                    env: &e,
                    dev: &dev,
                    pw: Some(pw(PW)),
                    target: None,
                },
            );
            // Assert
            assert!(clean(&rig, &[PW]));
        }

        #[test]
        fn wrong_passphrase_stops_before_any_mount() {
            // Arrange
            let runner =
                FakeRunner::new().always(&["cryptsetup"], Output::fail(2, "No key available\n"));
            let rig = Rig::new(runner, FakeSys::new());
            let c = clock();
            let e = env(&c);
            let dev = locked_part();
            // Act
            let res = task_mount(
                &rig.ctx(),
                MountArgs {
                    env: &e,
                    dev: &dev,
                    pw: Some(pw("bad")),
                    target: None,
                },
            );
            // Assert
            assert_eq!(
                res,
                Err(TaskError::WrongPassphrase("wrong passphrase".into()))
            );
            assert_eq!(cmds(&rig).len(), 1);
        }

        #[test]
        fn locked_without_a_passphrase_is_an_error_and_runs_nothing() {
            // Arrange
            let rig = unlocked_rig();
            let c = clock();
            let e = env(&c);
            let dev = locked_part();
            // Act
            let res = task_mount(
                &rig.ctx(),
                MountArgs {
                    env: &e,
                    dev: &dev,
                    pw: None,
                    target: None,
                },
            );
            // Assert
            assert_eq!(
                res.err().map(|e| e.to_string()),
                Some("a passphrase is needed to unlock this drive".to_string())
            );
            assert!(rig.runner.calls().is_empty());
        }

        #[test]
        fn already_unlocked_mounts_the_mapper_without_cryptsetup() {
            // Arrange
            let rig = unlocked_rig();
            let c = clock();
            let e = env(&c);
            let roots = parse_devices(&unlocked_tree().stdout, false).unwrap_or_default();
            let dev = device::find(&roots, "/dev/sdb1")
                .cloned()
                .unwrap_or_else(|| roots[0].clone());
            // Act
            let res = task_mount(
                &rig.ctx(),
                MountArgs {
                    env: &e,
                    dev: &dev,
                    pw: None,
                    target: Some("/mnt/v".into()),
                },
            );
            // Assert
            assert_eq!(res, Ok(()));
            assert_eq!(
                cmds(&rig),
                [
                    "udevadm settle",
                    "mount /dev/mapper/cryptic-vaults_sdb1 /mnt/v"
                ]
            );
        }

        #[test]
        fn plain_filesystem_is_mounted_directly() {
            // Arrange
            let part = node("sdc1", "part", r#""fstype":"ext4","label":"usb""#);
            let runner = FakeRunner::new().always(&["lsblk"], lsblk(&part));
            let rig = Rig::new(runner, FakeSys::new());
            let c = clock();
            let e = env(&c);
            let dev = dev_at(&part, "/dev/sdc1");
            // Act
            let res = task_mount(
                &rig.ctx(),
                MountArgs {
                    env: &e,
                    dev: &dev,
                    pw: None,
                    target: None,
                },
            );
            // Assert
            assert_eq!(res, Ok(()));
            assert_eq!(
                cmds(&rig).last().map(String::as_str),
                Some("mount /dev/sdc1 /run/media/ann/usb")
            );
        }

        #[test]
        fn no_filesystem_after_unlock_warns_then_fails_with_the_format_hint() {
            // Arrange
            let crypt = node("cryptic-vaults_sdb1", "crypt", "");
            let part = node(
                "sdb1",
                "part",
                &format!(r#""fstype":"crypto_LUKS","children":[{crypt}]"#),
            );
            let runner = FakeRunner::new().always(
                &["lsblk"],
                lsblk(&node("sdb", "disk", &format!(r#""children":[{part}]"#))),
            );
            let rig = Rig::new(runner, FakeSys::new());
            let c = clock();
            let e = env(&c);
            let dev = locked_part();
            // Act
            let res = task_mount(
                &rig.ctx(),
                MountArgs {
                    env: &e,
                    dev: &dev,
                    pw: Some(pw(PW)),
                    target: None,
                },
            );
            // Assert
            assert_eq!(
                res.err().map(|e| e.to_string()),
                Some(
                    "unlocked, but there is no filesystem to mount — format it with [f]"
                        .to_string()
                )
            );
            assert!(texts(&rig.events())
                .contains(&"/dev/mapper/cryptic-vaults_sdb1: nothing mountable (no filesystem) — left unmounted".to_string()));
        }

        #[test]
        fn target_with_files_is_refused_after_unlocking() {
            // Arrange
            let runner = FakeRunner::new().always(&["lsblk"], unlocked_tree());
            let sys = FakeSys::new().with_dir("/mnt/v").with_file("/mnt/v/x", "");
            let rig = Rig::new(runner, sys);
            let c = clock();
            let e = env(&c);
            let dev = locked_part();
            // Act
            let res = task_mount(
                &rig.ctx(),
                MountArgs {
                    env: &e,
                    dev: &dev,
                    pw: Some(pw(PW)),
                    target: Some("/mnt/v".into()),
                },
            );
            // Assert
            assert_eq!(
                res.err().map(|e| e.to_string()),
                Some("/mnt/v is not empty — pick another folder".to_string())
            );
            assert!(!cmds(&rig).iter().any(|c| c.starts_with("mount ")));
        }

        #[test]
        fn exfat_on_the_mac_uses_exfat_fuse_and_shares_the_folder() {
            // Arrange
            let part = node("sdc1", "part", r#""fstype":"exfat","label":"cam""#);
            let runner = FakeRunner::new().always(&["lsblk"], lsblk(&part));
            let rig = Rig::new(runner, FakeSys::new());
            let hooks = FakeHooks::default();
            let e = Env::new(user(), "/media".into(), true).with_hooks(&hooks);
            let dev = dev_at(&part, "/dev/sdc1");
            // Act
            let res = task_mount(
                &rig.ctx(),
                MountArgs {
                    env: &e,
                    dev: &dev,
                    pw: None,
                    target: None,
                },
            );
            // Assert
            assert_eq!(res, Ok(()));
            assert_eq!(
                cmds(&rig).last().map(String::as_str),
                Some("mount -t exfat-fuse -o uid=1000,gid=1001,umask=077 /dev/sdc1 /media/cam")
            );
            assert_eq!(
                *hooks.calls.lock().unwrap_or_else(|e| e.into_inner()),
                ["share cam /media/cam"]
            );
        }
    }

    mod task_umount {
        use super::*;

        fn mounted_tree(with_mapper: bool) -> Dev {
            let inner = if with_mapper {
                let crypt = node(
                    "cryptic-vaults_sdb1",
                    "crypt",
                    r#""fstype":"ext4","mountpoints":["/run/media/ann/secure"]"#,
                );
                format!(r#""fstype":"crypto_LUKS","children":[{crypt}]"#)
            } else {
                r#""fstype":"ext4","mountpoints":["/run/media/ann/secure"]"#.to_string()
            };
            let part = node("sdb1", "part", &inner);
            dev_at(
                &node("sdb", "disk", &format!(r#""children":[{part}]"#)),
                "/dev/sdb1",
            )
        }

        #[test]
        fn encrypted_volume_is_unmounted_and_locked() {
            // Arrange
            let sys = FakeSys::new().with_dir("/run/media/ann/secure");
            let rig = Rig::new(FakeRunner::new(), sys);
            let c = clock();
            let e = env(&c);
            let dev = mounted_tree(true);
            // Act
            let res = task_umount(&rig.ctx(), UmountArgs { env: &e, dev: &dev });
            // Assert
            assert_eq!(res, Ok(()));
            assert_eq!(
                cmds(&rig),
                [
                    "umount /run/media/ann/secure",
                    "cryptsetup close cryptic-vaults_sdb1"
                ]
            );
            assert_eq!(
                texts(&rig.events()).last().map(String::as_str),
                Some("✔ /dev/sdb1 unmounted and locked")
            );
        }

        #[test]
        fn plain_volume_is_only_unmounted() {
            // Arrange
            let rig = Rig::new(FakeRunner::new(), FakeSys::new());
            let c = clock();
            let e = env(&c);
            let dev = mounted_tree(false);
            // Act
            let res = task_umount(&rig.ctx(), UmountArgs { env: &e, dev: &dev });
            // Assert
            assert_eq!(res, Ok(()));
            assert_eq!(
                texts(&rig.events()).last().map(String::as_str),
                Some("✔ /dev/sdb1 unmounted")
            );
        }

        #[test]
        fn busy_target_fails_without_the_done_line() {
            // Arrange
            let runner =
                FakeRunner::new().always(&["umount"], Output::fail(32, "target is busy\n"));
            let rig = Rig::new(runner, FakeSys::new());
            let c = clock();
            let e = env(&c);
            let dev = mounted_tree(false);
            // Act
            let res = task_umount(&rig.ctx(), UmountArgs { env: &e, dev: &dev });
            // Assert
            assert_eq!(
                res.err().map(|e| e.to_string()),
                Some("umount failed (exit 32)".to_string())
            );
            let logs = texts(&rig.events());
            assert!(
                logs.contains(&"target is busy".to_string())
                    && !logs.iter().any(|l| l.starts_with('✔'))
            );
        }
    }

    mod task_edit {
        use super::*;

        fn partition() -> Dev {
            let part = node("sdb1", "part", r#""fstype":"crypto_LUKS""#);
            dev_at(
                &node("sdb", "disk", &format!(r#""children":[{part}]"#)),
                "/dev/sdb1",
            )
        }

        #[test]
        fn every_change_runs_in_order_then_settles_and_confirms() {
            // Arrange
            let sys = FakeSys::new().with_file("/sys/class/block/sdb1/partition", "1\n");
            let runner = FakeRunner::new().always(
                &["lsblk"],
                lsblk(&node("sdb1", "part", r#""fstype":"ext4""#)),
            );
            let rig = Rig::new(runner, sys);
            let c = clock();
            let e = env(&c);
            let dev = partition();
            let changes = EditChanges {
                partname: Some("Backups".into()),
                lukslabel: Some("vault".into()),
                fslabel: Some(FsLabelChange {
                    fsdev: "/dev/sdb1".into(),
                    fstype: "ext4".into(),
                    label: "data".into(),
                }),
                newpw: Some(PassphraseChange {
                    current: pw("old-pass"),
                    new: pw("new-pass"),
                }),
            };
            // Act
            let res = task_edit(
                &rig.ctx(),
                EditArgs {
                    env: &e,
                    dev: &dev,
                    changes,
                },
            );
            // Assert
            assert_eq!(res, Ok(()));
            assert_eq!(
                cmds(&rig),
                [
                    "sfdisk --part-label /dev/sdb 1 Backups",
                    "cryptsetup config --label vault /dev/sdb1",
                    "e2label /dev/sdb1 data",
                    "cryptsetup luksChangeKey --key-file=- /dev/sdb1 /dev/fd/3",
                    "udevadm settle",
                ]
            );
            let calls = rig.runner.calls();
            let change = calls
                .iter()
                .find(|c| c.argv.get(1).map(String::as_str) == Some("luksChangeKey"));
            assert!(change.is_some_and(|c| c.stdin_is(b"old-pass") && c.extra_fd_is(b"new-pass")));
            let logs = texts(&rig.events());
            assert_eq!(
                &logs[logs.len() - 2..],
                ["passphrase changed", "✔ changes saved"]
            );
            assert!(
                !logs.join("\n").contains("-pass") && !rig.commands().join("\n").contains("-pass")
            );
        }

        #[test]
        fn mounted_btrfs_is_relabelled_through_its_mount_point() {
            // Arrange
            let runner = FakeRunner::new().always(
                &["lsblk"],
                lsblk(&node(
                    "sdb1",
                    "part",
                    r#""fstype":"btrfs","mountpoints":["/run/media/ann/b"]"#,
                )),
            );
            let rig = Rig::new(runner, FakeSys::new());
            let c = clock();
            let e = env(&c);
            let dev = partition();
            let changes = EditChanges {
                fslabel: Some(FsLabelChange {
                    fsdev: "/dev/sdb1".into(),
                    fstype: "btrfs".into(),
                    label: "x".into(),
                }),
                ..EditChanges::default()
            };
            // Act
            let res = task_edit(
                &rig.ctx(),
                EditArgs {
                    env: &e,
                    dev: &dev,
                    changes,
                },
            );
            // Assert
            assert_eq!(res, Ok(()));
            assert_eq!(cmds(&rig)[0], "btrfs filesystem label /run/media/ann/b x");
        }

        #[test]
        fn wrong_current_passphrase_stops_the_task() {
            // Arrange
            let runner = FakeRunner::new().always(&["cryptsetup"], Output::fail(2, ""));
            let rig = Rig::new(runner, FakeSys::new());
            let c = clock();
            let e = env(&c);
            let dev = partition();
            let changes = EditChanges {
                newpw: Some(PassphraseChange {
                    current: pw("a"),
                    new: pw("b"),
                }),
                ..EditChanges::default()
            };
            // Act
            let res = task_edit(
                &rig.ctx(),
                EditArgs {
                    env: &e,
                    dev: &dev,
                    changes,
                },
            );
            // Assert
            assert_eq!(
                res,
                Err(TaskError::WrongPassphrase(
                    "current passphrase is wrong".into()
                ))
            );
            assert!(!texts(&rig.events()).iter().any(|l| l.starts_with('✔')));
        }

        #[test]
        fn a_failing_step_skips_the_later_ones() {
            // Arrange
            let sys = FakeSys::new().with_file("/sys/class/block/sdb1/partition", "1");
            let runner = FakeRunner::new().always(&["sfdisk"], Output::fail(1, "no"));
            let rig = Rig::new(runner, sys);
            let c = clock();
            let e = env(&c);
            let dev = partition();
            let changes = EditChanges {
                partname: Some("n".into()),
                lukslabel: Some("l".into()),
                ..EditChanges::default()
            };
            // Act
            let res = task_edit(
                &rig.ctx(),
                EditArgs {
                    env: &e,
                    dev: &dev,
                    changes,
                },
            );
            // Assert
            assert_eq!(
                res.err().map(|e| e.to_string()),
                Some("sfdisk failed (exit 1)".to_string())
            );
            assert_eq!(cmds(&rig).len(), 1);
        }

        #[test]
        fn no_changes_only_settles_and_confirms() {
            // Arrange
            let rig = Rig::new(FakeRunner::new(), FakeSys::new());
            let c = clock();
            let e = env(&c);
            let dev = partition();
            // Act
            let res = task_edit(
                &rig.ctx(),
                EditArgs {
                    env: &e,
                    dev: &dev,
                    changes: EditChanges::default(),
                },
            );
            // Assert
            assert_eq!(res, Ok(()));
            assert_eq!(cmds(&rig), ["udevadm settle"]);
        }
    }

    mod task_attach {
        use super::*;

        #[test]
        fn container_is_opened_under_its_stem_name_and_mounted() {
            // Arrange
            let crypt = node(
                "cryptic-vaults_c_my_vault",
                "crypt",
                r#""fstype":"ext4","label":"vault""#,
            );
            let runner = FakeRunner::new().always(&["lsblk"], lsblk(&crypt));
            let rig = Rig::new(runner, FakeSys::new());
            let c = clock();
            let e = env(&c);
            // Act
            let res = task_attach(
                &rig.ctx(),
                AttachArgs {
                    env: &e,
                    file: "/home/ann/my-vault.luks".into(),
                    pw: pw(PW),
                },
            );
            // Assert
            assert_eq!(res, Ok(()));
            assert_eq!(
                cmds(&rig),
                [
                    "cryptsetup open --type luks --key-file=- /home/ann/my-vault.luks cryptic-vaults_c_my_vault",
                    "udevadm settle",
                    "mount /dev/mapper/cryptic-vaults_c_my_vault /run/media/ann/vault",
                ]
            );
            assert!(clean(&rig, &[PW]));
        }

        #[test]
        fn container_without_filesystem_succeeds_with_a_warning() {
            // Arrange
            let crypt = node("cryptic-vaults_c_a", "crypt", "");
            let runner = FakeRunner::new().always(&["lsblk"], lsblk(&crypt));
            let rig = Rig::new(runner, FakeSys::new());
            let c = clock();
            let e = env(&c);
            // Act
            let res = task_attach(
                &rig.ctx(),
                AttachArgs {
                    env: &e,
                    file: "/h/a.luks".into(),
                    pw: pw(PW),
                },
            );
            // Assert
            assert_eq!(res, Ok(()));
            assert!(texts(&rig.events())
                .iter()
                .any(|l| l.contains("nothing mountable (no filesystem)")));
        }

        #[test]
        fn wrong_passphrase_is_reported_for_a_retry() {
            // Arrange
            let runner = FakeRunner::new().always(&["cryptsetup"], Output::fail(2, ""));
            let rig = Rig::new(runner, FakeSys::new());
            let c = clock();
            let e = env(&c);
            // Act
            let res = task_attach(
                &rig.ctx(),
                AttachArgs {
                    env: &e,
                    file: "/h/a.luks".into(),
                    pw: pw("x"),
                },
            );
            // Assert
            assert_eq!(
                res,
                Err(TaskError::WrongPassphrase("wrong passphrase".into()))
            );
        }
    }

    mod task_encrypt {
        use super::*;

        fn args<'a>(e: &'a Env<'a>, dev: &'a Dev, keep_open: bool) -> EncryptArgs<'a> {
            EncryptArgs {
                env: e,
                dev,
                pw: pw(PW),
                fs: "ext4".into(),
                label: "secure".into(),
                keep_open,
            }
        }

        fn bare_disk() -> Dev {
            dev_at(&node("sdb", "disk", ""), "/dev/sdb")
        }

        #[test]
        fn whole_disk_runs_every_step_in_order_and_ends_locked() {
            // Arrange
            let rig = Rig::new(
                FakeRunner::new().always(&["lsblk"], unlocked_tree()),
                FakeSys::new(),
            );
            let c = clock();
            let e = env(&c);
            let dev = bare_disk();
            // Act
            let res = task_encrypt(&rig.ctx(), args(&e, &dev, false));
            // Assert
            assert_eq!(res, Ok(()));
            assert_eq!(
                cmds(&rig),
                [
                    "wipefs -a /dev/sdb",
                    "sfdisk --wipe always --wipe-partitions always /dev/sdb",
                    "blockdev --rereadpt /dev/sdb",
                    "udevadm settle",
                    "cryptsetup luksFormat --type luks2 --batch-mode --key-file=- --cipher aes-xts-plain64 --key-size 512 --pbkdf argon2id --hash sha512 --label secure /dev/sdb1",
                    "cryptsetup open --type luks --key-file=- /dev/sdb1 cryptic-vaults_sdb1",
                    "mkfs.ext4 -F -L secure /dev/mapper/cryptic-vaults_sdb1",
                    "udevadm settle",
                    "mount /dev/mapper/cryptic-vaults_sdb1 /run/media/ann/secure",
                    "umount /run/media/ann/secure",
                    "cryptsetup close cryptic-vaults_sdb1",
                ]
            );
            let events = rig.events();
            assert_eq!(events_progress(&events), [0.3, 0.6, 0.9]);
            let logs = texts(&events);
            assert!(logs.contains(&"filesystem root owned by ann".to_string()));
            assert_eq!(
                logs.last().map(String::as_str),
                Some("✔ /dev/sdb1 is now LUKS2-encrypted (ext4)")
            );
            assert!(rig.sys.ops().contains(&SysOp::Chown(
                "/run/media/ann/secure".into(),
                1000,
                1001
            )));
            assert!(rig
                .sys
                .ops()
                .contains(&SysOp::Rmdir("/run/media/ann/secure".into())));
        }

        #[test]
        fn keep_open_on_a_partition_wipes_it_and_leaves_it_mounted() {
            // Arrange
            let rig = Rig::new(
                FakeRunner::new().always(&["lsblk"], unlocked_tree()),
                FakeSys::new(),
            );
            let c = clock();
            let e = env(&c);
            let roots = parse_devices(&unlocked_tree().stdout, false).unwrap_or_default();
            let part = device::find(&roots, "/dev/sdb1")
                .cloned()
                .unwrap_or_else(|| roots[0].clone());
            let mut part = part;
            part.children.clear();
            // Act
            let res = task_encrypt(&rig.ctx(), args(&e, &part, true));
            // Assert
            assert_eq!(res, Ok(()));
            let commands = cmds(&rig);
            assert_eq!(commands[0], "wipefs -a /dev/sdb1");
            assert!(commands[1].starts_with("cryptsetup luksFormat"));
            assert!(!commands
                .iter()
                .any(|c| c.starts_with("umount") || c.starts_with("cryptsetup close")));
            assert_eq!(
                commands.last().map(String::as_str),
                Some("mount /dev/mapper/cryptic-vaults_sdb1 /run/media/ann/secure")
            );
        }

        #[test]
        fn mounted_drive_is_unmounted_first() {
            // Arrange
            let part = node(
                "sdb1",
                "part",
                r#""fstype":"ext4","mountpoints":["/run/media/ann/old"]"#,
            );
            let dev = dev_at(
                &node("sdb", "disk", &format!(r#""children":[{part}]"#)),
                "/dev/sdb",
            );
            let rig = Rig::new(
                FakeRunner::new().always(&["lsblk"], unlocked_tree()),
                FakeSys::new(),
            );
            let c = clock();
            let e = env(&c);
            // Act
            let res = task_encrypt(&rig.ctx(), args(&e, &dev, true));
            // Assert
            assert_eq!(res, Ok(()));
            assert_eq!(cmds(&rig)[0], "umount /run/media/ann/old");
        }

        #[test]
        fn mkfs_failure_stops_there_and_leaves_the_mapper_open() {
            // Arrange
            let runner = FakeRunner::new()
                .always(&["lsblk"], unlocked_tree())
                .always(&["mkfs.ext4"], Output::fail(1, "mkfs exploded\n"));
            let rig = Rig::new(runner, FakeSys::new());
            let c = clock();
            let e = env(&c);
            let dev = bare_disk();
            // Act
            let res = task_encrypt(&rig.ctx(), args(&e, &dev, false));
            // Assert
            assert_eq!(
                res.err().map(|e| e.to_string()),
                Some("mkfs.ext4 failed (exit 1)".to_string())
            );
            let commands = cmds(&rig);
            assert!(!commands
                .iter()
                .any(|c| c.starts_with("mount ") || c.starts_with("cryptsetup close")));
            let events = rig.events();
            assert_eq!(events_progress(&events), [0.3, 0.6]);
            assert!(!texts(&events).iter().any(|l| l.starts_with('✔')));
        }

        #[test]
        fn partition_that_never_appears_fails_before_formatting() {
            // Arrange
            let runner = FakeRunner::new().always(&["lsblk"], lsblk(&node("sdb", "disk", "")));
            let rig = Rig::new(runner, FakeSys::new());
            let c = clock();
            let e = env(&c);
            let dev = bare_disk();
            // Act
            let res = task_encrypt(&rig.ctx(), args(&e, &dev, false));
            // Assert
            assert_eq!(
                res.err().map(|e| e.to_string()),
                Some("new partition did not appear".to_string())
            );
            assert!(!cmds(&rig).iter().any(|c| c.starts_with("cryptsetup")));
            assert_eq!(c.sleeps().len(), 20);
        }

        #[test]
        fn luks_format_failure_stops_before_opening() {
            // Arrange
            let runner = FakeRunner::new()
                .always(&["lsblk"], unlocked_tree())
                .always(&["cryptsetup", "luksFormat"], Output::fail(1, "no"));
            let rig = Rig::new(runner, FakeSys::new());
            let c = clock();
            let e = env(&c);
            let dev = bare_disk();
            // Act
            let res = task_encrypt(&rig.ctx(), args(&e, &dev, false));
            // Assert
            assert!(res.is_err());
            assert!(!cmds(&rig).iter().any(|c| c.starts_with("cryptsetup open")));
        }

        #[test]
        fn passphrase_is_never_in_argv_or_log() {
            // Arrange
            let rig = Rig::new(
                FakeRunner::new().always(&["lsblk"], unlocked_tree()),
                FakeSys::new(),
            );
            let c = clock();
            let e = env(&c);
            let dev = bare_disk();
            // Act
            let _ = task_encrypt(&rig.ctx(), args(&e, &dev, false));
            // Assert
            assert!(clean(&rig, &[PW]));
            let with_stdin = rig
                .runner
                .calls()
                .iter()
                .filter(|c| c.stdin_is(PW.as_bytes()))
                .count();
            assert_eq!(with_stdin, 2);
        }
    }

    mod task_container {
        use super::*;

        fn args<'a>(e: &'a Env<'a>, size: u64, fill_random: bool) -> ContainerArgs<'a> {
            ContainerArgs {
                env: e,
                mnt: "/home/ann".into(),
                filename: "vault.luks".into(),
                size,
                pw: pw(PW),
                fs: "ext4".into(),
                label: "vault".into(),
                fill_random,
            }
        }

        fn rig() -> Rig {
            let crypt = node(
                "cryptic-vaults_c_vault",
                "crypt",
                r#""fstype":"ext4","label":"vault""#,
            );
            let runner = FakeRunner::new().always(&["lsblk"], lsblk(&crypt));
            Rig::new(runner, FakeSys::new().with_free("/home/ann", 10 * MIB))
        }

        #[test]
        fn sparse_container_is_allocated_formatted_opened_and_mounted() {
            // Arrange
            let rig = rig();
            let c = clock();
            let e = env(&c);
            // Act
            let res = task_container(&rig.ctx(), args(&e, MIB, false));
            // Assert
            assert_eq!(res, Ok(()));
            assert_eq!(
                cmds(&rig),
                [
                    "fallocate -l 1048576 /home/ann/vault.luks",
                    "cryptsetup luksFormat --type luks2 --batch-mode --key-file=- --cipher aes-xts-plain64 --key-size 512 --pbkdf argon2id --hash sha512 --label vault /home/ann/vault.luks",
                    "cryptsetup open --type luks --key-file=- /home/ann/vault.luks cryptic-vaults_c_vault",
                    "mkfs.ext4 -F -L vault /dev/mapper/cryptic-vaults_c_vault",
                    "udevadm settle",
                    "mount /dev/mapper/cryptic-vaults_c_vault /run/media/ann/vault",
                ]
            );
            let ops = rig.sys.ops();
            assert!(ops.contains(&SysOp::Chown("/home/ann/vault.luks".into(), 1000, 1001)));
            assert!(ops.contains(&SysOp::Chmod("/home/ann/vault.luks".into(), 0o600)));
            let events = rig.events();
            assert_eq!(events_progress(&events), [0.5]);
            let logs = texts(&events);
            assert_eq!(
                &logs[logs.len() - 2..],
                [
                    "✔ container /home/ann/vault.luks created, unlocked and mounted",
                    "re-open later with a (attach container)"
                ]
            );
        }

        #[test]
        fn random_fill_writes_random_bytes_to_a_new_file_with_no_fallocate() {
            // Arrange
            let rig = rig();
            let c = clock();
            let e = env(&c);
            // Act
            let res = task_container(&rig.ctx(), args(&e, 3 * MIB, true));
            // Assert
            assert_eq!(res, Ok(()));
            assert_eq!(
                rig.sys.written("/home/ann/vault.luks"),
                Some(vec![0xAB; 3 * MIB as usize])
            );
            assert!(!cmds(&rig)
                .iter()
                .any(|c| c.starts_with("fallocate") || c.starts_with("truncate")));
            assert!(rig
                .sys
                .ops()
                .contains(&SysOp::Create("/home/ann/vault.luks".into())));
        }

        #[test]
        fn failing_fallocate_falls_back_to_truncate() {
            // Arrange
            let crypt = node("cryptic-vaults_c_vault", "crypt", r#""fstype":"ext4""#);
            let runner = FakeRunner::new()
                .always(&["lsblk"], lsblk(&crypt))
                .always(&["fallocate"], Output::fail(1, "not supported"));
            let rig = Rig::new(runner, FakeSys::new().with_free("/home/ann", 10 * MIB));
            let c = clock();
            let e = env(&c);
            // Act
            let res = task_container(&rig.ctx(), args(&e, MIB, false));
            // Assert
            assert_eq!(res, Ok(()));
            let commands = cmds(&rig);
            assert_eq!(commands[0], "fallocate -l 1048576 /home/ann/vault.luks");
            assert_eq!(commands[1], "truncate -s 1048576 /home/ann/vault.luks");
        }

        #[test]
        fn failing_truncate_too_is_an_error() {
            // Arrange
            let runner = FakeRunner::new()
                .always(&["fallocate"], Output::fail(1, ""))
                .always(&["truncate"], Output::fail(1, "no"));
            let rig = Rig::new(runner, FakeSys::new().with_free("/home/ann", 10 * MIB));
            let c = clock();
            let e = env(&c);
            // Act
            let res = task_container(&rig.ctx(), args(&e, MIB, false));
            // Assert
            assert_eq!(
                res.err().map(|e| e.to_string()),
                Some("truncate failed (exit 1)".to_string())
            );
        }

        #[test]
        fn existing_file_is_refused_before_anything_runs() {
            // Arrange
            let sys = FakeSys::new()
                .with_file("/home/ann/vault.luks", "")
                .with_free("/home/ann", 10 * MIB);
            let rig = Rig::new(FakeRunner::new(), sys);
            let c = clock();
            let e = env(&c);
            // Act
            let res = task_container(&rig.ctx(), args(&e, MIB, false));
            // Assert
            assert_eq!(
                res.err().map(|e| e.to_string()),
                Some("/home/ann/vault.luks already exists".to_string())
            );
            assert!(rig.runner.calls().is_empty());
        }

        #[test]
        fn too_big_a_container_says_how_much_is_free() {
            // Arrange
            let rig = rig();
            let c = clock();
            let e = env(&c);
            // Act
            let res = task_container(&rig.ctx(), args(&e, 11 * MIB, false));
            // Assert
            assert_eq!(
                res.err().map(|e| e.to_string()),
                Some("not enough free space on /home/ann (10.0M free)".to_string())
            );
            assert!(rig.runner.calls().is_empty());
        }

        #[test]
        fn unreadable_free_space_is_an_error() {
            // Arrange
            let rig = Rig::new(FakeRunner::new(), FakeSys::new());
            let c = clock();
            let e = env(&c);
            // Act
            let res = task_container(&rig.ctx(), args(&e, MIB, false));
            // Assert
            assert_eq!(
                res.err().map(|e| e.to_string()),
                Some("cannot read the free space of /home/ann".to_string())
            );
        }

        #[test]
        fn file_ownership_errors_are_ignored_but_the_new_root_chown_error_is_not() {
            // Arrange
            let rig = {
                let crypt = node("cryptic-vaults_c_vault", "crypt", r#""fstype":"ext4""#);
                let sys = FakeSys::new()
                    .with_free("/home/ann", 10 * MIB)
                    .failing("chown", std::io::ErrorKind::PermissionDenied);
                Rig::new(FakeRunner::new().always(&["lsblk"], lsblk(&crypt)), sys)
            };
            let c = clock();
            let e = env(&c);
            // Act: chown also fails for the new filesystem root, which is a real error there
            let res = task_container(&rig.ctx(), args(&e, MIB, false));
            // Assert
            assert_eq!(
                res.err().map(|e| e.to_string()),
                Some("could not give /run/media/ann/cryptic- to ann".to_string())
            );
            assert!(!rig.sys.ops().iter().any(|o| matches!(o, SysOp::Chmod(..))));
        }

        #[test]
        fn unsafe_file_names_are_refused_before_anything_happens() {
            for name in ["", ".", "..", "/etc/x", "a/b", "../x"] {
                // Arrange
                let rig = rig();
                let c = clock();
                let e = env(&c);
                let mut a = args(&e, MIB, false);
                a.filename = name.into();
                // Act
                let res = task_container(&rig.ctx(), a);
                // Assert
                assert_eq!(
                    res.err().map(|e| e.to_string()),
                    Some("give a plain file name".to_string()),
                    "{name:?}"
                );
                assert!(rig.runner.calls().is_empty());
                assert_eq!(rig.sys.written("/home/ann/vault.luks"), None);
            }
        }

        #[test]
        fn sparse_file_is_created_exclusively_before_fallocate() {
            // Arrange
            let rig = rig();
            let c = clock();
            let e = env(&c);
            // Act
            let _ = task_container(&rig.ctx(), args(&e, MIB, false));
            // Assert
            assert!(rig
                .sys
                .ops()
                .contains(&SysOp::Create("/home/ann/vault.luks".into())));
            assert!(cmds(&rig)[0].starts_with("fallocate"));
        }

        #[test]
        fn short_random_fill_fails_and_removes_the_partial_file() {
            // Arrange
            let sys = FakeSys::new()
                .with_free("/home/ann", 10 * MIB)
                .with_capacity(MIB as usize);
            let rig = Rig::new(FakeRunner::new(), sys);
            let c = clock();
            let e = env(&c);
            // Act
            let res = task_container(&rig.ctx(), args(&e, 3 * MIB, true));
            // Assert
            assert_eq!(
                res.err().map(|e| e.to_string()),
                Some("not enough free space on /home/ann".to_string())
            );
            assert!(cmds(&rig).contains(&"rm -f -- /home/ann/vault.luks".to_string()));
            assert!(!cmds(&rig).iter().any(|c| c.starts_with("cryptsetup")));
        }

        #[test]
        fn cancel_while_filling_stops_with_cancelled() {
            // Arrange
            let rig = rig();
            let c = clock();
            let e = env(&c);
            rig.cancel.store(true, Ordering::SeqCst);
            // Act
            let res = task_container(&rig.ctx(), args(&e, MIB, true));
            // Assert
            assert_eq!(res, Err(TaskError::Cancelled));
            assert!(!cmds(&rig).iter().any(|c| c.starts_with("cryptsetup")));
        }

        #[test]
        fn passphrase_is_never_in_argv_or_log() {
            // Arrange
            let rig = rig();
            let c = clock();
            let e = env(&c);
            // Act
            let _ = task_container(&rig.ctx(), args(&e, MIB, false));
            // Assert
            assert!(clean(&rig, &[PW]));
        }
    }

    mod task_format {
        use super::*;

        fn args<'a>(e: &'a Env<'a>, dev: &'a Dev, fs: &str) -> FormatArgs<'a> {
            FormatArgs {
                env: e,
                dev,
                fs: fs.into(),
                label: "data".into(),
            }
        }

        fn new_partition_tree(fs: &str) -> Output {
            let part = node(
                "sdb1",
                "part",
                &format!(r#""fstype":"{fs}","label":"data""#),
            );
            lsblk(&node("sdb", "disk", &format!(r#""children":[{part}]"#)))
        }

        #[test]
        fn whole_disk_gets_a_partition_a_filesystem_and_a_mount() {
            // Arrange
            let rig = Rig::new(
                FakeRunner::new().always(&["lsblk"], new_partition_tree("ext4")),
                FakeSys::new(),
            );
            let c = clock();
            let e = env(&c);
            let dev = dev_at(&node("sdb", "disk", ""), "/dev/sdb");
            // Act
            let res = task_format(&rig.ctx(), args(&e, &dev, "ext4"));
            // Assert
            assert_eq!(res, Ok(()));
            assert_eq!(
                cmds(&rig),
                [
                    "wipefs -a /dev/sdb",
                    "sfdisk --wipe always --wipe-partitions always /dev/sdb",
                    "blockdev --rereadpt /dev/sdb",
                    "udevadm settle",
                    "mkfs.ext4 -F -L data /dev/sdb1",
                    "udevadm settle",
                    "mount /dev/sdb1 /run/media/ann/data",
                ]
            );
            assert_eq!(
                texts(&rig.events()).last().map(String::as_str),
                Some("✔ /dev/sdb1 formatted as ext4")
            );
            assert!(rig.sys.ops().contains(&SysOp::Chown(
                "/run/media/ann/data".into(),
                1000,
                1001
            )));
        }

        #[test]
        fn vfat_gets_mount_options_and_no_chown() {
            // Arrange
            let rig = Rig::new(
                FakeRunner::new().always(&["lsblk"], new_partition_tree("vfat")),
                FakeSys::new(),
            );
            let c = clock();
            let e = env(&c);
            let dev = dev_at(&node("sdb", "disk", ""), "/dev/sdb");
            // Act
            let res = task_format(&rig.ctx(), args(&e, &dev, "vfat"));
            // Assert
            assert_eq!(res, Ok(()));
            let commands = cmds(&rig);
            assert!(commands.contains(&"mkfs.vfat -n DATA /dev/sdb1".to_string()));
            assert_eq!(
                commands.last().map(String::as_str),
                Some("mount -o uid=1000,gid=1001,umask=077 /dev/sdb1 /run/media/ann/data")
            );
            assert!(!rig.sys.ops().iter().any(|o| matches!(o, SysOp::Chown(..))));
        }

        #[test]
        fn partition_is_wiped_not_repartitioned() {
            // Arrange
            let part = node(
                "sdb1",
                "part",
                r#""fstype":"ext4","mountpoints":["/run/media/ann/old"]"#,
            );
            let dev = dev_at(
                &node("sdb", "disk", &format!(r#""children":[{part}]"#)),
                "/dev/sdb1",
            );
            let rig = Rig::new(
                FakeRunner::new().always(&["lsblk"], new_partition_tree("ext4")),
                FakeSys::new(),
            );
            let c = clock();
            let e = env(&c);
            // Act
            let res = task_format(&rig.ctx(), args(&e, &dev, "ext4"));
            // Assert
            assert_eq!(res, Ok(()));
            let commands = cmds(&rig);
            assert_eq!(
                &commands[..3],
                [
                    "umount /run/media/ann/old",
                    "wipefs -a /dev/sdb1",
                    "mkfs.ext4 -F -L data /dev/sdb1"
                ]
            );
            assert!(!commands.iter().any(|c| c.starts_with("sfdisk")));
        }

        #[test]
        fn unlocked_mapper_is_unmounted_but_stays_open() {
            // Arrange
            let crypt = node(
                "cryptic-vaults_sdb1",
                "crypt",
                r#""fstype":"ext4","mountpoints":["/run/media/ann/v"]"#,
            );
            let dev = dev_at(&crypt, "/dev/mapper/cryptic-vaults_sdb1");
            let runner = FakeRunner::new().always(
                &["lsblk"],
                lsblk(&node(
                    "cryptic-vaults_sdb1",
                    "crypt",
                    r#""fstype":"btrfs","label":"data""#,
                )),
            );
            let rig = Rig::new(runner, FakeSys::new());
            let c = clock();
            let e = env(&c);
            // Act
            let res = task_format(&rig.ctx(), args(&e, &dev, "btrfs"));
            // Assert
            assert_eq!(res, Ok(()));
            let commands = cmds(&rig);
            assert_eq!(
                &commands[..3],
                [
                    "umount /run/media/ann/v",
                    "wipefs -a /dev/mapper/cryptic-vaults_sdb1",
                    "mkfs.btrfs -f -L data /dev/mapper/cryptic-vaults_sdb1"
                ]
            );
            assert!(!commands.iter().any(|c| c.starts_with("cryptsetup close")));
        }

        #[test]
        fn mkfs_failure_stops_before_mounting() {
            // Arrange
            let runner = FakeRunner::new()
                .always(&["lsblk"], new_partition_tree("ext4"))
                .always(&["mkfs.ext4"], Output::fail(1, "bad block\n"));
            let rig = Rig::new(runner, FakeSys::new());
            let c = clock();
            let e = env(&c);
            let dev = dev_at(&node("sdb", "disk", ""), "/dev/sdb");
            // Act
            let res = task_format(&rig.ctx(), args(&e, &dev, "ext4"));
            // Assert
            assert_eq!(
                res.err().map(|e| e.to_string()),
                Some("mkfs.ext4 failed (exit 1)".to_string())
            );
            assert!(!cmds(&rig).iter().any(|c| c.starts_with("mount ")));
        }

        #[test]
        fn busy_mount_stops_before_repartitioning() {
            // Arrange
            let part = node(
                "sdb1",
                "part",
                r#""fstype":"ext4","mountpoints":["/run/media/ann/old"]"#,
            );
            let dev = dev_at(
                &node("sdb", "disk", &format!(r#""children":[{part}]"#)),
                "/dev/sdb",
            );
            let runner =
                FakeRunner::new().always(&["umount"], Output::fail(32, "target is busy\n"));
            let rig = Rig::new(runner, FakeSys::new());
            let c = clock();
            let e = env(&c);
            // Act
            let res = task_format(&rig.ctx(), args(&e, &dev, "ext4"));
            // Assert
            assert_eq!(
                res.err().map(|e| e.to_string()),
                Some("umount failed (exit 32)".to_string())
            );
            assert!(!cmds(&rig).iter().any(|c| c.starts_with("wipefs")));
        }
    }

    mod task_wipe {
        use super::*;

        fn disk_with_partition(size: u64) -> Dev {
            let part = sized_node(
                "sdb1",
                "part",
                size,
                r#""fstype":"ext4","mountpoints":["/run/media/ann/old"]"#,
            );
            dev_at(
                &sized_node("sdb", "disk", size, &format!(r#""children":[{part}]"#)),
                "/dev/sdb",
            )
        }

        fn args<'a>(e: &'a Env<'a>, dev: &'a Dev, mode: WipeMode) -> WipeArgs<'a> {
            WipeArgs { env: e, dev, mode }
        }

        #[test]
        fn zero_unmounts_wipes_signatures_deepest_first_writes_and_rereads() {
            // Arrange
            let sys = FakeSys::new().with_file("/dev/sdb", "");
            let rig = Rig::new(FakeRunner::new(), sys);
            let c = clock();
            let e = env(&c);
            let dev = disk_with_partition(2 * MIB);
            // Act
            let res = task_wipe(&rig.ctx(), args(&e, &dev, WipeMode::Zero));
            // Assert
            assert_eq!(res, Ok(()));
            assert_eq!(
                cmds(&rig),
                [
                    "umount /run/media/ann/old",
                    "wipefs -a /dev/sdb1",
                    "wipefs -a /dev/sdb",
                    "blockdev --rereadpt /dev/sdb",
                ]
            );
            assert_eq!(
                rig.sys.written("/dev/sdb").map(|d| d.len() as u64),
                Some(2 * MIB)
            );
            assert_eq!(
                texts(&rig.events()).last().map(String::as_str),
                Some("✔ /dev/sdb wiped (zero)")
            );
            assert!(rig
                .runner
                .calls()
                .iter()
                .filter(|c| c.argv[0] == "wipefs")
                .all(|c| !c.check));
        }

        #[test]
        fn quick_writes_head_and_tail_of_a_large_device() {
            // Arrange
            let sys = FakeSys::new().with_file("/dev/sdb", "");
            let rig = Rig::new(FakeRunner::new(), sys);
            let c = clock();
            let e = env(&c);
            let dev = disk_with_partition(40 * MIB);
            // Act
            let res = task_wipe(&rig.ctx(), args(&e, &dev, WipeMode::Quick));
            // Assert
            assert_eq!(res, Ok(()));
            assert_eq!(rig.sys.seeks(), [("/dev/sdb".into(), 8 * MIB)]);
        }

        #[test]
        fn discard_on_a_partition_skips_the_partition_table_reread() {
            // Arrange
            let part = node("sdb1", "part", "");
            let dev = dev_at(
                &node("sdb", "disk", &format!(r#""children":[{part}]"#)),
                "/dev/sdb1",
            );
            let rig = Rig::new(FakeRunner::new(), FakeSys::new());
            let c = clock();
            let e = env(&c);
            // Act
            let res = task_wipe(&rig.ctx(), args(&e, &dev, WipeMode::Discard));
            // Assert
            assert_eq!(res, Ok(()));
            assert_eq!(
                cmds(&rig),
                ["wipefs -a /dev/sdb1", "blkdiscard -f /dev/sdb1"]
            );
            assert_eq!(
                texts(&rig.events()).last().map(String::as_str),
                Some("✔ /dev/sdb1 wiped (discard)")
            );
        }

        #[test]
        fn random_mode_closes_its_mapper_after_the_write() {
            // Arrange
            let sys = FakeSys::new().with_file("/dev/mapper/cryptic-vaults_wipe", "");
            let rig = Rig::new(FakeRunner::new(), sys);
            let c = clock();
            let e = env(&c);
            let dev = dev_at(&sized_node("sdb", "disk", MIB, ""), "/dev/sdb");
            // Act
            let res = task_wipe(&rig.ctx(), args(&e, &dev, WipeMode::Random));
            // Assert
            assert_eq!(res, Ok(()));
            let commands = cmds(&rig);
            assert!(commands[1].starts_with("cryptsetup open --type plain"));
            assert_eq!(commands[2], "cryptsetup close cryptic-vaults_wipe");
        }

        #[test]
        fn disk_full_ends_the_write_and_the_task_still_succeeds() {
            // Arrange
            let sys = FakeSys::new()
                .with_file("/dev/sdb", "")
                .with_capacity(MIB as usize);
            let rig = Rig::new(FakeRunner::new(), sys);
            let c = clock();
            let e = env(&c);
            let dev = dev_at(&sized_node("sdb", "disk", 3 * MIB, ""), "/dev/sdb");
            // Act
            let res = task_wipe(&rig.ctx(), args(&e, &dev, WipeMode::Zero));
            // Assert
            assert_eq!(res, Ok(()));
            assert_eq!(
                rig.sys.written("/dev/sdb").map(|d| d.len() as u64),
                Some(MIB)
            );
        }

        #[test]
        fn cancel_mid_write_stops_with_cancelled_and_no_done_line() {
            // Arrange
            let sys = FakeSys::new().with_file("/dev/sdb", "");
            let rig = Rig::new(FakeRunner::new(), sys);
            let c =
                FakeClock::new(Duration::from_secs(1)).cancelling_at_reading(2, rig.cancel.clone());
            let e = env(&c);
            let dev = dev_at(&sized_node("sdb", "disk", 10 * MIB, ""), "/dev/sdb");
            // Act
            let res = task_wipe(&rig.ctx(), args(&e, &dev, WipeMode::Zero));
            // Assert
            assert_eq!(res, Err(TaskError::Cancelled));
            assert_eq!(
                rig.sys.written("/dev/sdb").map(|d| d.len() as u64),
                Some(4 * MIB)
            );
            assert!(!texts(&rig.events()).iter().any(|l| l.starts_with('✔')));
            assert!(!cmds(&rig).iter().any(|c| c.starts_with("blockdev")));
        }

        #[test]
        fn busy_filesystem_stops_before_any_wipe() {
            // Arrange
            let runner =
                FakeRunner::new().always(&["umount"], Output::fail(32, "target is busy\n"));
            let rig = Rig::new(runner, FakeSys::new());
            let c = clock();
            let e = env(&c);
            let dev = disk_with_partition(MIB);
            // Act
            let res = task_wipe(&rig.ctx(), args(&e, &dev, WipeMode::Zero));
            // Assert
            assert_eq!(
                res.err().map(|e| e.to_string()),
                Some("umount failed (exit 32)".to_string())
            );
            assert!(!cmds(&rig).iter().any(|c| c.starts_with("wipefs")));
        }

        #[test]
        fn wipefs_failures_are_ignored() {
            // Arrange
            let runner = FakeRunner::new().always(&["wipefs"], Output::fail(1, "no signature"));
            let sys = FakeSys::new().with_file("/dev/sdb", "");
            let rig = Rig::new(runner, sys);
            let c = clock();
            let e = env(&c);
            let dev = dev_at(&sized_node("sdb", "disk", MIB, ""), "/dev/sdb");
            // Act
            let res = task_wipe(&rig.ctx(), args(&e, &dev, WipeMode::Zero));
            // Assert
            assert_eq!(res, Ok(()));
        }
    }
    mod quit_close_all {
        use super::*;

        fn busy_and_idle_disks() -> Output {
            let mounted = node(
                "sdb1",
                "part",
                r#""fstype":"ext4","mountpoints":["/media/A"]"#,
            );
            let crypt = node(
                "cryptic-vaults_sdc1",
                "crypt",
                r#""fstype":"ext4","mountpoints":["/media/B"]"#,
            );
            let luks = node(
                "sdc1",
                "part",
                &format!(r#""fstype":"crypto_LUKS","children":[{crypt}]"#),
            );
            let idle = node("sdd", "disk", "");
            let sys = node(
                "sda",
                "disk",
                r#""children":[{"name":"sda1","kname":"sda1","path":"/dev/sda1","type":"part","size":1,"mountpoints":["/"]}]"#,
            );
            lsblk(
                &[
                    sys,
                    node("sdb", "disk", &format!(r#""children":[{mounted}]"#)),
                    node("sdc", "disk", &format!(r#""children":[{luks}]"#)),
                    idle,
                ]
                .join(","),
            )
        }

        #[test]
        fn unmounts_and_locks_each_busy_disk_and_leaves_the_rest() {
            // Arrange
            let runner = FakeRunner::new().always(&["lsblk"], busy_and_idle_disks());
            let rig = Rig::new(runner, FakeSys::new());
            let c = clock();
            // Act
            let r = quit_close_all(&rig.ctx(), &env(&c));
            // Assert
            assert!(r.is_ok());
            let cmds: Vec<String> = rig
                .commands()
                .into_iter()
                .filter(|c| !c.starts_with("lsblk"))
                .collect();
            assert_eq!(
                cmds,
                [
                    "umount /media/A",
                    "umount /media/B",
                    "cryptsetup close cryptic-vaults_sdc1"
                ]
            );
        }

        #[test]
        fn nothing_open_runs_nothing() {
            // Arrange
            let runner = FakeRunner::new().always(&["lsblk"], lsblk(&node("sdd", "disk", "")));
            let rig = Rig::new(runner, FakeSys::new());
            let c = clock();
            // Act
            let r = quit_close_all(&rig.ctx(), &env(&c));
            // Assert
            assert!(r.is_ok() && rig.commands().len() == 1);
        }

        #[test]
        fn a_busy_mount_stops_the_close_with_the_error() {
            // Arrange
            let runner = FakeRunner::new()
                .always(&["lsblk"], busy_and_idle_disks())
                .always(&["umount"], Output::fail(32, "target is busy"));
            let rig = Rig::new(runner, FakeSys::new());
            let c = clock();
            // Act
            let r = quit_close_all(&rig.ctx(), &env(&c));
            // Assert
            assert_eq!(
                r.err().map(|e| e.to_string()),
                Some("umount failed (exit 32)".to_string())
            );
        }

        #[test]
        fn a_cancel_before_a_disk_stops_it() {
            // Arrange
            let runner = FakeRunner::new().always(&["lsblk"], busy_and_idle_disks());
            let rig = Rig::new(runner, FakeSys::new());
            rig.cancel.store(true, Ordering::SeqCst);
            let c = clock();
            // Act
            let r = quit_close_all(&rig.ctx(), &env(&c));
            // Assert
            assert_eq!(r.err(), Some(TaskError::Cancelled));
        }
    }
}
