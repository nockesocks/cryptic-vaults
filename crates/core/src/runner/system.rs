//! Real processes with `std::process`: argv only, a fixed environment, the child in its own process group,
//! secrets over a pipe and wiped after the write, output bounded to its tail, a hard deadline.

use std::io::{self, Read, Write};
use std::mem::ManuallyDrop;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rustix::io::{dup2, fcntl_dupfd_cloexec, fcntl_getfd, fcntl_setfd, FdFlags};
use rustix::process::{kill_process_group, Pid, Signal};

use super::{apply_check, strip_control, Cmd, Input, Output, RunError, Runner};
use crate::config;

pub struct SystemRunner;

/// What a writer thread did: `Ok` or the I/O error (EPIPE when the child stopped reading).
type WriteResult = io::Result<()>;

/// The threads that feed the child's stdin and secret pipe, and the receivers of its output tails.
type Helpers = (Vec<JoinHandle<WriteResult>>, [Option<Receiver<Vec<u8>>>; 2]);

impl Runner for SystemRunner {
    fn spawn_detached(&self, cmd: Cmd) -> Result<(), RunError> {
        let argv0 = cmd.argv0().to_string();
        if cmd.argv.is_empty() {
            return Err(RunError::EmptyArgv);
        }
        cmd.validate()?;
        let program =
            resolve_program(&argv0, config::RUNNER_PATH).ok_or_else(|| RunError::Spawn {
                argv0: argv0.clone(),
                source: io::Error::from(io::ErrorKind::NotFound),
            })?;
        let mut command = Command::new(&program);
        command.args(&cmd.argv[1..]).env_clear();
        command
            .env("PATH", config::RUNNER_PATH)
            .env("LC_ALL", config::RUNNER_LOCALE)
            .env("LANG", config::RUNNER_LOCALE);
        command.envs(cmd.env.iter().map(|(k, v)| (k, v)));
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // SAFETY: the closure runs in the forked child before exec and calls only `setsid`, which is
        // async-signal-safe and touches no memory of ours. A new session also gives the browser its own process
        // group and no controlling terminal, so the app's Ctrl-C and its hang-up never reach it.
        unsafe {
            command.pre_exec(|| {
                rustix::process::setsid()
                    .map(|_| ())
                    .map_err(io::Error::from)
            });
        }
        let mut child = command.spawn().map_err(|source| RunError::Spawn {
            argv0: argv0.clone(),
            source,
        })?;
        // Reaped on its own thread so it never lingers as a zombie; nobody waits for the result.
        let _ = thread::Builder::new()
            .name("cryptic-vaults-detached".into())
            .spawn(move || {
                let _ = child.wait();
            });
        Ok(())
    }

