//! Partition tables: one partition spanning a disk, and a partition's name.

use std::path::Path;

use crate::config;
use crate::ctx::Ctx;
use crate::device::Dev;
use crate::error::OpError;
use crate::runner::{Cmd, Input};
use crate::sys::read_trimmed;

use super::mount::find;
use super::Env;

/// A fresh GPT with one Linux partition spanning the disk; returns the new partition's path.
/// The disk is asked up to 20 times, a quarter of a second apart, before the partition is given up on.
pub fn single_partition(ctx: &Ctx, env: &Env, disk_path: &str) -> Result<String, OpError> {
    ctx.run(Cmd::new(&["wipefs", "-a", disk_path]))?;
    ctx.run(
        Cmd::new(&[
            "sfdisk",
            "--wipe",
            "always",
            "--wipe-partitions",
            "always",
            disk_path,
        ])
        .stdin(Input::bytes(config::SFDISK_SCRIPT.as_bytes().to_vec())),
    )?;
    // A failed re-read leaves the old table in the kernel: lsblk could show a stale partition.
    ctx.run(Cmd::new(&["blockdev", "--rereadpt", disk_path]))
        .map_err(|e| {
            OpError::with_detail(
                format!(
                    "couldn't re-read the partition table on {disk_path} — something still uses it; close it or replug the drive, then try again"
                ),
                e.detail,
            )
        })?;
    ctx.settle();
    for _ in 0..config::PARTITION_POLL_TRIES {
        if let Some(disk) = find(ctx, env, disk_path)? {
            if let [only] = disk.children.as_slice() {
                return Ok(only.path.clone());
            }
        }
        env.clock.sleep(config::PARTITION_POLL_INTERVAL);
    }
    Err(OpError::new("new partition did not appear"))
}

