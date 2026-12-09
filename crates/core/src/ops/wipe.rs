//! Overwriting: the block writer with progress and cancel, and the four wipe modes.

use crate::config;
use crate::ctx::Ctx;
use crate::device::Dev;
use crate::error::{OpError, TaskError};
use crate::naming::human;
use crate::runner::Cmd;
use crate::sys::SysWrite;

use super::Env;

/// What a write puts on the device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fill {
    Zeros,
    /// Bytes from `Env::random`.
    Random,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WipeMode {
    /// Zeros over the first and the last 32 MiB: kills the partition tables and the filesystem headers.
    Quick,
    /// Zeros over the whole device.
    Zero,
    /// Zeros through a throwaway plain dm-crypt mapping, so the device ends up with random-looking data.
    Random,
    /// The device's own discard (TRIM); fast, not forensic.
    Discard,
}

impl WipeMode {
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "quick" => Some(WipeMode::Quick),
            "zero" => Some(WipeMode::Zero),
            "random" => Some(WipeMode::Random),
            "discard" => Some(WipeMode::Discard),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            WipeMode::Quick => "quick",
            WipeMode::Zero => "zero",
            WipeMode::Random => "random",
            WipeMode::Discard => "discard",
        }
    }
}

fn disk_full(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::StorageFull
        || e.raw_os_error() == Some(rustix::io::Errno::NOSPC.raw_os_error())
}

/// Writes `size` bytes at `start` in 4 MiB blocks. The cancel flag is looked at before every block;
/// a full device ends the write quietly; progress and a status line go out twice a second; the data is
/// synced at the end.
pub fn write_stream(
    ctx: &Ctx,
    env: &Env,
    path: &str,
    size: u64,
    fill: Fill,
    create: bool,
    start: u64,
) -> Result<(), TaskError> {
    write_counted(ctx, env, path, size, fill, create, start).map(|_| ())
}

/// One `write` call, tried again when a signal interrupts it.
fn write_retrying(file: &mut dyn SysWrite, block: &[u8]) -> std::io::Result<usize> {
    loop {
        match file.write(block) {
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            other => return other,
        }
    }
}

/// `write_stream` that also says how many bytes went out (fewer than `size` when the disk filled up).
pub(crate) fn write_counted(
    ctx: &Ctx,
    env: &Env,
    path: &str,
    size: u64,
    fill: Fill,
    create: bool,
    start: u64,
) -> Result<u64, TaskError> {
    let path_p = std::path::Path::new(path);
    let mut file = ctx.sys.open_write(path_p, create).map_err(|e| {
        OpError::with_detail(format!("cannot open {path} for writing"), e.to_string())
    })?;
    if start > 0 {
        file.seek_to(start)
            .map_err(|e| OpError::with_detail(format!("cannot seek in {path}"), e.to_string()))?;
    }
    let zeros = vec![0u8; size.min(config::WRITE_CHUNK_BYTES as u64) as usize];
    let started = env.clock.now();
    let mut last = None;
    let mut done: u64 = 0;
    while done < size {
        ctx.check_cancel()?;
        let n = (size - done).min(config::WRITE_CHUNK_BYTES as u64) as usize;
        let random;
        let block: &[u8] = match fill {
            Fill::Zeros => &zeros[..n],
            Fill::Random => {
                random = (env.random)(n).map_err(|e| {
                    OpError::with_detail("could not get random data", e.to_string())
                })?;
                &random
            }
        };
        match write_retrying(&mut *file, block) {
            Ok(0) => return Err(OpError::new(format!("writing to {path} made no progress")).into()),
            Ok(written) => done += written as u64,
            Err(e) if disk_full(&e) => break,
            Err(e) => {
                return Err(OpError::with_detail(
                    format!("writing to {path} failed"),
                    e.to_string(),
                )
                .into())
            }
        }
        let now = env.clock.now();
        if last.is_none_or(|l| now.saturating_sub(l) > config::WRITE_REPORT_INTERVAL) {
            last = Some(now);
            let rate = done as f64 / now.saturating_sub(started).as_secs_f64().max(1e-3);
            let eta = ((size - done) as f64 / rate.max(1.0)) as u64;
            ctx.progress(Some(done as f64 / size as f64));
            ctx.status(&format!(
                "{} / {} · {}/s · ETA {}s",
                human(Some(done)),
                human(Some(size)),
                human(Some(rate as u64)),
                eta
            ));
        }
    }
    file.sync_all()
        .map_err(|e| OpError::with_detail(format!("syncing {path} failed"), e.to_string()))?;
    Ok(done)
}