    fn run(&self, cmd: Cmd) -> Result<Output, RunError> {
        let argv0 = cmd.argv0().to_string();
        if cmd.argv.is_empty() {
            return Err(RunError::EmptyArgv);
        }
        cmd.validate()?;
        let io_err = |source: io::Error| RunError::Io {
            argv0: argv0.clone(),
            source,
        };
        let program =
            resolve_program(&argv0, config::RUNNER_PATH).ok_or_else(|| RunError::Spawn {
                argv0: argv0.clone(),
                source: io::Error::from(io::ErrorKind::NotFound),
            })?;

        let mut command = Command::new(&program);
        command.args(&cmd.argv[1..]).env_clear();
        command
            .env("PATH", config::RUNNER_PATH)
            .env("LC_ALL", config::RUNNER_LOCALE)
            .env("LANG", config::RUNNER_LOCALE);
        command.envs(cmd.env.iter().map(|(k, v)| (k, v)));
        command.stdin(if matches!(cmd.stdin, Input::Null) {
            Stdio::null()
        } else {
            Stdio::piped()
        });
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        command.process_group(0);

        let mut cmd = cmd;
        // Held from the creation of the secret pipe until the child has been started and our copy of the read
        // end is closed, so no other spawn in this process can inherit the pipe (see `cloexec_pipe`).
        let spawn_guard = spawn_guard();
        let secret_pipe = match cmd.extra_fd.is_some() {
            true => Some(prepare_extra_fd(&mut command).map_err(io_err)?),
            false => None,
        };

        let spawned = command.spawn();
        drop(command); // the child has its own copy of the read end; ours must close so EPIPE can happen
        drop(spawn_guard);
        let mut child = spawned.map_err(|source| RunError::Spawn {
            argv0: argv0.clone(),
            source,
        })?;
        let pgid = Pid::from_raw(child.id() as i32);

        let started = start_helpers(&mut cmd, &mut child, secret_pipe);
        let (writers, readers) = match started {
            Ok(helpers) => helpers,
            Err(source) => {
                stop_group(pgid);
                let _ = child.wait();
                return Err(io_err(source));
            }
        };

        let deadline = deadline_after(Instant::now(), cmd.deadline);
        let status = match wait_until(&mut child, deadline) {
            Ok(Some(status)) => status,
            Ok(None) => {
                stop_group(pgid);
                let _ = child.wait();
                finish_threads(writers, readers, config::RUNNER_READER_GRACE);
                return Err(RunError::Timeout { argv0 });
            }
            Err(source) => {
                stop_group(pgid);
                let _ = child.wait();
                finish_threads(writers, readers, config::RUNNER_READER_GRACE);
                return Err(io_err(source));
            }
        };

        // The leader has gone; a helper that kept the pipes open gets until the deadline, then is killed.
        let remaining = deadline.saturating_duration_since(Instant::now());
        let collected = collect(readers, remaining);
        let (stdout, stderr) = match collected {
            Some(tails) => tails,
            None => {
                stop_group(pgid);
                return Err(RunError::Timeout { argv0 });
            }
        };
        // A writer that is still blocked now (a helper holds the pipe open and reads nothing) is given up on.
        let write_error = match join_writers(writers, config::RUNNER_WRITER_GRACE) {
            Ok(error) => error,
            Err(source) => {
                stop_group(pgid);
                return Err(io_err(source));
            }
        };

        let output = Output {
            code: exit_code(status),
            stdout: lossy(stdout),
            stderr: lossy(stderr),
        };
        let checked = apply_check(&argv0, cmd.check, output)?;
        match write_error {
            // The child ended without reading all its input; the caller who asked for no check wants its answer.
            Some(source) if source.kind() == io::ErrorKind::BrokenPipe && !cmd.check => Ok(checked),
            Some(source) => Err(io_err(source)),
            None => Ok(checked),
        }
    }
}

/// Starts the writer threads (secret pipe, stdin) and the output readers. On failure the caller kills the child.
fn start_helpers(
    cmd: &mut Cmd,
    child: &mut Child,
    secret_pipe: Option<OwnedFd>,
) -> io::Result<Helpers> {
    let mut writers: Vec<JoinHandle<WriteResult>> = Vec::new();
    if let (Some(secret), Some(write_end)) = (cmd.extra_fd.take(), secret_pipe) {
        writers.push(thread::Builder::new().spawn(move || {
            let mut file = std::fs::File::from(write_end);
            file.write_all(secret.as_bytes()) // `file` closes here, `secret` is wiped on drop
        })?);
    }
    match std::mem::take(&mut cmd.stdin) {
        Input::Null => {}
        Input::Secret(secret) => {
            if let Some(stdin) = child.stdin.take() {
                writers.push(
                    thread::Builder::new()
                        .spawn(move || write_and_close(stdin, secret.as_bytes()))?,
                );
            }
        }
        Input::Bytes(bytes) => {
            if let Some(stdin) = child.stdin.take() {
                writers.push(thread::Builder::new().spawn(move || write_and_close(stdin, &bytes))?);
            }
        }
    }
    let readers = [
        child
            .stdout
            .take()
            .map(|p| spawn_reader(p, cmd.max_output))
            .transpose()?,
        child
            .stderr
            .take()
            .map(|p| spawn_reader(p, cmd.max_output))
            .transpose()?,
    ];
    Ok((writers, readers))
}

/// `from` plus `wait`, cut to `RUNNER_MAX_DEADLINE`. If even that cannot be represented the deadline is `from`
/// itself: a command then times out at once, never panics.
fn deadline_after(from: Instant, wait: Duration) -> Instant {
    from.checked_add(wait.min(config::RUNNER_MAX_DEADLINE))
        .unwrap_or(from)
}

