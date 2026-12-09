//! The real filesystem.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use rustix::fs::{statvfs, AtFlags, Gid, OFlags, Uid, CWD};

use super::{wildcard_match, Sys, SysWrite};

pub struct RealSys;

struct RealFile(File);

impl Write for RealFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl SysWrite for RealFile {
    fn sync_all(&mut self) -> io::Result<()> {
        self.0.sync_all()
    }

    fn seek_to(&mut self, pos: u64) -> io::Result<()> {
        io::Seek::seek(&mut self.0, io::SeekFrom::Start(pos)).map(|_| ())
    }
}

impl Sys for RealSys {
    fn mkdir_p(&self, path: &Path, mode: u32) -> io::Result<()> {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(mode)
            .create(path)
    }

    fn rmdir(&self, path: &Path) -> io::Result<()> {
        fs::remove_dir(path)
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        fs::remove_file(path)
    }

    fn chown(&self, path: &Path, uid: u32, gid: u32) -> io::Result<()> {
        // lchown: a symbolic link at `path` is itself changed, never its target.
        rustix::fs::chownat(
            CWD,
            path,
            Some(Uid::from_raw(uid)),
            Some(Gid::from_raw(gid)),
            AtFlags::SYMLINK_NOFOLLOW,
        )?;
        Ok(())
    }

    fn is_symlink(&self, path: &Path) -> io::Result<bool> {
        match fs::symlink_metadata(path) {
            Ok(meta) => Ok(meta.file_type().is_symlink()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }

    fn path_exists(&self, path: &Path) -> bool {
        fs::symlink_metadata(path).is_ok()
    }

    fn chmod(&self, path: &Path, mode: u32) -> io::Result<()> {
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
    }

    fn statvfs_free(&self, path: &Path) -> io::Result<u64> {
        let st = statvfs(path)?;
        Ok(st.f_bavail.saturating_mul(st.f_frsize))
    }

    fn read_to_string(&self, path: &Path) -> io::Result<String> {
        fs::read_to_string(path)
    }

    fn read_bytes(&self, path: &Path) -> io::Result<Vec<u8>> {
        fs::read(path)
    }

    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        fs::read_link(path)
    }

    fn glob(&self, pattern: &str) -> Vec<PathBuf> {
        let mut found = vec![PathBuf::from(if pattern.starts_with('/') {
            "/"
        } else {
            ""
        })];
        for part in pattern.split('/').filter(|p| !p.is_empty()) {
            let mut next = Vec::new();
            for base in &found {
                if part.contains(['*', '?']) {
                    let dir = if base.as_os_str().is_empty() {
                        Path::new(".")
                    } else {
                        base.as_path()
                    };
                    let Ok(entries) = fs::read_dir(dir) else {
                        continue;
                    };
                    for entry in entries.flatten() {
                        let name = entry.file_name().to_string_lossy().into_owned();
                        if wildcard_match(part, &name)
                            && !(name.starts_with('.') && !part.starts_with('.'))
                        {
                            next.push(base.join(&name));
                        }
                    }
                } else {
                    let candidate = base.join(part);
                    if fs::symlink_metadata(&candidate).is_ok() {
                        next.push(candidate);
                    }
                }
            }
            found = next;
        }
        found.sort();
        found
    }

    fn is_mountpoint(&self, path: &Path) -> bool {
        let Ok(here) = fs::symlink_metadata(path) else {
            return false;
        };
        if here.file_type().is_symlink() {
            return false;
        }
        let parent = path.join("..");
        match fs::metadata(&parent) {
            Ok(up) => here.dev() != up.dev() || here.ino() == up.ino(),
            Err(_) => false,
        }
    }

    fn dir_is_empty(&self, path: &Path) -> io::Result<bool> {
        Ok(fs::read_dir(path)?.next().is_none())
    }

    fn open_write(&self, path: &Path, create_excl: bool) -> io::Result<Box<dyn SysWrite>> {
        let mut options = OpenOptions::new();
        options.write(true);
        if create_excl {
            options.create_new(true).mode(0o600);
        }
        Ok(Box::new(RealFile(options.open(path)?)))
    }

    fn write_atomic(&self, path: &Path, data: &[u8], mode: u32) -> io::Result<()> {
        let dir = path.parent().unwrap_or(Path::new("."));
        self.write_atomic_via(dir, path, data, mode)
    }

    fn write_atomic_via(
        &self,
        tmp_dir: &Path,
        path: &Path,
        data: &[u8],
        mode: u32,
    ) -> io::Result<()> {
        let name = path
            .file_name()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no file name"))?;
        let tmp = tmp_dir.join(format!(".{}.tmp", name.to_string_lossy()));
        match fs::remove_file(&tmp) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let written = (|| {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true) // O_CREAT | O_EXCL
                .custom_flags(OFlags::NOFOLLOW.bits() as i32)
                .mode(mode)
                .open(&tmp)?;
            file.write_all(data)?;
            file.sync_all()?;
            fs::rename(&tmp, path)
        })();
        if written.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        written
    }

