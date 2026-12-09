//! An in-memory filesystem for tests: scripted contents, recorded changes, injectable failures.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use super::{wildcard_match, Sys, SysWrite};

/// A change a test can assert on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SysOp {
    Mkdir(PathBuf, u32),
    Rmdir(PathBuf),
    Remove(PathBuf),
    Chown(PathBuf, u32, u32),
    Chmod(PathBuf, u32),
    Create(PathBuf),
    WriteAtomic(PathBuf, u32),
}

#[derive(Default)]
struct State {
    files: BTreeMap<PathBuf, String>,
    /// Binary files (`read_bytes` answers from here first, then from `files`).
    blobs: BTreeMap<PathBuf, Vec<u8>>,
    dirs: BTreeSet<PathBuf>,
    links: BTreeMap<PathBuf, PathBuf>,
    mounts: BTreeSet<PathBuf>,
    free: BTreeMap<PathBuf, u64>,
    written: BTreeMap<PathBuf, Vec<u8>>,
    ops: Vec<SysOp>,
    seeks: Vec<(PathBuf, u64)>,
    fail: BTreeMap<&'static str, io::ErrorKind>,
    /// Bytes `open_write` files accept in total before they fail with "no space left".
    capacity: Option<usize>,
    used: usize,
}

#[derive(Default, Clone)]
pub struct FakeSys {
    state: Arc<Mutex<State>>,
}

fn locked(s: &Arc<Mutex<State>>) -> MutexGuard<'_, State> {
    s.lock().unwrap_or_else(|e| e.into_inner())
}

impl FakeSys {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_file(self, path: &str, content: &str) -> Self {
        locked(&self.state)
            .files
            .insert(path.into(), content.to_string());
        self
    }

    pub fn with_bytes(self, path: &str, content: &[u8]) -> Self {
        locked(&self.state)
            .blobs
            .insert(path.into(), content.to_vec());
        self
    }

    pub fn with_dir(self, path: &str) -> Self {
        locked(&self.state).dirs.insert(path.into());
        self
    }

    pub fn with_link(self, path: &str, target: &str) -> Self {
        locked(&self.state).links.insert(path.into(), target.into());
        self
    }

    pub fn with_mountpoint(self, path: &str) -> Self {
        locked(&self.state).mounts.insert(path.into());
        self
    }

    pub fn with_free(self, path: &str, bytes: u64) -> Self {
        locked(&self.state).free.insert(path.into(), bytes);
        self
    }

    /// Makes writes fail once this many bytes have been written in total (disk full).
    pub fn with_capacity(self, bytes: usize) -> Self {
        locked(&self.state).capacity = Some(bytes);
        self
    }

    /// Makes the named method (`"mkdir_p"`, `"chown"`, `"write_atomic"`, ...) fail with this kind of error.
    pub fn failing(self, method: &'static str, kind: io::ErrorKind) -> Self {
        locked(&self.state).fail.insert(method, kind);
        self
    }

    pub fn ops(&self) -> Vec<SysOp> {
        locked(&self.state).ops.clone()
    }

    /// Everything written through `open_write` or `write_atomic` to `path`.
    pub fn written(&self, path: &str) -> Option<Vec<u8>> {
        locked(&self.state).written.get(Path::new(path)).cloned()
    }

    /// Every `seek_to` made on `open_write` files, in order.
    pub fn seeks(&self) -> Vec<(PathBuf, u64)> {
        locked(&self.state).seeks.clone()
    }

    pub fn exists(&self, path: &str) -> bool {
        let s = locked(&self.state);
        let p = Path::new(path);
        s.files.contains_key(p)
            || s.dirs.contains(p)
            || s.links.contains_key(p)
            || s.blobs.contains_key(p)
            || s.written.contains_key(p)
    }
}

fn check_fail(s: &State, method: &'static str) -> io::Result<()> {
    match s.fail.get(method) {
        Some(kind) => Err(io::Error::new(*kind, format!("{method} failed (scripted)"))),
        None => Ok(()),
    }
}

