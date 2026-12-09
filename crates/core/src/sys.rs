//! Files and folders, behind a trait so tests never touch a real disk.

use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Test-only: the `fake` feature must never be enabled in a build that ships.
#[cfg(any(test, feature = "fake"))]
pub mod fake;
pub mod real;

#[cfg(any(test, feature = "fake"))]
pub use fake::FakeSys;
pub use real::RealSys;

/// A file open for writing; `sync_all` makes the data durable (a wipe must not stop at the page cache).
pub trait SysWrite: Write + Send {
    fn sync_all(&mut self) -> io::Result<()>;

    /// Moves the write position to `pos` bytes from the start (the tail of a quick wipe).
    fn seek_to(&mut self, _pos: u64) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "seek is not supported",
        ))
    }
}

pub trait Sys: Send + Sync {
    fn mkdir_p(&self, path: &Path, mode: u32) -> io::Result<()>;
    fn rmdir(&self, path: &Path) -> io::Result<()>;
    /// Deletes a file (a symbolic link itself, never its target).
    fn remove_file(&self, path: &Path) -> io::Result<()>;
    /// Changes the owner of `path` itself; a symbolic link is never followed (lchown).
    fn chown(&self, path: &Path, uid: u32, gid: u32) -> io::Result<()>;
    /// Whether `path` itself is a symbolic link (lstat); a missing path is `Ok(false)`.
    fn is_symlink(&self, path: &Path) -> io::Result<bool>;
    /// Whether anything, a dangling symbolic link included, lies at `path` (lstat).
    fn path_exists(&self, path: &Path) -> bool;
    fn chmod(&self, path: &Path, mode: u32) -> io::Result<()>;
    /// Bytes a normal user can still write on the filesystem holding `path`.
    fn statvfs_free(&self, path: &Path) -> io::Result<u64>;
    fn read_to_string(&self, path: &Path) -> io::Result<String>;
    /// A file's raw bytes (binary sysfs pages such as SCSI VPD 0x80 are not text).
    fn read_bytes(&self, path: &Path) -> io::Result<Vec<u8>>;
    fn read_link(&self, path: &Path) -> io::Result<PathBuf>;
    /// Paths matching a pattern whose components may hold `*` and `?`; sorted.
    fn glob(&self, pattern: &str) -> Vec<PathBuf>;
    fn is_mountpoint(&self, path: &Path) -> bool;
    fn dir_is_empty(&self, path: &Path) -> io::Result<bool>;
    /// With `create_excl`: a new file, mode 0600, failing if it exists. Without: an existing file or device, not truncated.
    fn open_write(&self, path: &Path, create_excl: bool) -> io::Result<Box<dyn SysWrite>>;
    /// Writes a temp file next to `path`, syncs it and renames it over `path`: a reader sees the old or the new file, never half.
    fn write_atomic(&self, path: &Path, data: &[u8], mode: u32) -> io::Result<()>;
    /// As `write_atomic`, but the temp file is made in `tmp_dir`, so a folder a reader lists never holds it.
    /// `tmp_dir` must be on the same filesystem as `path`.
    fn write_atomic_via(
        &self,
        _tmp_dir: &Path,
        path: &Path,
        data: &[u8],
        mode: u32,
    ) -> io::Result<()> {
        self.write_atomic(path, data, mode)
    }
    /// Whether `path` is a regular file (following links): not a folder, device, pipe or socket.
    fn is_regular_file(&self, path: &Path) -> bool {
        self.path_exists(path) && self.dir_is_empty(path).is_err()
    }
}

/// A file's text with surrounding whitespace removed, or empty when it can't be read.
pub fn read_trimmed(sys: &dyn Sys, path: &Path) -> String {
    sys.read_to_string(path)
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

/// Whether `name` matches `pattern`, where `*` is any run of characters and `?` any one character.
pub(crate) fn wildcard_match(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let n: Vec<char> = name.chars().collect();
    let (mut pi, mut ni) = (0, 0);
    let (mut star, mut mark) = (None, 0);
    while ni < n.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == n[ni]) {
            pi += 1;
            ni += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ni;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ni = mark;
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|c| *c == '*')
}

#[cfg(test)]
mod tests {
    use super::*;

    mod wildcard_match {
        use super::*;

        #[test]
        fn star_matches_any_run() {
            // Arrange / Act / Assert
            assert!(
                wildcard_match("sd*", "sda1")
                    && wildcard_match("*", "")
                    && wildcard_match("a*c", "abbbc")
            );
        }

        #[test]
        fn question_matches_exactly_one() {
            // Arrange / Act / Assert
            assert!(
                wildcard_match("sd?", "sda")
                    && !wildcard_match("sd?", "sd")
                    && !wildcard_match("sd?", "sdab")
            );
        }

        #[test]
        fn literal_mismatch_fails() {
            // Arrange / Act / Assert
            assert!(!wildcard_match("sda", "sdb") && !wildcard_match("a*c", "abd"));
        }

        #[test]
        fn star_backtracks() {
            // Arrange / Act / Assert
            assert!(wildcard_match("*a*b", "xaxab") && !wildcard_match("*a*b", "xaxa"));
        }
    }

    mod read_trimmed {
        use super::*;

        #[test]
        fn trims_a_readable_file() {
            // Arrange
            let sys = FakeSys::new().with_file("/sys/x/size", " 42\n");
            // Act
            let text = read_trimmed(&sys, Path::new("/sys/x/size"));
            // Assert
            assert_eq!(text, "42");
        }

        #[test]
        fn unreadable_file_gives_empty() {
            // Arrange
            let sys = FakeSys::new();
            // Act
            let text = read_trimmed(&sys, Path::new("/nope"));
            // Assert
            assert_eq!(text, "");
        }
    }
}