/// Held while a pipe is created and a child started: on macOS (no `pipe2`) a pipe is not close-on-exec from its
/// first instant, so a concurrent spawn must not run in that window. Elsewhere there is nothing to hold.
struct SpawnGuard {
    #[cfg(target_vendor = "apple")]
    _lock: std::sync::MutexGuard<'static, ()>,
}

// An explicit Drop so `drop(spawn_guard)` marks the end of the window on every platform (on Linux the guard
// is empty, and clippy rejects dropping a type without Drop).
impl Drop for SpawnGuard {
    fn drop(&mut self) {}
}

#[cfg(target_vendor = "apple")]
static SPAWN_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn spawn_guard() -> SpawnGuard {
    SpawnGuard {
        #[cfg(target_vendor = "apple")]
        _lock: SPAWN_LOCK.lock().unwrap_or_else(|e| e.into_inner()),
    }
}

/// Waits up to `grace` for every writer; the first error among them, or an error when one is still running.
fn join_writers(
    writers: Vec<JoinHandle<WriteResult>>,
    grace: Duration,
) -> io::Result<Option<io::Error>> {
    let end = deadline_after(Instant::now(), grace);
    while !writers.iter().all(JoinHandle::is_finished) {
        let now = Instant::now();
        if now >= end {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the input could not be delivered: something still holds the pipe open",
            ));
        }
        thread::sleep(config::RUNNER_POLL.min(end - now));
    }
    Ok(writers
        .into_iter()
        .filter_map(|w| {
            w.join()
                .unwrap_or_else(|_| Err(io::Error::other("a writer thread panicked")))
                .err()
        })
        .next())
}

/// The program file for `argv0`: itself if it has a slash, else the first executable in `path_dirs`.
fn resolve_program(argv0: &str, path_dirs: &str) -> Option<PathBuf> {
    if argv0.is_empty() {
        return None;
    }
    if argv0.contains('/') {
        return Some(PathBuf::from(argv0));
    }
    path_dirs
        .split(':')
        .map(|dir| Path::new(dir).join(argv0))
        .find(|candidate| is_executable_file(candidate))
}

fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// A pipe whose two ends close on exec. macOS has no `pipe2`, so there the flag is set right after
/// creation; the caller holds `spawn_guard` across that window, so no concurrent spawn inherits the ends.
fn cloexec_pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    #[cfg(not(target_vendor = "apple"))]
    {
        Ok(rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC)?)
    }
    #[cfg(target_vendor = "apple")]
    {
        let (read_end, write_end) = rustix::pipe::pipe()?;
        for end in [&read_end, &write_end] {
            fcntl_setfd(end, fcntl_getfd(end)? | FdFlags::CLOEXEC)?;
        }
        Ok((read_end, write_end))
    }
}

/// Creates the secret pipe and arranges that the child finds its read end as fd 3. Returns the write end.
fn prepare_extra_fd(command: &mut Command) -> io::Result<OwnedFd> {
    let (mut read_end, write_end) = cloexec_pipe()?;
    // Never let the read end sit on 0..=2, where the child's stdio set-up would overwrite it.
    if read_end.as_raw_fd() < config::EXTRA_FD {
        read_end = fcntl_dupfd_cloexec(&read_end, config::EXTRA_FD)?;
    }
    let source = read_end.as_raw_fd();
    // SAFETY: the closure runs in the forked child before exec and calls only async-signal-safe functions
    // (dup2, fcntl) on plain integers, with no allocation and no locks. `source` stays open in the parent until
    // after the spawn because `read_end` is moved into the closure below and dropped with the command.
    unsafe {
        command.pre_exec(move || {
            let _keep_open = &read_end;
            if source == config::EXTRA_FD {
                // Already fd 3: the CLOEXEC flag would close it at exec, so clear it.
                let fd = std::os::fd::BorrowedFd::borrow_raw(source);
                let flags = fcntl_getfd(fd)?;
                fcntl_setfd(fd, flags & !FdFlags::CLOEXEC)?;
            } else {
                // dup2 leaves CLOEXEC off on the copy, so fd 3 survives the exec. The target is not ours to close.
                let mut target = ManuallyDrop::new(OwnedFd::from_raw_fd(config::EXTRA_FD));
                dup2(
                    std::os::fd::BorrowedFd::borrow_raw(source).as_fd(),
                    &mut target,
                )?;
            }
            Ok(())
        });
    }
    Ok(write_end)
}