fn not_found(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        format!("{}: not found", path.display()),
    )
}

struct FakeFile {
    state: Arc<Mutex<State>>,
    path: PathBuf,
}

impl Write for FakeFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut s = locked(&self.state);
        if let Some(cap) = s.capacity {
            if s.used >= cap {
                return Err(io::Error::new(
                    io::ErrorKind::StorageFull,
                    "no space left on device",
                ));
            }
        }
        let room = s
            .capacity
            .map_or(buf.len(), |cap| (cap - s.used).min(buf.len()));
        s.used += room;
        let path = self.path.clone();
        s.written
            .entry(path)
            .or_default()
            .extend_from_slice(&buf[..room]);
        Ok(room)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl SysWrite for FakeFile {
    fn sync_all(&mut self) -> io::Result<()> {
        check_fail(&locked(&self.state), "sync_all")
    }

    fn seek_to(&mut self, pos: u64) -> io::Result<()> {
        let mut s = locked(&self.state);
        check_fail(&s, "seek_to")?;
        let path = self.path.clone();
        s.seeks.push((path, pos));
        Ok(())
    }
}

impl Sys for FakeSys {
    fn mkdir_p(&self, path: &Path, mode: u32) -> io::Result<()> {
        let mut s = locked(&self.state);
        check_fail(&s, "mkdir_p")?;
        s.dirs.insert(path.to_path_buf());
        s.ops.push(SysOp::Mkdir(path.to_path_buf(), mode));
        Ok(())
    }

    fn rmdir(&self, path: &Path) -> io::Result<()> {
        let mut s = locked(&self.state);
        check_fail(&s, "rmdir")?;
        if !s.dirs.remove(path) {
            return Err(not_found(path));
        }
        s.ops.push(SysOp::Rmdir(path.to_path_buf()));
        Ok(())
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        let mut s = locked(&self.state);
        check_fail(&s, "remove_file")?;
        let had = s.files.remove(path).is_some()
            | s.blobs.remove(path).is_some()
            | s.written.remove(path).is_some()
            | s.links.remove(path).is_some();
        if !had {
            return Err(not_found(path));
        }
        s.ops.push(SysOp::Remove(path.to_path_buf()));
        Ok(())
    }

    fn chown(&self, path: &Path, uid: u32, gid: u32) -> io::Result<()> {
        let mut s = locked(&self.state);
        check_fail(&s, "chown")?;
        s.ops.push(SysOp::Chown(path.to_path_buf(), uid, gid));
        Ok(())
    }

    fn is_symlink(&self, path: &Path) -> io::Result<bool> {
        let s = locked(&self.state);
        check_fail(&s, "is_symlink")?;
        Ok(s.links.contains_key(path))
    }

    fn path_exists(&self, path: &Path) -> bool {
        let s = locked(&self.state);
        s.files.contains_key(path)
            || s.dirs.contains(path)
            || s.links.contains_key(path)
            || s.blobs.contains_key(path)
            || s.written.contains_key(path)
    }

    fn chmod(&self, path: &Path, mode: u32) -> io::Result<()> {
        let mut s = locked(&self.state);
        check_fail(&s, "chmod")?;
        s.ops.push(SysOp::Chmod(path.to_path_buf(), mode));
        Ok(())
    }

    fn statvfs_free(&self, path: &Path) -> io::Result<u64> {
        let s = locked(&self.state);
        check_fail(&s, "statvfs_free")?;
        s.free.get(path).copied().ok_or_else(|| not_found(path))
    }

    fn read_to_string(&self, path: &Path) -> io::Result<String> {
        let s = locked(&self.state);
        check_fail(&s, "read_to_string")?;
        s.files.get(path).cloned().ok_or_else(|| not_found(path))
    }

