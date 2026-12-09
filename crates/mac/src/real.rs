//! The real files, clock, terminal and interactive programs.

use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, IsTerminal, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use cryptic_vaults_core::runner::{Cmd, Runner, SystemRunner};
use rustix::fs::{
    chownat, fstat, open, openat, unlinkat, AtFlags, Dir, FileType, Gid, Mode, OFlags, Uid, CWD,
};

use crate::config;
use crate::ports::{Clock, Console, Fs, Interactive, Out};

pub struct RealFs;

/// A folder opened as a handle, refusing a symbolic link in its last component. Every later open and delete is
/// relative to the handle, so the folder cannot be swapped for a link in between (the folders belong to the user
/// while this program runs as root).
fn open_dir_nofollow(dir: &Path) -> io::Result<OwnedFd> {
    Ok(open(
        dir,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?)
}

/// The folder and the file name of a path.
fn split(path: &Path) -> io::Result<(&Path, &OsStr)> {
    match (path.parent(), path.file_name()) {
        (Some(dir), Some(name)) => Ok((dir, name)),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} has no folder or no name", path.display()),
        )),
    }
}

/// Opens a plain file for reading relative to its folder's handle: no symbolic link (last component), and
/// without waiting, so a pipe cannot hold the caller. Anything but a regular file within the size cap is
/// `InvalidData`.
fn open_regular(path: &Path) -> io::Result<File> {
    let (dir, name) = split(path)?;
    let dir_fd = open_dir_nofollow(dir)?;
    let fd = openat(
        &dir_fd,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let stat = fstat(&fd)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} is not a regular file", path.display()),
        ));
    }
    if u64::try_from(stat.st_size).map_or(true, |size| size > config::REQUEST_MAX_BYTES) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} is too large", path.display()),
        ));
    }
    Ok(File::from(fd))
}

impl Fs for RealFs {
    fn read_to_string(&self, path: &Path) -> io::Result<String> {
        let mut text = String::new();
        open_regular(path)?
            .take(config::REQUEST_MAX_BYTES)
            .read_to_string(&mut text)?;
        Ok(text)
    }

    fn check_private_dir(&self, path: &Path, uid: u32) -> io::Result<()> {
        let meta = fs::symlink_metadata(path)?;
        if meta.file_type().is_symlink() {
            return Err(io::Error::other("it is a symbolic link"));
        }
        if !meta.is_dir() {
            return Err(io::Error::other("it is not a folder"));
        }
        if meta.uid() != uid {
            return Err(io::Error::other(format!(
                "it belongs to another user (id {})",
                meta.uid()
            )));
        }
        Ok(())
    }

    fn write(&self, path: &Path, data: &[u8]) -> io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(config::FILE_MODE)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)?;
        file.write_all(data)
    }

    fn append(&self, path: &Path, data: &[u8]) -> io::Result<()> {
        let mut file = OpenOptions::new()
            .append(true)
            .create(true)
            .mode(config::FILE_MODE)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)?;
        file.write_all(data)
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        let (dir, name) = split(path)?;
        let dir_fd = open_dir_nofollow(dir)?;
        Ok(unlinkat(&dir_fd, name, AtFlags::empty())?)
    }

    fn list(&self, dir: &Path) -> io::Result<Vec<String>> {
        let dir_fd = match open_dir_nofollow(dir) {
            Ok(fd) => fd,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        let mut names = Vec::new();
        for entry in Dir::read_from(&dir_fd)? {
            let entry = entry?;
            if let Ok(name) = entry.file_name().to_str() {
                if !name.starts_with('.') {
                    names.push(name.to_string());
                }
            }
        }
        names.sort();
        Ok(names)
    }

    fn exists(&self, path: &Path) -> bool {
        path.exists()
    }

    fn is_mount(&self, path: &Path) -> bool {
        let Ok(own) = fs::symlink_metadata(path) else {
            return false;
        };
        if own.file_type().is_symlink() {
            return false;
        }
        match path.parent().map(fs::metadata) {
            Some(Ok(parent)) => own.dev() != parent.dev() || own.ino() == parent.ino(),
            _ => false,
        }
    }

    fn chown(&self, path: &Path, uid: Option<u32>, gid: Option<u32>) -> io::Result<()> {
        chownat(
            CWD,
            path,
            uid.map(Uid::from_raw),
            gid.map(Gid::from_raw),
            AtFlags::SYMLINK_NOFOLLOW,
        )?;
        Ok(())
    }

    fn probe_open(&self, path: &Path) -> io::Result<()> {
        File::open(path).map(drop)
    }
}

pub struct RealClock {
    start: Instant,
}

impl RealClock {
    pub fn new() -> Self {
        RealClock {
            start: Instant::now(),
        }
    }
}

impl Default for RealClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for RealClock {
    fn now(&self) -> Duration {
        self.start.elapsed()
    }

    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }

    /// Asks `date` (no time-zone code of our own); the log still gets a line if it cannot.
    fn timestamp(&self) -> String {
        let cmd = Cmd::new(&[config::DATE, "+%F %T"]).check(false);
        match SystemRunner.run(cmd) {
            Ok(out) if out.code == 0 && !out.stdout.trim().is_empty() => {
                out.stdout.trim().to_string()
            }
            _ => "unknown-time".to_string(),
        }
    }
}

pub struct RealConsole;

impl Console for RealConsole {
    fn say(&self, msg: &str) {
        self.line(&format!("{}{msg}", config::SAY_PREFIX));
    }

    fn line(&self, text: &str) {
        let mut out = io::stdout().lock();
        let _ = writeln!(out, "{text}");
        let _ = out.flush();
    }