fn write_and_close(mut pipe: impl Write, bytes: &[u8]) -> WriteResult {
    pipe.write_all(bytes)?;
    pipe.flush()
    // the pipe is dropped by the caller's move: the child sees EOF
}

/// Reads a stream to its end, keeping only the last `max` bytes.
fn spawn_reader(mut pipe: impl Read + Send + 'static, max: usize) -> io::Result<Receiver<Vec<u8>>> {
    let (tx, rx) = mpsc::channel();
    thread::Builder::new().spawn(move || {
        let mut tail = TailBuffer::new(max);
        let mut chunk = [0u8; 8192];
        loop {
            match pipe.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => tail.push(&chunk[..n]),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        let _ = tx.send(tail.into_bytes());
    })?;
    Ok(rx)
}

/// The last `max` bytes pushed so far, without keeping more than twice that.
struct TailBuffer {
    max: usize,
    bytes: Vec<u8>,
}

impl TailBuffer {
    fn new(max: usize) -> Self {
        TailBuffer {
            max,
            bytes: Vec::new(),
        }
    }

    fn push(&mut self, chunk: &[u8]) {
        self.bytes.extend_from_slice(chunk);
        if self.bytes.len() > self.max.saturating_mul(2).max(chunk.len()) {
            self.trim();
        }
    }

    fn trim(&mut self) {
        let extra = self.bytes.len().saturating_sub(self.max);
        self.bytes.drain(..extra);
    }

    fn into_bytes(mut self) -> Vec<u8> {
        self.trim();
        self.bytes
    }
}

fn wait_until(child: &mut Child, deadline: Instant) -> io::Result<Option<ExitStatus>> {
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        let now = Instant::now();
        if now >= deadline {
            return Ok(None);
        }
        thread::sleep(config::RUNNER_POLL.min(deadline - now));
    }
}

/// SIGKILL to the whole process group of the child. A group that is already gone is not an error.
fn stop_group(pgid: Option<Pid>) {
    if let Some(pgid) = pgid {
        let _ = kill_process_group(pgid, Signal::KILL);
    }
}

fn exit_code(status: ExitStatus) -> i32 {
    status
        .code()
        .unwrap_or_else(|| status.signal().map_or(-1, |s| 128 + s))
}

/// The text of a tail, invalid UTF-8 and control characters (but not newline or tab) replaced by U+FFFD.
fn lossy(bytes: Vec<u8>) -> String {
    strip_control(&String::from_utf8_lossy(&bytes))
}

/// Both tails, or `None` when a reader is still open when `wait` runs out.
fn collect(readers: [Option<Receiver<Vec<u8>>>; 2], wait: Duration) -> Option<(Vec<u8>, Vec<u8>)> {
    let end = deadline_after(Instant::now(), wait);
    let mut tails = [Vec::new(), Vec::new()];
    for (tail, reader) in tails.iter_mut().zip(readers) {
        if let Some(rx) = reader {
            match rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
                Ok(bytes) => *tail = bytes,
                Err(RecvTimeoutError::Timeout) => return None,
                Err(RecvTimeoutError::Disconnected) => {}
            }
        }
    }
    let [stdout, stderr] = tails;
    Some((stdout, stderr))
}