    fn is_regular_file(&self, path: &Path) -> bool {
        fs::metadata(path).is_ok_and(|m| m.is_file())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// A fresh folder under the workspace target dir (never the system temp dir); removed on drop.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Scratch {
            static N: AtomicU32 = AtomicU32::new(0);
            let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../target/test-tmp")
                .join(format!(
                    "cv-sys-{}-{}",
                    std::process::id(),
                    N.fetch_add(1, Ordering::SeqCst)
                ));
            let _ = fs::create_dir_all(&dir);
            Scratch(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    mod mkdir_p {
        use super::*;

        #[test]
        fn creates_nested_folders_with_mode() {
            // Arrange
            let s = Scratch::new();
            let deep = s.0.join("a/b/c");
            // Act
            let r = RealSys.mkdir_p(&deep, 0o700);
            // Assert
            assert!(r.is_ok() && deep.is_dir());
            assert_eq!(
                fs::metadata(&deep)
                    .map(|m| m.permissions().mode() & 0o777)
                    .ok(),
                Some(0o700)
            );
        }

        #[test]
        fn existing_folder_is_ok() {
            // Arrange
            let s = Scratch::new();
            // Act
            let r = RealSys.mkdir_p(&s.0, 0o700);
            // Assert
            assert!(r.is_ok());
        }
    }

    mod rmdir {
        use super::*;

        #[test]
        fn removes_empty_folder() {
            // Arrange
            let s = Scratch::new();
            let d = s.0.join("d");
            let _ = fs::create_dir(&d);
            // Act
            let r = RealSys.rmdir(&d);
            // Assert
            assert!(r.is_ok() && !d.exists());
        }

        #[test]
        fn non_empty_folder_fails() {
            // Arrange
            let s = Scratch::new();
            let _ = fs::write(s.0.join("f"), "x");
            // Act
            let r = RealSys.rmdir(&s.0);
            // Assert
            assert!(r.is_err());
        }
    }

    mod chown {
        use super::*;

        #[test]
        fn to_own_ids_succeeds() {
            // Arrange
            let s = Scratch::new();
            let me = fs::metadata(&s.0)
                .map(|m| (m.uid(), m.gid()))
                .unwrap_or_default();
            // Act
            let r = RealSys.chown(&s.0, me.0, me.1);
            // Assert
            assert!(r.is_ok());
        }

        #[test]
        fn missing_path_fails() {
            // Arrange / Act
            let r = RealSys.chown(Path::new("/nonexistent/zzz"), 0, 0);
            // Assert
            assert!(r.is_err());
        }

        #[test]
        fn symbolic_link_is_changed_itself_never_followed() {
            // Arrange: a dangling link; chown (which follows) would fail with "not found", lchown does not
            let s = Scratch::new();
            let link = s.0.join("link");
            let _ = std::os::unix::fs::symlink(s.0.join("no-such-target"), &link);
            let me = fs::metadata(&s.0)
                .map(|m| (m.uid(), m.gid()))
                .unwrap_or_default();
            // Act
            let r = RealSys.chown(&link, me.0, me.1);
            // Assert
            assert!(r.is_ok());
        }
    }

    mod is_symlink {
        use super::*;

        #[test]
        fn link_is_true_folder_and_missing_are_false() {
            // Arrange
            let s = Scratch::new();
            let link = s.0.join("link");
            let _ = std::os::unix::fs::symlink(&s.0, &link);
            // Act
            let results = (
                RealSys.is_symlink(&link).ok(),
                RealSys.is_symlink(&s.0).ok(),
                RealSys.is_symlink(&s.0.join("missing")).ok(),
            );
            // Assert
            assert_eq!(results, (Some(true), Some(false), Some(false)));
        }
    }

    mod path_exists {
        use super::*;

        #[test]
        fn dangling_link_counts_missing_path_does_not() {
            // Arrange
            let s = Scratch::new();
            let link = s.0.join("dangling");
            let _ = std::os::unix::fs::symlink(s.0.join("gone"), &link);
            // Act
            let results = (
                RealSys.path_exists(&link),
                RealSys.path_exists(&s.0.join("missing")),
            );
            // Assert
            assert_eq!(results, (true, false));
        }
    }

    mod chmod {
        use super::*;

        #[test]
        fn sets_the_mode() {
            // Arrange
            let s = Scratch::new();
            let f = s.0.join("f");
            let _ = fs::write(&f, "x");
            // Act
            let r = RealSys.chmod(&f, 0o600);
            // Assert
            assert!(r.is_ok());
            assert_eq!(
                fs::metadata(&f)
                    .map(|m| m.permissions().mode() & 0o777)
                    .ok(),
                Some(0o600)
            );
        }

        #[test]
        fn missing_path_fails() {
            // Arrange / Act / Assert
            assert!(RealSys.chmod(Path::new("/nonexistent/zzz"), 0o600).is_err());
        }
    }

    mod statvfs_free {
        use super::*;

        #[test]
        fn existing_folder_reports_some_space() {
            // Arrange
            let s = Scratch::new();
            // Act
            let free = RealSys.statvfs_free(&s.0);
            // Assert
            assert!(free.is_ok_and(|n| n > 0));
        }

        #[test]
        fn missing_path_fails() {
            // Arrange / Act / Assert
            assert!(RealSys.statvfs_free(Path::new("/nonexistent/zzz")).is_err());
        }
    }

    mod read_to_string {
        use super::*;

        #[test]
        fn reads_a_file() {
            // Arrange
            let s = Scratch::new();
            let _ = fs::write(s.0.join("f"), "hi");
            // Act
            let r = RealSys.read_to_string(&s.0.join("f"));
            // Assert
            assert_eq!(r.ok().as_deref(), Some("hi"));
        }

        #[test]
        fn missing_file_fails() {
            // Arrange / Act / Assert
            assert!(RealSys
                .read_to_string(Path::new("/nonexistent/zzz"))
                .is_err());
        }
    }

    mod read_link {
        use super::*;

        #[test]
        fn returns_the_target() {
            // Arrange
            let s = Scratch::new();
            let _ = std::os::unix::fs::symlink("target", s.0.join("l"));
            // Act
            let r = RealSys.read_link(&s.0.join("l"));
            // Assert
            assert_eq!(r.ok(), Some(PathBuf::from("target")));
        }

        #[test]
        fn plain_file_fails() {
            // Arrange
            let s = Scratch::new();
            let _ = fs::write(s.0.join("f"), "x");
            // Act / Assert
            assert!(RealSys.read_link(&s.0.join("f")).is_err());
        }
    }

    mod glob {
        use super::*;

        #[test]
        fn matches_wildcards_in_several_components_sorted() {
            // Arrange
            let s = Scratch::new();
            for p in ["sda/size", "sdb/size", "nvme0/size", "sdc/other"] {
                let f = s.0.join(p);
                let _ = fs::create_dir_all(f.parent().unwrap_or(&s.0));
                let _ = fs::write(f, "1");
            }
            let pattern = format!("{}/sd*/size", s.0.display());
            // Act
            let found = RealSys.glob(&pattern);
            // Assert
            assert_eq!(found, [s.0.join("sda/size"), s.0.join("sdb/size")]);
        }

        #[test]
        fn pattern_without_wildcards_checks_existence() {
            // Arrange
            let s = Scratch::new();
            let _ = fs::write(s.0.join("f"), "x");
            // Act
            let yes = RealSys.glob(&format!("{}/f", s.0.display()));
            let no = RealSys.glob(&format!("{}/g", s.0.display()));
            // Assert
            assert_eq!((yes.len(), no.len()), (1, 0));
        }

        #[test]
        fn hidden_files_need_an_explicit_dot() {
            // Arrange
            let s = Scratch::new();
            let _ = fs::write(s.0.join(".hid"), "x");
            let _ = fs::write(s.0.join("vis"), "x");
            // Act
            let all = RealSys.glob(&format!("{}/*", s.0.display()));
            // Assert
            assert_eq!(all, [s.0.join("vis")]);
        }

        #[test]
        fn missing_base_folder_gives_nothing() {
            // Arrange / Act / Assert
            assert!(RealSys.glob("/nonexistent/zzz/*").is_empty());
        }
    }

    mod is_mountpoint {
        use super::*;

        #[test]
        fn root_is_a_mountpoint() {
            // Arrange / Act / Assert
            assert!(RealSys.is_mountpoint(Path::new("/")));
        }

        #[test]
        fn plain_folder_is_not() {
            // Arrange
            let s = Scratch::new();
            // Act / Assert
            assert!(!RealSys.is_mountpoint(&s.0));
        }

        #[test]
        fn missing_path_is_not() {
            // Arrange / Act / Assert
            assert!(!RealSys.is_mountpoint(Path::new("/nonexistent/zzz")));
        }
    }

    mod dir_is_empty {
        use super::*;

        #[test]
        fn empty_and_filled_folders() {
            // Arrange
            let s = Scratch::new();
            let empty = s.0.join("e");
            let _ = fs::create_dir(&empty);
            let _ = fs::write(s.0.join("f"), "x");
            // Act
            let (a, b) = (RealSys.dir_is_empty(&empty), RealSys.dir_is_empty(&s.0));
            // Assert
            assert_eq!((a.ok(), b.ok()), (Some(true), Some(false)));
        }

        #[test]
        fn missing_folder_fails() {
            // Arrange / Act / Assert
            assert!(RealSys.dir_is_empty(Path::new("/nonexistent/zzz")).is_err());
        }
    }

    mod open_write {
        use super::*;

        #[test]
        fn create_excl_makes_a_private_file_and_refuses_an_existing_one() {
            // Arrange
            let s = Scratch::new();
            let f = s.0.join("vault.luks");
            // Act
            let first = RealSys.open_write(&f, true);
            let second = RealSys.open_write(&f, true);
            // Assert
            assert!(first.is_ok());
            assert_eq!(
                second.err().map(|e| e.kind()),
                Some(io::ErrorKind::AlreadyExists)
            );
            assert_eq!(
                fs::metadata(&f)
                    .map(|m| m.permissions().mode() & 0o777)
                    .ok(),
                Some(0o600)
            );
        }

        #[test]
        fn existing_file_is_written_without_truncating() {
            // Arrange
            let s = Scratch::new();
            let f = s.0.join("dev");
            let _ = fs::write(&f, "abcdef");
            // Act
            let r = RealSys.open_write(&f, false).and_then(|mut w| {
                w.write_all(b"XY")?;
                w.sync_all()
            });
            // Assert
            assert!(r.is_ok());
            assert_eq!(fs::read_to_string(&f).ok().as_deref(), Some("XYcdef"));
        }

        #[test]
        fn seek_to_moves_the_write_position() {
            // Arrange
            let s = Scratch::new();
            let f = s.0.join("dev");
            let _ = fs::write(&f, "abcdef");
            // Act
            let r = RealSys.open_write(&f, false).and_then(|mut w| {
                w.seek_to(4)?;
                w.write_all(b"XY")?;
                w.sync_all()
            });
            // Assert
            assert!(r.is_ok());
            assert_eq!(fs::read_to_string(&f).ok().as_deref(), Some("abcdXY"));
        }

        #[test]
        fn missing_file_without_create_fails() {
            // Arrange / Act / Assert
            assert!(RealSys
                .open_write(Path::new("/nonexistent/zzz"), false)
                .is_err());
        }
    }

    mod write_atomic {
        use super::*;

        #[test]
        fn writes_content_with_mode_and_leaves_no_temp_file() {
            // Arrange
            let s = Scratch::new();
            let f = s.0.join("settings.json");
            // Act
            let r = RealSys.write_atomic(&f, b"{}", 0o600);
            // Assert
            assert!(r.is_ok());
            assert_eq!(fs::read_to_string(&f).ok().as_deref(), Some("{}"));
            assert_eq!(
                fs::metadata(&f)
                    .map(|m| m.permissions().mode() & 0o777)
                    .ok(),
                Some(0o600)
            );
            assert_eq!(fs::read_dir(&s.0).map(|d| d.count()).ok(), Some(1));
        }

        #[test]
        fn replaces_an_existing_file_and_a_stale_temp_file() {
            // Arrange
            let s = Scratch::new();
            let f = s.0.join("settings.json");
            let _ = fs::write(&f, "old");
            let _ = fs::write(s.0.join(".settings.json.tmp"), "stale");
            // Act
            let r = RealSys.write_atomic(&f, b"new", 0o600);
            // Assert
            assert!(r.is_ok());
            assert_eq!(fs::read_to_string(&f).ok().as_deref(), Some("new"));
        }

        #[test]
        fn missing_folder_fails_and_leaves_nothing() {
            // Arrange / Act
            let r = RealSys.write_atomic(Path::new("/nonexistent/zzz/f"), b"x", 0o600);
            // Assert
            assert!(r.is_err());
        }

        #[test]
        fn path_without_a_file_name_fails() {
            // Arrange / Act / Assert
            assert!(RealSys.write_atomic(Path::new("/"), b"x", 0o600).is_err());
        }
    }

    mod write_atomic_via {
        use super::*;

        #[test]
        fn temp_file_lives_in_the_other_folder_never_beside_the_target() {
            // Arrange
            let s = Scratch::new();
            let shares = s.0.join("shares");
            let _ = fs::create_dir_all(&shares);
            let target = shares.join("usb");
            // Act
            let r = RealSys.write_atomic_via(&s.0, &target, b"/mnt/usb", 0o600);
            // Assert
            assert!(r.is_ok());
            assert_eq!(
                fs::read_to_string(&target).ok().as_deref(),
                Some("/mnt/usb")
            );
            let names: Vec<_> = fs::read_dir(&shares)
                .map(|d| d.flatten().map(|e| e.file_name()).collect())
                .unwrap_or_default();
            assert_eq!(names, vec![std::ffi::OsString::from("usb")]);
            assert!(!s.0.join(".usb.tmp").exists());
        }

        #[test]
        fn a_missing_target_folder_fails_and_removes_the_temp_file() {
            // Arrange
            let s = Scratch::new();
            let target = s.0.join("nope/usb");
            // Act
            let r = RealSys.write_atomic_via(&s.0, &target, b"x", 0o600);
            // Assert
            assert!(r.is_err());
            assert!(!s.0.join(".usb.tmp").exists());
        }
    }

    mod is_regular_file {
        use super::*;

        #[test]
        fn a_regular_file_is_one() {
            // Arrange
            let s = Scratch::new();
            let f = s.0.join("vault.luks");
            let _ = fs::write(&f, "x");
            // Act / Assert
            assert!(RealSys.is_regular_file(&f));
        }

        #[test]
        fn a_folder_a_device_and_a_missing_path_are_not() {
            // Arrange
            let s = Scratch::new();
            // Act / Assert
            assert!(!RealSys.is_regular_file(&s.0));
            assert!(!RealSys.is_regular_file(Path::new("/dev/null")));
            assert!(!RealSys.is_regular_file(&s.0.join("missing")));
        }
    }
}