    fn raw(&self, text: &str) {
        let mut out = io::stdout().lock();
        let _ = write!(out, "{text}");
        let _ = out.flush();
    }

    fn stdout_is_tty(&self) -> bool {
        io::stdout().is_terminal()
    }

    fn stdin_is_tty(&self) -> bool {
        io::stdin().is_terminal()
    }

    fn prompt(&self, question: &str) -> String {
        self.raw(question);
        let mut answer = String::new();
        let _ = io::stdin().lock().read_line(&mut answer);
        answer
    }

    fn error_line(&self, text: &str) {
        let _ = writeln!(io::stderr().lock(), "{text}");
    }

    fn ignore_interrupt(&self) {
        // SAFETY: `signal` with SIG_IGN installs no handler code; it only changes the process's SIGINT
        // disposition, and SIGINT is a valid signal number.
        unsafe {
            libc::signal(libc::SIGINT, libc::SIG_IGN);
        }
    }
}

pub struct RealInteractive;

impl Interactive for RealInteractive {
    fn run(&self, argv: &[String], out: Out) -> io::Result<i32> {
        let (program, args) = argv
            .split_first()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no command to run"))?;
        let mut command = Command::new(program);
        command
            .args(args)
            .env_clear()
            .env("PATH", config::INTERACTIVE_PATH);
        for key in ["TERM", "LANG"] {
            if let Ok(value) = std::env::var(key) {
                command.env(key, value);
            }
        }
        command.stdout(match out {
            Out::Inherit => Stdio::inherit(),
            Out::Null => Stdio::null(),
        });
        let status = command.status()?;
        Ok(status
            .code()
            .or_else(|| status.signal().map(|s| -s))
            .unwrap_or(-1))
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::CString;
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;

    use super::*;

    /// A fresh folder under the system temp folder, named for the test.
    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cv-mac-real-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("test folder");
        dir
    }

    mod read_to_string {
        use super::*;

        #[test]
        fn reads_a_plain_file_and_refuses_link_pipe_and_folder_without_waiting() {
            // Arrange
            let dir = folder("read");
            fs::write(dir.join("a.json"), "{}").expect("file");
            symlink(dir.join("a.json"), dir.join("link.json")).expect("link");
            let fifo =
                CString::new(dir.join("pipe.json").to_string_lossy().as_bytes()).expect("name");
            // SAFETY: `fifo` is a valid NUL-terminated path.
            assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
            fs::create_dir(dir.join("dir.json")).expect("folder");
            // Act
            let plain = RealFs.read_to_string(&dir.join("a.json"));
            let results: Vec<_> = ["link.json", "pipe.json", "dir.json"]
                .iter()
                .map(|n| RealFs.read_to_string(&dir.join(n)))
                .collect();
            // Assert
            assert_eq!(plain.ok().as_deref(), Some("{}"));
            assert!(results.iter().all(Result::is_err));
        }

        #[test]
        fn a_file_over_the_cap_is_invalid_data() {
            // Arrange
            let dir = folder("big");
            let file = File::create(dir.join("big.json")).expect("file");
            file.set_len(config::REQUEST_MAX_BYTES + 1).expect("size");
            // Act
            let r = RealFs.read_to_string(&dir.join("big.json"));
            // Assert
            assert!(matches!(r, Err(e) if e.kind() == io::ErrorKind::InvalidData));
        }

        #[test]
        fn a_folder_that_is_a_link_is_refused() {
            // Arrange
            let dir = folder("linkdir");
            let real = dir.join("real");
            fs::create_dir(&real).expect("folder");
            fs::write(real.join("a.json"), "{}").expect("file");
            symlink(&real, dir.join("via")).expect("link");
            // Act / Assert
            assert!(RealFs
                .read_to_string(&dir.join("via").join("a.json"))
                .is_err());
            assert!(RealFs.list(&dir.join("via")).is_err());
        }
    }

    mod remove_file {
        use super::*;

        #[test]
        fn removes_a_link_itself_never_its_target_and_not_through_a_linked_folder() {
            // Arrange
            let dir = folder("rm");
            let real = dir.join("real");
            fs::create_dir(&real).expect("folder");
            fs::write(real.join("keep"), "x").expect("file");
            symlink(real.join("keep"), dir.join("l")).expect("link");
            symlink(&real, dir.join("via")).expect("link");
            // Act
            let own = RealFs.remove_file(&dir.join("l"));
            let through = RealFs.remove_file(&dir.join("via").join("keep"));
            // Assert
            assert!(own.is_ok() && !dir.join("l").exists());
            assert!(through.is_err() && real.join("keep").exists());
        }
    }

    mod check_private_dir {
        use super::*;

        #[test]
        fn accepts_own_folder_and_refuses_link_file_and_other_owner() {
            // Arrange
            let dir = folder("priv");
            let uid = fs::metadata(&dir).expect("meta").uid();
            fs::write(dir.join("f"), "").expect("file");
            symlink(&dir, dir.join("l")).expect("link");
            // Act / Assert
            assert!(RealFs.check_private_dir(&dir, uid).is_ok());
            let link = RealFs.check_private_dir(&dir.join("l"), uid).err();
            assert!(link.is_some_and(|e| e.to_string().contains("symbolic link")));
            assert!(RealFs.check_private_dir(&dir.join("f"), uid).is_err());
            let other = RealFs.check_private_dir(&dir, uid + 1).err();
            assert!(other.is_some_and(|e| e.to_string().contains("another user")));
        }
    }
}