/// After a kill: give the threads a short grace to end. A thread that outlives it is left to finish alone.
fn finish_threads(
    writers: Vec<JoinHandle<WriteResult>>,
    readers: [Option<Receiver<Vec<u8>>>; 2],
    grace: Duration,
) {
    let _ = collect(readers, grace);
    for writer in writers {
        if writer.is_finished() {
            let _ = writer.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secret::Secret;

    fn sh(script: &str) -> Cmd {
        Cmd::new(&["sh", "-c", script]).deadline(Duration::from_secs(20))
    }

    mod run {
        use super::*;

        #[test]
        fn success_returns_stdout_and_code_zero() {
            // Arrange
            let cmd = sh("echo hello; echo oops >&2");
            // Act
            let out = SystemRunner.run(cmd);
            // Assert
            assert_eq!(
                out.ok(),
                Some(Output {
                    code: 0,
                    stdout: "hello\n".into(),
                    stderr: "oops\n".into()
                })
            );
        }

        #[test]
        fn nonzero_exit_with_check_is_exit_error_with_stderr_tail() {
            // Arrange
            let cmd = sh("echo bad >&2; exit 7");
            // Act
            let res = SystemRunner.run(cmd);
            // Assert
            assert!(
                matches!(res, Err(RunError::Exit { code: 7, ref stderr_tail, .. }) if stderr_tail == "bad\n")
            );
        }

        #[test]
        fn nonzero_exit_without_check_returns_the_code() {
            // Arrange
            let cmd = sh("exit 3").check(false);
            // Act
            let out = SystemRunner.run(cmd);
            // Assert
            assert_eq!(out.map(|o| o.code).ok(), Some(3));
        }

        #[test]
        fn killed_by_signal_reports_128_plus_signal() {
            // Arrange
            let cmd = sh("kill -9 $$").check(false);
            // Act
            let out = SystemRunner.run(cmd);
            // Assert
            assert_eq!(out.map(|o| o.code).ok(), Some(137));
        }

        #[test]
        fn timeout_kills_the_whole_process_group_quickly() {
            // Arrange: the shell forks a background sleep, then sleeps itself
            let marker = "31337";
            let cmd = Cmd::new(&["sh", "-c", &format!("sleep {marker} & sleep {marker}")])
                .deadline(Duration::from_millis(300));
            let started = Instant::now();
            // Act
            let res = SystemRunner.run(cmd);
            // Assert
            assert!(matches!(res, Err(RunError::Timeout { .. })));
            assert!(started.elapsed() < Duration::from_secs(5));
            thread::sleep(Duration::from_millis(200));
            let left = SystemRunner
                .run(Cmd::new(&["pgrep", "-f", &format!("sleep {marker}")]).check(false));
            assert_eq!(
                left.map(|o| o.code).ok(),
                Some(1),
                "the child sleep must be gone"
            );
        }

        #[test]
        fn helper_holding_the_pipes_after_the_leader_exits_is_cut_at_the_deadline() {
            // Arrange: the shell exits at once, its background sleep keeps stdout open
            let cmd =
                Cmd::new(&["sh", "-c", "sleep 30 & exit 0"]).deadline(Duration::from_millis(300));
            let started = Instant::now();
            // Act
            let res = SystemRunner.run(cmd);
            // Assert
            assert!(matches!(res, Err(RunError::Timeout { .. })));
            assert!(started.elapsed() < Duration::from_secs(5));
        }

        #[test]
        fn output_is_bounded_to_the_tail() {
            // Arrange: 100 000 bytes of 'a' then "END"
            let cmd = sh("head -c 100000 /dev/zero | tr '\\0' a; printf END").max_output(10);
            // Act
            let out = SystemRunner.run(cmd);
            // Assert
            assert_eq!(out.map(|o| o.stdout).ok().as_deref(), Some("aaaaaaaEND"));
        }

        #[test]
        fn zero_max_output_returns_empty_streams() {
            // Arrange
            let cmd = sh("echo hi; echo there >&2").max_output(0);
            // Act
            let out = SystemRunner.run(cmd);
            // Assert
            assert_eq!(out.ok(), Some(Output::ok("")));
        }

        #[test]
        fn null_input_means_stdin_is_dev_null() {
            // Arrange
            let cmd = Cmd::new(&["cat"]).deadline(Duration::from_secs(5));
            // Act
            let out = SystemRunner.run(cmd);
            // Assert
            assert_eq!(out.ok(), Some(Output::ok("")));
        }

        #[test]
        fn secret_input_reaches_stdin() {
            // Arrange
            let cmd = Cmd::new(&["cat"]).stdin(Input::Secret(Secret::from_string("s3cret".into())));
            // Act
            let out = SystemRunner.run(cmd);
            // Assert
            assert_eq!(out.map(|o| o.stdout).ok().as_deref(), Some("s3cret"));
        }

        #[test]
        fn bytes_input_reaches_stdin() {
            // Arrange
            let cmd = Cmd::new(&["cat"]).stdin(Input::bytes(b"label: gpt\n".to_vec()));
            // Act
            let out = SystemRunner.run(cmd);
            // Assert
            assert_eq!(out.map(|o| o.stdout).ok().as_deref(), Some("label: gpt\n"));
        }

        #[test]
        fn extra_fd_secret_reaches_dev_fd_3() {
            // Arrange
            let cmd =
                Cmd::new(&["cat", "/dev/fd/3"]).extra_fd(Secret::from_string("through-fd3".into()));
            // Act
            let out = SystemRunner.run(cmd);
            // Assert
            assert_eq!(out.map(|o| o.stdout).ok().as_deref(), Some("through-fd3"));
        }

        #[test]
        fn extra_fd_and_stdin_secret_work_together() {
            // Arrange
            let cmd = sh("cat; printf '|'; cat /dev/fd/3")
                .stdin(Input::Secret(Secret::from_string("old".into())))
                .extra_fd(Secret::from_string("new".into()));
            // Act
            let out = SystemRunner.run(cmd);
            // Assert
            assert_eq!(out.map(|o| o.stdout).ok().as_deref(), Some("old|new"));
        }

        #[test]
        fn environment_is_cleared_to_the_fixed_variables() {
            // Arrange
            std::env::set_var("CRYPTIC_VAULTS_TEST_LEAK", "1");
            let cmd = Cmd::new(&["/usr/bin/env"]);
            // Act
            let out = SystemRunner.run(cmd).map(|o| o.stdout).unwrap_or_default();
            // Assert
            let mut lines: Vec<&str> = out.lines().collect();
            lines.sort_unstable();
            assert_eq!(
                lines,
                ["LANG=C", "LC_ALL=C", "PATH=/usr/sbin:/usr/bin:/sbin:/bin"]
            );
        }

        #[test]
        fn cmd_env_is_added_to_the_fixed_variables() {
            // Arrange
            let cmd = Cmd::new(&["/usr/bin/env"]).env("HOME", "/h");
            // Act
            let out = SystemRunner.run(cmd).map(|o| o.stdout).unwrap_or_default();
            // Assert
            assert!(out.lines().any(|l| l == "HOME=/h"));
        }

        #[test]
        fn missing_binary_is_spawn_error() {
            // Arrange
            let cmd = Cmd::new(&["definitely-not-a-tool-xyz"]);
            // Act
            let res = SystemRunner.run(cmd);
            // Assert
            assert!(
                matches!(res, Err(RunError::Spawn { ref argv0, .. }) if argv0 == "definitely-not-a-tool-xyz")
            );
        }

        #[test]
        fn path_with_slash_that_does_not_exist_is_spawn_error() {
            // Arrange
            let cmd = Cmd::new(&["/nonexistent/dir/tool"]);
            // Act
            let res = SystemRunner.run(cmd);
            // Assert
            assert!(matches!(res, Err(RunError::Spawn { .. })));
        }

        #[test]
        fn empty_argv_is_error() {
            // Arrange / Act
            let res = SystemRunner.run(Cmd::new::<&str>(&[]));
            // Assert
            assert!(matches!(res, Err(RunError::EmptyArgv)));
        }

        #[test]
        fn child_exiting_before_reading_the_secret_is_an_error_not_a_panic() {
            // Arrange: a secret larger than the pipe buffer, so the write can only end with EPIPE
            let big = Secret::new(vec![b'x'; 4 << 20]);
            let cmd = sh("exit 0").stdin(Input::Secret(big));
            // Act
            let res = SystemRunner.run(cmd);
            // Assert
            assert!(
                matches!(res, Err(RunError::Io { ref source, .. }) if source.kind() == io::ErrorKind::BrokenPipe)
            );
        }

        #[test]
        fn child_exiting_before_reading_the_fd3_secret_is_an_error_not_a_panic() {
            // Arrange
            let big = Secret::new(vec![b'x'; 4 << 20]);
            let cmd = sh("exit 0").extra_fd(big);
            // Act
            let res = SystemRunner.run(cmd);
            // Assert
            assert!(
                matches!(res, Err(RunError::Io { ref source, .. }) if source.kind() == io::ErrorKind::BrokenPipe)
            );
        }

        #[test]
        fn failing_child_that_ignores_its_input_reports_the_exit_not_the_pipe() {
            // Arrange
            let cmd = sh("exit 9").stdin(Input::Secret(Secret::new(vec![b'x'; 4 << 20])));
            // Act
            let res = SystemRunner.run(cmd);
            // Assert
            assert!(matches!(res, Err(RunError::Exit { code: 9, .. })));
        }

        #[test]
        fn invalid_utf8_output_is_replaced_not_dropped() {
            // Arrange
            let cmd = sh("printf 'a\\377b'");
            // Act
            let out = SystemRunner.run(cmd);
            // Assert
            assert_eq!(out.map(|o| o.stdout).ok().as_deref(), Some("a\u{fffd}b"));
        }

        #[test]
        fn control_characters_in_output_are_replaced_but_newlines_stay() {
            // Arrange
            let cmd = sh("printf 'a\\033[31mb\\007\\tc\\n'");
            // Act
            let out = SystemRunner.run(cmd);
            // Assert
            assert_eq!(
                out.map(|o| o.stdout).ok().as_deref(),
                Some("a\u{fffd}[31mb\u{fffd}\tc\n")
            );
        }

        #[test]
        fn unchecked_child_that_ignores_big_input_returns_its_output_not_io() {
            // Arrange
            let cmd = sh("echo done; exit 3")
                .stdin(Input::Secret(Secret::new(vec![b'x'; 4 << 20])))
                .check(false);
            // Act
            let out = SystemRunner.run(cmd);
            // Assert
            assert_eq!(
                out.ok(),
                Some(Output {
                    code: 3,
                    stdout: "done\n".into(),
                    stderr: String::new()
                })
            );
        }

        #[test]
        fn unchecked_child_that_ignores_big_fd3_input_returns_its_output() {
            // Arrange
            let cmd = sh("exit 0")
                .extra_fd(Secret::new(vec![b'x'; 4 << 20]))
                .check(false);
            // Act
            let out = SystemRunner.run(cmd);
            // Assert
            assert_eq!(out.map(|o| o.code).ok(), Some(0));
        }

        #[test]
        fn writer_blocked_by_a_helper_that_keeps_stdin_open_is_cut_with_an_io_error() {
            // Arrange: the shell saves its stdin on fd 4, hands it to a background sleep that never reads, and exits
            let cmd = Cmd::new(&[
                "sh",
                "-c",
                "exec 4<&0; sleep 30 0<&4 >/dev/null 2>&1 & exit 0",
            ])
            .stdin(Input::bytes(vec![b'x'; 4 << 20]))
            .deadline(Duration::from_secs(20));
            let started = Instant::now();
            // Act
            let res = SystemRunner.run(cmd);
            // Assert
            assert!(
                matches!(res, Err(RunError::Io { ref source, .. }) if source.kind() == io::ErrorKind::TimedOut),
                "{res:?}"
            );
            assert!(started.elapsed() < Duration::from_secs(10));
        }

        #[test]
        fn huge_deadline_does_not_overflow_or_panic() {
            // Arrange
            let cmd = sh("echo hi").deadline(Duration::MAX);
            // Act
            let out = SystemRunner.run(cmd);
            // Assert
            assert_eq!(out.map(|o| o.stdout).ok().as_deref(), Some("hi\n"));
        }

        #[test]
        fn refused_environment_key_is_an_io_error_and_nothing_starts() {
            // Arrange
            let cmd = Cmd::new(&["/usr/bin/true"]).env("LD_PRELOAD", "/x");
            // Act
            let res = SystemRunner.run(cmd);
            // Assert
            assert!(matches!(res, Err(RunError::Io { .. })));
        }

        #[test]
        fn relative_path_with_a_slash_is_an_io_error_and_nothing_starts() {
            // Arrange
            let cmd = Cmd::new(&["./true"]);
            // Act
            let res = SystemRunner.run(cmd);
            // Assert
            assert!(matches!(res, Err(RunError::Io { .. })));
        }
    }

    mod spawn_detached {
        use super::*;
        use rustix::process::{getsid, kill_process, Pid, Signal};

        #[test]
        fn child_leads_its_own_session_and_gets_the_given_environment() {
            // Arrange
            let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../target/test-tmp")
                .join(format!("cv-detached-{}", std::process::id()));
            let _ = std::fs::create_dir_all(&dir);
            let cmd = Cmd::new(&["sh", "-c", "echo $$ > \"$HOME/pid\"; exec sleep 5"])
                .env("HOME", &dir.to_string_lossy());
            // Act
            let started = SystemRunner.spawn_detached(cmd);
            let mut pid = None;
            for _ in 0..200 {
                pid = std::fs::read_to_string(dir.join("pid"))
                    .ok()
                    .and_then(|t| t.trim().parse::<i32>().ok())
                    .and_then(Pid::from_raw);
                if pid.is_some() {
                    break;
                }
                thread::sleep(Duration::from_millis(25));
            }
            // Assert
            let child_session = pid.and_then(|p| getsid(Some(p)).ok());
            if let Some(p) = pid {
                let _ = kill_process(p, Signal::TERM);
            }
            let _ = std::fs::remove_dir_all(&dir);
            assert!(started.is_ok());
            assert_eq!(child_session, pid);
        }
    }

    mod deadline_after {
        use super::*;

        #[test]
        fn adds_a_normal_wait() {
            // Arrange
            let now = Instant::now();
            // Act
            let end = deadline_after(now, Duration::from_secs(5));
            // Assert
            assert_eq!(end - now, Duration::from_secs(5));
        }

        #[test]
        fn caps_a_huge_wait_instead_of_overflowing() {
            // Arrange
            let now = Instant::now();
            // Act
            let end = deadline_after(now, Duration::MAX);
            // Assert
            assert_eq!(end - now, config::RUNNER_MAX_DEADLINE);
        }
    }

    #[cfg(target_vendor = "apple")]
    mod spawn_guard {
        use super::*;

        #[test]
        fn is_exclusive_while_held() {
            // Arrange
            let held = spawn_guard();
            // Act
            let second = SPAWN_LOCK.try_lock().is_err();
            drop(held);
            let after = SPAWN_LOCK.try_lock().is_ok();
            // Assert
            assert!(second && after);
        }
    }

    mod resolve_program {
        use super::*;

        #[test]
        fn plain_name_is_found_in_the_fixed_path() {
            // Arrange / Act
            let p = resolve_program("sh", config::RUNNER_PATH);
            // Assert
            assert!(p.is_some_and(|p| p.ends_with("sh")));
        }

        #[test]
        fn name_missing_from_the_path_is_none() {
            // Arrange / Act
            let p = resolve_program("no-such-tool-xyz", config::RUNNER_PATH);
            // Assert
            assert!(p.is_none());
        }

        #[test]
        fn name_with_slash_is_used_as_given() {
            // Arrange / Act
            let p = resolve_program("./x", "/bin");
            // Assert
            assert_eq!(p, Some(PathBuf::from("./x")));
        }

        #[test]
        fn empty_name_is_none() {
            // Arrange / Act / Assert
            assert!(resolve_program("", "/bin").is_none());
        }

        #[test]
        fn directory_named_like_the_tool_is_skipped() {
            // Arrange: /usr is a directory, so a tool called "usr" must not resolve against "/"
            // Act
            let p = resolve_program("usr", "/");
            // Assert
            assert!(p.is_none());
        }
    }

    mod tail_buffer {
        use super::*;

        #[test]
        fn keeps_only_the_last_bytes_across_pushes() {
            // Arrange
            let mut t = TailBuffer::new(4);
            // Act
            for chunk in [&b"abc"[..], b"defg", b"hi"] {
                t.push(chunk);
            }
            // Assert
            assert_eq!(t.into_bytes(), b"fghi");
        }

        #[test]
        fn shorter_than_max_is_kept_whole() {
            // Arrange
            let mut t = TailBuffer::new(100);
            // Act
            t.push(b"abc");
            // Assert
            assert_eq!(t.into_bytes(), b"abc");
        }
    }
}