/// Wipes `dev` in `mode`. The device must already be unmounted and its signatures removed.
pub fn wipe(ctx: &Ctx, env: &Env, dev: &Dev, mode: WipeMode) -> Result<(), TaskError> {
    let size = dev.size;
    if size == 0 {
        return Err(OpError::new(format!(
            "couldn't read the size of {} — not wiping",
            dev.path
        ))
        .into());
    }
    match mode {
        WipeMode::Quick => {
            let head = size.min(config::QUICK_WIPE_BYTES);
            write_stream(ctx, env, &dev.path, head, Fill::Zeros, false, 0)?;
            if size > head {
                write_stream(ctx, env, &dev.path, head, Fill::Zeros, false, size - head)?;
            }
        }
        WipeMode::Zero => write_stream(ctx, env, &dev.path, size, Fill::Zeros, false, 0)?,
        WipeMode::Random => {
            let name = format!("{}{}", config::MAPPER_PREFIX, config::WIPE_MAPPER_SUFFIX);
            let mut open: Vec<&str> = vec![config::CRYPTSETUP];
            open.extend(config::PLAIN_WIPE_ARGS);
            open.extend([dev.path.as_str(), name.as_str()]);
            ctx.run(Cmd::new(&open).deadline(config::LUKS_DEADLINE))?;
            let mapper = format!("{}/{name}", config::DEV_MAPPER_DIR);
            let written = write_stream(ctx, env, &mapper, size, Fill::Zeros, false, 0);
            // The mapping is always closed; a failure to close must not hide why the write ended.
            let _ = ctx.run(Cmd::new(&[config::CRYPTSETUP, "close", &name]).check(false));
            written?;
        }
        WipeMode::Discard => {
            ctx.run(
                Cmd::new(&["blkdiscard", "-f", &dev.path]).deadline(config::RUNNER_MAX_DEADLINE),
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::testkit::{env, lsblk, sized_node, FakeClock, Rig};
    use super::*;
    use crate::ctx::TaskEvent;
    use crate::device::parse_devices;
    use crate::runner::{FakeRunner, Output};
    use crate::sys::FakeSys;
    use std::io::ErrorKind;
    use std::time::Duration;

    const MIB: u64 = 1 << 20;

    fn dev(size: u64) -> Dev {
        let json = lsblk(&sized_node("sdb", "disk", size, ""));
        parse_devices(&json.stdout, false)
            .unwrap_or_default()
            .remove(0)
    }

    fn progress(events: &[TaskEvent]) -> Vec<f64> {
        events
            .iter()
            .filter_map(|e| match e {
                TaskEvent::Progress(Some(f)) => Some(*f),
                _ => None,
            })
            .collect()
    }

    fn statuses(events: &[TaskEvent]) -> Vec<String> {
        events
            .iter()
            .filter_map(|e| match e {
                TaskEvent::Status(s) => Some(s.clone()),
                _ => None,
            })
            .collect()
    }

    mod wipe_size {
        use super::*;

        #[test]
        fn size_zero_is_refused_in_every_mode_and_writes_nothing() {
            for mode in [
                WipeMode::Quick,
                WipeMode::Zero,
                WipeMode::Random,
                WipeMode::Discard,
            ] {
                // Arrange
                let rig = Rig::new(FakeRunner::new(), FakeSys::new().with_file("/dev/sdb", ""));
                let clock = FakeClock::new(Duration::ZERO);
                // Act
                let res = wipe(&rig.ctx(), &env(&clock), &dev(0), mode);
                // Assert
                assert_eq!(
                    res.err().map(|e| e.to_string()),
                    Some("couldn't read the size of /dev/sdb — not wiping".to_string())
                );
                assert!(rig.runner.calls().is_empty());
                assert_eq!(rig.sys.written("/dev/sdb"), None);
            }
        }
    }

    mod write_retrying {
        use super::*;

        struct Flaky {
            interrupts: u32,
            data: Vec<u8>,
        }

        impl std::io::Write for Flaky {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                if self.interrupts > 0 {
                    self.interrupts -= 1;
                    return Err(ErrorKind::Interrupted.into());
                }
                self.data.extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        impl SysWrite for Flaky {
            fn sync_all(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        #[test]
        fn interrupted_write_is_tried_again() {
            // Arrange
            let mut file = Flaky {
                interrupts: 3,
                data: Vec::new(),
            };
            // Act
            let res = write_retrying(&mut file, b"abc");
            // Assert
            assert_eq!(res.ok(), Some(3));
            assert_eq!(file.data, b"abc");
        }
    }

    mod write_stream {
        use super::*;

        #[test]
        fn writes_every_byte_in_4_mib_blocks_and_reports_each_block() {
            // Arrange
            let rig = Rig::new(FakeRunner::new(), FakeSys::new().with_file("/dev/x", ""));
            let clock = FakeClock::new(Duration::from_secs(1));
            // Act
            let res = write_stream(
                &rig.ctx(),
                &env(&clock),
                "/dev/x",
                10 * MIB,
                Fill::Zeros,
                false,
                0,
            );
            // Assert
            assert!(res.is_ok());
            let data = rig.sys.written("/dev/x").unwrap_or_default();
            assert_eq!(data.len() as u64, 10 * MIB);
            assert!(data.iter().all(|b| *b == 0));
            let events = rig.events();
            assert_eq!(progress(&events), [0.4, 0.8, 1.0]);
            assert_eq!(
                statuses(&events),
                [
                    "4.0M / 10.0M · 4.0M/s · ETA 1s",
                    "8.0M / 10.0M · 4.0M/s · ETA 0s",
                    "10.0M / 10.0M · 3.3M/s · ETA 0s",
                ]
            );
        }

        #[test]
        fn reports_at_most_twice_a_second() {
            // Arrange
            let rig = Rig::new(FakeRunner::new(), FakeSys::new().with_file("/dev/x", ""));
            let clock = FakeClock::new(Duration::from_millis(100));
            // Act
            let res = write_stream(
                &rig.ctx(),
                &env(&clock),
                "/dev/x",
                12 * MIB,
                Fill::Zeros,
                false,
                0,
            );
            // Assert
            assert!(res.is_ok());
            assert_eq!(progress(&rig.events()).len(), 1);
        }

        #[test]
        fn random_fill_uses_the_random_source() {
            // Arrange
            let rig = Rig::new(FakeRunner::new(), FakeSys::new());
            let clock = FakeClock::new(Duration::ZERO);
            // Act
            let res = write_stream(
                &rig.ctx(),
                &env(&clock),
                "/c/vault.luks",
                1000,
                Fill::Random,
                true,
                0,
            );
            // Assert
            assert!(res.is_ok());
            assert_eq!(rig.sys.written("/c/vault.luks"), Some(vec![0xAB; 1000]));
        }

        #[test]
        fn create_makes_a_new_file_and_refuses_an_existing_one() {
            // Arrange
            let rig = Rig::new(
                FakeRunner::new(),
                FakeSys::new().with_file("/c/old.luks", ""),
            );
            let clock = FakeClock::new(Duration::ZERO);
            // Act
            let fresh = write_stream(
                &rig.ctx(),
                &env(&clock),
                "/c/new.luks",
                10,
                Fill::Zeros,
                true,
                0,
            );
            let old = write_stream(
                &rig.ctx(),
                &env(&clock),
                "/c/old.luks",
                10,
                Fill::Zeros,
                true,
                0,
            );
            // Assert
            assert!(fresh.is_ok());
            assert_eq!(
                old.err().map(|e| e.to_string()),
                Some("cannot open /c/old.luks for writing".to_string())
            );
        }

        #[test]
        fn start_moves_the_write_position_first() {
            // Arrange
            let rig = Rig::new(FakeRunner::new(), FakeSys::new().with_file("/dev/x", ""));
            let clock = FakeClock::new(Duration::ZERO);
            // Act
            let res = write_stream(
                &rig.ctx(),
                &env(&clock),
                "/dev/x",
                100,
                Fill::Zeros,
                false,
                4096,
            );
            // Assert
            assert!(res.is_ok());
            assert_eq!(rig.sys.seeks(), [("/dev/x".into(), 4096)]);
        }

        #[test]
        fn seek_failure_is_an_error() {
            // Arrange
            let sys = FakeSys::new()
                .with_file("/dev/x", "")
                .failing("seek_to", ErrorKind::Unsupported);
            let rig = Rig::new(FakeRunner::new(), sys);
            let clock = FakeClock::new(Duration::ZERO);
            // Act
            let res = write_stream(
                &rig.ctx(),
                &env(&clock),
                "/dev/x",
                100,
                Fill::Zeros,
                false,
                10,
            );
            // Assert
            assert!(res.is_err());
        }

        #[test]
        fn disk_full_ends_quietly_after_the_bytes_that_fitted() {
            // Arrange
            let sys = FakeSys::new()
                .with_file("/dev/x", "")
                .with_capacity(5 * MIB as usize);
            let rig = Rig::new(FakeRunner::new(), sys);
            let clock = FakeClock::new(Duration::ZERO);
            // Act
            let res = write_stream(
                &rig.ctx(),
                &env(&clock),
                "/dev/x",
                10 * MIB,
                Fill::Zeros,
                false,
                0,
            );
            // Assert
            assert!(res.is_ok());
            assert_eq!(
                rig.sys.written("/dev/x").map(|d| d.len() as u64),
                Some(5 * MIB)
            );
        }

        #[test]
        fn cancel_in_the_middle_stops_with_cancelled_after_the_finished_block() {
            // Arrange
            let rig = Rig::new(FakeRunner::new(), FakeSys::new().with_file("/dev/x", ""));
            let clock =
                FakeClock::new(Duration::from_secs(1)).cancelling_at_reading(2, rig.cancel.clone());
            // Act
            let res = write_stream(
                &rig.ctx(),
                &env(&clock),
                "/dev/x",
                10 * MIB,
                Fill::Zeros,
                false,
                0,
            );
            // Assert
            assert_eq!(res.err(), Some(TaskError::Cancelled));
            assert_eq!(
                rig.sys.written("/dev/x").map(|d| d.len() as u64),
                Some(4 * MIB)
            );
        }

        #[test]
        fn cancel_before_the_first_block_writes_nothing() {
            // Arrange
            let rig = Rig::new(FakeRunner::new(), FakeSys::new().with_file("/dev/x", ""));
            rig.cancel.store(true, std::sync::atomic::Ordering::SeqCst);
            let clock = FakeClock::new(Duration::ZERO);
            // Act
            let res = write_stream(
                &rig.ctx(),
                &env(&clock),
                "/dev/x",
                MIB,
                Fill::Zeros,
                false,
                0,
            );
            // Assert
            assert_eq!(res.err(), Some(TaskError::Cancelled));
            assert_eq!(rig.sys.written("/dev/x"), None);
        }

        #[test]
        fn missing_device_is_an_error() {
            // Arrange
            let rig = Rig::new(FakeRunner::new(), FakeSys::new());
            let clock = FakeClock::new(Duration::ZERO);
            // Act
            let res = write_stream(
                &rig.ctx(),
                &env(&clock),
                "/dev/gone",
                10,
                Fill::Zeros,
                false,
                0,
            );
            // Assert
            assert!(res.is_err());
        }

        #[test]
        fn sync_failure_is_an_error() {
            // Arrange
            let sys = FakeSys::new()
                .with_file("/dev/x", "")
                .failing("sync_all", ErrorKind::Other);
            let rig = Rig::new(FakeRunner::new(), sys);
            let clock = FakeClock::new(Duration::ZERO);
            // Act
            let res = write_stream(
                &rig.ctx(),
                &env(&clock),
                "/dev/x",
                10,
                Fill::Zeros,
                false,
                0,
            );
            // Assert
            assert_eq!(
                res.err().map(|e| e.to_string()),
                Some("syncing /dev/x failed".to_string())
            );
        }

        #[test]
        fn zero_size_writes_nothing_but_still_syncs() {
            // Arrange
            let rig = Rig::new(FakeRunner::new(), FakeSys::new().with_file("/dev/x", ""));
            let clock = FakeClock::new(Duration::ZERO);
            // Act
            let res = write_stream(&rig.ctx(), &env(&clock), "/dev/x", 0, Fill::Zeros, false, 0);
            // Assert
            assert!(res.is_ok() && progress(&rig.events()).is_empty());
        }
    }

    mod wipe {
        use super::*;

        #[test]
        fn quick_on_a_small_device_zeroes_all_of_it_once() {
            // Arrange
            let rig = Rig::new(FakeRunner::new(), FakeSys::new().with_file("/dev/sdb", ""));
            let clock = FakeClock::new(Duration::ZERO);
            // Act
            let res = wipe(&rig.ctx(), &env(&clock), &dev(10 * MIB), WipeMode::Quick);
            // Assert
            assert!(res.is_ok());
            assert_eq!(
                rig.sys.written("/dev/sdb").map(|d| d.len() as u64),
                Some(10 * MIB)
            );
            assert!(rig.sys.seeks().is_empty());
        }

        #[test]
        fn quick_on_a_large_device_zeroes_the_first_and_the_last_32_mib() {
            // Arrange
            let rig = Rig::new(FakeRunner::new(), FakeSys::new().with_file("/dev/sdb", ""));
            let clock = FakeClock::new(Duration::ZERO);
            // Act
            let res = wipe(&rig.ctx(), &env(&clock), &dev(40 * MIB), WipeMode::Quick);
            // Assert
            assert!(res.is_ok());
            assert_eq!(
                rig.sys.written("/dev/sdb").map(|d| d.len() as u64),
                Some(64 * MIB)
            );
            assert_eq!(rig.sys.seeks(), [("/dev/sdb".into(), 8 * MIB)]);
        }

        #[test]
        fn zero_writes_the_whole_device() {
            // Arrange
            let rig = Rig::new(FakeRunner::new(), FakeSys::new().with_file("/dev/sdb", ""));
            let clock = FakeClock::new(Duration::ZERO);
            // Act
            let res = wipe(&rig.ctx(), &env(&clock), &dev(9 * MIB), WipeMode::Zero);
            // Assert
            assert!(res.is_ok());
            assert_eq!(
                rig.sys.written("/dev/sdb").map(|d| d.len() as u64),
                Some(9 * MIB)
            );
        }

        #[test]
        fn random_maps_writes_through_the_mapper_and_closes_it() {
            // Arrange
            let sys = FakeSys::new().with_file("/dev/mapper/cryptic-vaults_wipe", "");
            let rig = Rig::new(FakeRunner::new(), sys);
            let clock = FakeClock::new(Duration::ZERO);
            // Act
            let res = wipe(&rig.ctx(), &env(&clock), &dev(MIB), WipeMode::Random);
            // Assert
            assert!(res.is_ok());
            assert_eq!(
                rig.commands(),
                [
                    "cryptsetup open --type plain --cipher aes-xts-plain64 --key-size 512 --key-file /dev/urandom --keyfile-size 64 /dev/sdb cryptic-vaults_wipe",
                    "cryptsetup close cryptic-vaults_wipe",
                ]
            );
            assert!(rig.runner.calls()[0].check && !rig.runner.calls()[1].check);
            assert_eq!(
                rig.sys
                    .written("/dev/mapper/cryptic-vaults_wipe")
                    .map(|d| d.len() as u64),
                Some(MIB)
            );
        }

        #[test]
        fn random_closes_the_mapper_even_when_the_write_is_cancelled() {
            // Arrange
            let sys = FakeSys::new().with_file("/dev/mapper/cryptic-vaults_wipe", "");
            let rig = Rig::new(FakeRunner::new(), sys);
            rig.cancel.store(true, std::sync::atomic::Ordering::SeqCst);
            let clock = FakeClock::new(Duration::ZERO);
            // Act
            let res = wipe(&rig.ctx(), &env(&clock), &dev(MIB), WipeMode::Random);
            // Assert
            assert_eq!(res.err(), Some(TaskError::Cancelled));
            assert_eq!(
                rig.commands().last().map(String::as_str),
                Some("cryptsetup close cryptic-vaults_wipe")
            );
        }

        #[test]
        fn random_whose_mapping_fails_writes_and_closes_nothing() {
            // Arrange
            let runner = FakeRunner::new().always(&["cryptsetup"], Output::fail(1, "no"));
            let rig = Rig::new(runner, FakeSys::new());
            let clock = FakeClock::new(Duration::ZERO);
            // Act
            let res = wipe(&rig.ctx(), &env(&clock), &dev(MIB), WipeMode::Random);
            // Assert
            assert_eq!(
                res.err().map(|e| e.to_string()),
                Some("cryptsetup failed (exit 1)".to_string())
            );
            assert_eq!(rig.commands().len(), 1);
        }

        #[test]
        fn discard_runs_blkdiscard_force() {
            // Arrange
            let rig = Rig::new(FakeRunner::new(), FakeSys::new());
            let clock = FakeClock::new(Duration::ZERO);
            // Act
            let res = wipe(&rig.ctx(), &env(&clock), &dev(MIB), WipeMode::Discard);
            // Assert
            assert!(res.is_ok());
            assert_eq!(rig.commands(), ["blkdiscard -f /dev/sdb"]);
            assert_eq!(rig.sys.written("/dev/sdb"), None);
        }

        #[test]
        fn discard_failure_is_an_error() {
            // Arrange
            let runner = FakeRunner::new().always(&["blkdiscard"], Output::fail(1, "unsupported"));
            let rig = Rig::new(runner, FakeSys::new());
            let clock = FakeClock::new(Duration::ZERO);
            // Act
            let res = wipe(&rig.ctx(), &env(&clock), &dev(MIB), WipeMode::Discard);
            // Assert
            assert_eq!(
                res.err().map(|e| e.to_string()),
                Some("blkdiscard failed (exit 1)".to_string())
            );
        }
    }

    mod wipe_mode {
        use super::*;

        #[test]
        fn parse_and_name_round_trip() {
            // Arrange
            let names = ["quick", "zero", "random", "discard"];
            // Act
            let back: Vec<Option<&str>> = names
                .iter()
                .map(|n| WipeMode::parse(n).map(WipeMode::name))
                .collect();
            // Assert
            assert_eq!(back, names.map(Some));
            assert_eq!(WipeMode::parse("shred"), None);
        }
    }
}