/// Sets the GPT name of partition `dev` (the number comes from sysfs, the table from its disk).
pub fn set_part_label(ctx: &Ctx, dev: &Dev, name: &str) -> Result<(), OpError> {
    let file = Path::new(config::SYSFS_CLASS_BLOCK)
        .join(&dev.kname)
        .join(config::SYSFS_PARTITION);
    let number = read_trimmed(ctx.sys, &file);
    if number.is_empty() {
        return Err(OpError::new(format!(
            "{} has no partition number",
            dev.path
        )));
    }
    ctx.run(Cmd::new(&[
        "sfdisk",
        "--part-label",
        &dev.disk().info.path,
        &number,
        name,
    ]))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::testkit::{env, lsblk, node, FakeClock, Rig};
    use super::*;
    use crate::device::parse_devices;
    use crate::runner::{FakeRunner, Output};
    use crate::sys::FakeSys;
    use std::time::Duration;

    mod single_partition {
        use super::*;

        fn bare_disk() -> Output {
            lsblk(&node("sdb", "disk", ""))
        }

        fn with_partition() -> Output {
            lsblk(&node(
                "sdb",
                "disk",
                &format!(r#""children":[{}]"#, node("sdb1", "part", "")),
            ))
        }

        #[test]
        fn runs_the_four_commands_in_order_and_returns_the_new_partition() {
            // Arrange
            let runner = FakeRunner::new().always(&["lsblk"], with_partition());
            let rig = Rig::new(runner, FakeSys::new());
            let clock = FakeClock::new(Duration::ZERO);
            // Act
            let part = single_partition(&rig.ctx(), &env(&clock), "/dev/sdb");
            // Assert
            assert_eq!(part.ok().as_deref(), Some("/dev/sdb1"));
            let commands = rig.commands();
            assert_eq!(commands[0], "wipefs -a /dev/sdb");
            assert_eq!(
                commands[1],
                "sfdisk --wipe always --wipe-partitions always /dev/sdb"
            );
            assert_eq!(commands[2], "blockdev --rereadpt /dev/sdb");
            assert_eq!(commands[3], "udevadm settle");
            assert!(commands[4].starts_with("lsblk"));
            let calls = rig.runner.calls();
            assert!(calls[1].stdin_is(b"label: gpt\n,,L\n"));
            assert!(calls[2].check);
            assert!(clock.sleeps().is_empty());
        }

        #[test]
        fn partition_appearing_on_the_third_look_is_found_after_two_waits() {
            // Arrange
            let runner = FakeRunner::new().on(
                &["lsblk"],
                vec![Ok(bare_disk()), Ok(bare_disk()), Ok(with_partition())],
            );
            let rig = Rig::new(runner, FakeSys::new());
            let clock = FakeClock::new(Duration::ZERO);
            // Act
            let part = single_partition(&rig.ctx(), &env(&clock), "/dev/sdb");
            // Assert
            assert_eq!(part.ok().as_deref(), Some("/dev/sdb1"));
            assert_eq!(clock.sleeps(), [Duration::from_millis(250); 2]);
        }

        #[test]
        fn partition_that_never_appears_fails_after_20_looks() {
            // Arrange
            let runner = FakeRunner::new().always(&["lsblk"], bare_disk());
            let rig = Rig::new(runner, FakeSys::new());
            let clock = FakeClock::new(Duration::ZERO);
            // Act
            let res = single_partition(&rig.ctx(), &env(&clock), "/dev/sdb");
            // Assert
            assert_eq!(
                res.err().map(|e| e.user),
                Some("new partition did not appear".to_string())
            );
            assert_eq!(clock.sleeps().len(), 20);
            let looks = rig
                .commands()
                .iter()
                .filter(|c| c.starts_with("lsblk"))
                .count();
            assert_eq!(looks, 20);
        }

        #[test]
        fn failed_rereadpt_is_an_error_and_never_looks_at_lsblk() {
            // Arrange
            let runner = FakeRunner::new()
                .always(&["blockdev"], Output::fail(1, "busy"))
                .always(&["lsblk"], with_partition());
            let rig = Rig::new(runner, FakeSys::new());
            let clock = FakeClock::new(Duration::ZERO);
            // Act
            let res = single_partition(&rig.ctx(), &env(&clock), "/dev/sdb");
            // Assert
            let err = res.err();
            assert_eq!(
                err.as_ref().map(|e| e.user.as_str()),
                Some("couldn't re-read the partition table on /dev/sdb — something still uses it; close it or replug the drive, then try again")
            );
            assert!(err.is_some_and(|e| e.detail.contains("busy")));
            assert!(!rig.commands().iter().any(|c| c.starts_with("lsblk")));
        }

        #[test]
        fn two_partitions_never_pass_for_the_new_one() {
            // Arrange
            let two = lsblk(&node(
                "sdb",
                "disk",
                &format!(
                    r#""children":[{},{}]"#,
                    node("sdb1", "part", ""),
                    node("sdb2", "part", "")
                ),
            ));
            let runner = FakeRunner::new().always(&["lsblk"], two);
            let rig = Rig::new(runner, FakeSys::new());
            let clock = FakeClock::new(Duration::ZERO);
            // Act
            let res = single_partition(&rig.ctx(), &env(&clock), "/dev/sdb");
            // Assert
            assert_eq!(
                res.err().map(|e| e.user),
                Some("new partition did not appear".to_string())
            );
            assert_eq!(clock.sleeps().len(), 20);
        }

        #[test]
        fn wipefs_failure_stops_before_sfdisk() {
            // Arrange
            let runner = FakeRunner::new().always(&["wipefs"], Output::fail(1, "busy"));
            let rig = Rig::new(runner, FakeSys::new());
            let clock = FakeClock::new(Duration::ZERO);
            // Act
            let res = single_partition(&rig.ctx(), &env(&clock), "/dev/sdb");
            // Assert
            assert_eq!(
                res.err().map(|e| e.user),
                Some("wipefs failed (exit 1)".to_string())
            );
            assert_eq!(rig.commands().len(), 1);
        }

        #[test]
        fn sfdisk_failure_stops_before_rereadpt() {
            // Arrange
            let runner = FakeRunner::new().always(&["sfdisk"], Output::fail(1, "bad"));
            let rig = Rig::new(runner, FakeSys::new());
            let clock = FakeClock::new(Duration::ZERO);
            // Act
            let res = single_partition(&rig.ctx(), &env(&clock), "/dev/sdb");
            // Assert
            assert_eq!(
                res.err().map(|e| e.user),
                Some("sfdisk failed (exit 1)".to_string())
            );
            assert!(!rig.commands().iter().any(|c| c.starts_with("blockdev")));
        }

        #[test]
        fn unreadable_lsblk_while_polling_is_an_error() {
            // Arrange
            let runner = FakeRunner::new().always(&["lsblk"], Output::ok("not json"));
            let rig = Rig::new(runner, FakeSys::new());
            let clock = FakeClock::new(Duration::ZERO);
            // Act
            let res = single_partition(&rig.ctx(), &env(&clock), "/dev/sdb");
            // Assert
            assert_eq!(
                res.err().map(|e| e.user),
                Some("lsblk output could not be read".to_string())
            );
        }
    }

    mod set_part_label {
        use super::*;

        fn partition() -> Dev {
            let json = lsblk(&node(
                "sdb",
                "disk",
                &format!(r#""children":[{}]"#, node("sdb1", "part", "")),
            ));
            let roots = parse_devices(&json.stdout, false).unwrap_or_default();
            roots[0].children[0].clone()
        }

        #[test]
        fn runs_sfdisk_with_the_number_from_sysfs() {
            // Arrange
            let sys = FakeSys::new().with_file("/sys/class/block/sdb1/partition", "1\n");
            let rig = Rig::new(FakeRunner::new(), sys);
            // Act
            let res = set_part_label(&rig.ctx(), &partition(), "Backups");
            // Assert
            assert!(res.is_ok());
            assert_eq!(
                rig.runner.argvs()[0],
                ["sfdisk", "--part-label", "/dev/sdb", "1", "Backups"]
            );
        }

        #[test]
        fn missing_partition_number_is_an_error_and_runs_nothing() {
            // Arrange
            let rig = Rig::new(FakeRunner::new(), FakeSys::new());
            // Act
            let res = set_part_label(&rig.ctx(), &partition(), "x");
            // Assert
            assert_eq!(
                res.err().map(|e| e.user),
                Some("/dev/sdb1 has no partition number".to_string())
            );
            assert!(rig.runner.calls().is_empty());
        }

        #[test]
        fn sfdisk_failure_is_an_error() {
            // Arrange
            let sys = FakeSys::new().with_file("/sys/class/block/sdb1/partition", "1");
            let runner = FakeRunner::new().always(&["sfdisk"], Output::fail(1, "x"));
            let rig = Rig::new(runner, sys);
            // Act
            let res = set_part_label(&rig.ctx(), &partition(), "x");
            // Assert
            assert_eq!(
                res.err().map(|e| e.user),
                Some("sfdisk failed (exit 1)".to_string())
            );
        }
    }
}