    fn read_bytes(&self, path: &Path) -> io::Result<Vec<u8>> {
        let s = locked(&self.state);
        check_fail(&s, "read_bytes")?;
        if let Some(b) = s.blobs.get(path) {
            return Ok(b.clone());
        }
        s.files
            .get(path)
            .map(|t| t.as_bytes().to_vec())
            .ok_or_else(|| not_found(path))
    }

    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        let s = locked(&self.state);
        check_fail(&s, "read_link")?;
        s.links.get(path).cloned().ok_or_else(|| not_found(path))
    }

    fn glob(&self, pattern: &str) -> Vec<PathBuf> {
        let s = locked(&self.state);
        let parts: Vec<&str> = pattern.split('/').filter(|p| !p.is_empty()).collect();
        let known = s.files.keys().chain(s.dirs.iter()).chain(s.links.keys());
        let mut found: BTreeSet<PathBuf> = BTreeSet::new();
        for path in known {
            let comps: Vec<String> = path
                .components()
                .skip(1)
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect();
            if comps.len() >= parts.len() {
                let head = &comps[..parts.len()];
                if head.iter().zip(&parts).all(|(c, p)| wildcard_match(p, c)) {
                    let matched: PathBuf = std::iter::once("/".to_string())
                        .chain(head.iter().cloned())
                        .collect();
                    found.insert(matched);
                }
            }
        }
        found.into_iter().collect()
    }

    fn is_mountpoint(&self, path: &Path) -> bool {
        locked(&self.state).mounts.contains(path)
    }

    fn dir_is_empty(&self, path: &Path) -> io::Result<bool> {
        let s = locked(&self.state);
        check_fail(&s, "dir_is_empty")?;
        if !s.dirs.contains(path) {
            return Err(not_found(path));
        }
        let inside = |p: &PathBuf| p.parent() == Some(path);
        Ok(!(s.files.keys().any(inside)
            || s.dirs.iter().any(inside)
            || s.written.keys().any(inside)))
    }

    fn open_write(&self, path: &Path, create_excl: bool) -> io::Result<Box<dyn SysWrite>> {
        let mut s = locked(&self.state);
        check_fail(&s, "open_write")?;
        let exists = s.files.contains_key(path) || s.written.contains_key(path);
        if create_excl && exists {
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, "file exists"));
        }
        if !create_excl && !exists {
            return Err(not_found(path));
        }
        if create_excl {
            s.written.insert(path.to_path_buf(), Vec::new());
            s.ops.push(SysOp::Create(path.to_path_buf()));
        }
        Ok(Box::new(FakeFile {
            state: Arc::clone(&self.state),
            path: path.to_path_buf(),
        }))
    }

    fn write_atomic(&self, path: &Path, data: &[u8], mode: u32) -> io::Result<()> {
        let mut s = locked(&self.state);
        check_fail(&s, "write_atomic")?;
        s.files.insert(
            path.to_path_buf(),
            String::from_utf8_lossy(data).into_owned(),
        );
        s.written.insert(path.to_path_buf(), data.to_vec());
        s.ops.push(SysOp::WriteAtomic(path.to_path_buf(), mode));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    mod mkdir_p_and_rmdir {
        use super::*;

        #[test]
        fn mkdir_records_and_rmdir_removes() {
            // Arrange
            let sys = FakeSys::new();
            // Act
            let made = sys.mkdir_p(Path::new("/m/a"), 0o700);
            let gone = sys.rmdir(Path::new("/m/a"));
            let again = sys.rmdir(Path::new("/m/a"));
            // Assert
            assert!(made.is_ok() && gone.is_ok());
            assert_eq!(again.err().map(|e| e.kind()), Some(io::ErrorKind::NotFound));
            assert_eq!(
                sys.ops(),
                [
                    SysOp::Mkdir("/m/a".into(), 0o700),
                    SysOp::Rmdir("/m/a".into())
                ]
            );
        }

        #[test]
        fn scripted_failure_is_returned() {
            // Arrange
            let sys = FakeSys::new().failing("mkdir_p", io::ErrorKind::PermissionDenied);
            // Act
            let r = sys.mkdir_p(Path::new("/x"), 0o700);
            // Assert
            assert_eq!(
                r.err().map(|e| e.kind()),
                Some(io::ErrorKind::PermissionDenied)
            );
        }
    }

    mod chown_and_chmod {
        use super::*;

        #[test]
        fn both_are_recorded() {
            // Arrange
            let sys = FakeSys::new();
            // Act
            let _ = sys.chown(Path::new("/f"), 1000, 100);
            let _ = sys.chmod(Path::new("/f"), 0o600);
            // Assert
            assert_eq!(
                sys.ops(),
                [
                    SysOp::Chown("/f".into(), 1000, 100),
                    SysOp::Chmod("/f".into(), 0o600)
                ]
            );
        }

        #[test]
        fn scripted_failures_are_returned() {
            // Arrange
            let sys = FakeSys::new()
                .failing("chown", io::ErrorKind::Unsupported)
                .failing("chmod", io::ErrorKind::Unsupported);
            // Act / Assert
            assert!(
                sys.chown(Path::new("/f"), 1, 1).is_err()
                    && sys.chmod(Path::new("/f"), 0o600).is_err()
            );
        }
    }

    mod reads {
        use super::*;

        #[test]
        fn scripted_content_is_returned_and_missing_is_not_found() {
            // Arrange
            let sys = FakeSys::new()
                .with_file("/a", "x")
                .with_link("/l", "/t")
                .with_free("/m", 99);
            // Act / Assert
            assert_eq!(
                sys.read_to_string(Path::new("/a")).ok().as_deref(),
                Some("x")
            );
            assert_eq!(
                sys.read_link(Path::new("/l")).ok(),
                Some(PathBuf::from("/t"))
            );
            assert_eq!(sys.statvfs_free(Path::new("/m")).ok(), Some(99));
            assert!(sys.read_to_string(Path::new("/b")).is_err());
            assert!(sys.read_link(Path::new("/b")).is_err());
            assert!(sys.statvfs_free(Path::new("/b")).is_err());
        }

        #[test]
        fn scripted_failure_beats_content() {
            // Arrange
            let sys = FakeSys::new()
                .with_file("/a", "x")
                .failing("read_to_string", io::ErrorKind::Other)
                .failing("read_link", io::ErrorKind::Other)
                .failing("statvfs_free", io::ErrorKind::Other)
                .failing("dir_is_empty", io::ErrorKind::Other);
            // Act / Assert
            assert!(sys.read_to_string(Path::new("/a")).is_err());
            assert!(sys.read_link(Path::new("/a")).is_err());
            assert!(sys.statvfs_free(Path::new("/a")).is_err());
            assert!(sys.dir_is_empty(Path::new("/a")).is_err());
        }
    }

    mod glob {
        use super::*;

        #[test]
        fn matches_known_paths_by_component_sorted() {
            // Arrange
            let sys = FakeSys::new()
                .with_file("/sys/block/sdb/size", "1")
                .with_file("/sys/block/sda/size", "1")
                .with_file("/sys/block/nvme0/size", "1");
            // Act
            let found = sys.glob("/sys/block/sd*/size");
            // Assert
            assert_eq!(
                found,
                [
                    PathBuf::from("/sys/block/sda/size"),
                    PathBuf::from("/sys/block/sdb/size")
                ]
            );
        }

        #[test]
        fn no_match_is_empty() {
            // Arrange / Act / Assert
            assert!(FakeSys::new().with_file("/a", "x").glob("/b/*").is_empty());
        }
    }

    mod mountpoints_and_dirs {
        use super::*;

        #[test]
        fn mountpoint_is_known_only_when_scripted() {
            // Arrange
            let sys = FakeSys::new().with_mountpoint("/media/x");
            // Act / Assert
            assert!(
                sys.is_mountpoint(Path::new("/media/x"))
                    && !sys.is_mountpoint(Path::new("/media/y"))
            );
        }

        #[test]
        fn dir_is_empty_looks_at_direct_children() {
            // Arrange
            let sys = FakeSys::new()
                .with_dir("/full")
                .with_file("/full/f", "x")
                .with_dir("/empty");
            // Act
            let (full, empty, missing) = (
                sys.dir_is_empty(Path::new("/full")),
                sys.dir_is_empty(Path::new("/empty")),
                sys.dir_is_empty(Path::new("/none")),
            );
            // Assert
            assert_eq!(
                (full.ok(), empty.ok(), missing.is_err()),
                (Some(false), Some(true), true)
            );
        }
    }

    mod open_write {
        use super::*;

        #[test]
        fn create_excl_collects_writes_and_refuses_a_second_create() {
            // Arrange
            let sys = FakeSys::new();
            // Act
            let first = sys.open_write(Path::new("/v"), true).and_then(|mut w| {
                w.write_all(b"ab")?;
                w.write_all(b"cd")?;
                w.sync_all()
            });
            let second = sys.open_write(Path::new("/v"), true);
            // Assert
            assert!(first.is_ok());
            assert_eq!(
                second.err().map(|e| e.kind()),
                Some(io::ErrorKind::AlreadyExists)
            );
            assert_eq!(sys.written("/v"), Some(b"abcd".to_vec()));
            assert_eq!(sys.ops(), [SysOp::Create("/v".into())]);
        }

        #[test]
        fn seek_to_is_recorded_per_path() {
            // Arrange
            let sys = FakeSys::new().with_file("/dev/x", "");
            // Act
            let r = sys
                .open_write(Path::new("/dev/x"), false)
                .and_then(|mut w| w.seek_to(512));
            // Assert
            assert!(r.is_ok());
            assert_eq!(sys.seeks(), [("/dev/x".into(), 512)]);
        }

        #[test]
        fn existing_device_is_opened_without_create() {
            // Arrange
            let sys = FakeSys::new().with_file("/dev/x", "");
            // Act
            let ok = sys.open_write(Path::new("/dev/x"), false);
            let missing = sys.open_write(Path::new("/dev/none"), false);
            // Assert
            assert!(ok.is_ok() && missing.is_err());
        }

        #[test]
        fn disk_full_ends_in_storage_full() {
            // Arrange
            let sys = FakeSys::new().with_capacity(3);
            // Act
            let r = sys
                .open_write(Path::new("/v"), true)
                .and_then(|mut w| w.write_all(b"abcdef"));
            // Assert
            assert_eq!(r.err().map(|e| e.kind()), Some(io::ErrorKind::StorageFull));
            assert_eq!(sys.written("/v"), Some(b"abc".to_vec()));
        }

        #[test]
        fn scripted_open_and_sync_failures_are_returned() {
            // Arrange
            let a = FakeSys::new().failing("open_write", io::ErrorKind::PermissionDenied);
            let b = FakeSys::new().failing("sync_all", io::ErrorKind::Other);
            // Act
            let open = a.open_write(Path::new("/v"), true);
            let sync = b
                .open_write(Path::new("/v"), true)
                .and_then(|mut w| w.sync_all());
            // Assert
            assert!(open.is_err() && sync.is_err());
        }
    }

    mod write_atomic {
        use super::*;

        #[test]
        fn stores_text_and_records_mode() {
            // Arrange
            let sys = FakeSys::new();
            // Act
            let r = sys.write_atomic(Path::new("/s.json"), b"{}", 0o600);
            // Assert
            assert!(r.is_ok());
            assert_eq!(
                sys.read_to_string(Path::new("/s.json")).ok().as_deref(),
                Some("{}")
            );
            assert_eq!(sys.ops(), [SysOp::WriteAtomic("/s.json".into(), 0o600)]);
            assert!(sys.exists("/s.json"));
        }

        #[test]
        fn scripted_failure_leaves_nothing() {
            // Arrange
            let sys = FakeSys::new().failing("write_atomic", io::ErrorKind::StorageFull);
            // Act
            let r = sys.write_atomic(Path::new("/s.json"), b"{}", 0o600);
            // Assert
            assert!(r.is_err() && !sys.exists("/s.json"));
        }
    }
}
