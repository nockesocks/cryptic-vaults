//! The user's settings file: `settings.json` in the data dir.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::config;
use crate::error::OpError;
use crate::sys::Sys;

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub theme: String,
    pub transparent: bool,
    pub mount_base: String,
    pub default_fs: String,
    pub show_loops: bool,
    pub rescan_seconds: u64,
    /// Keys this version does not know, kept so a save does not lose them.
    pub extra: Map<String, Value>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            theme: config::DEFAULT_THEME.to_string(),
            transparent: false,
            mount_base: config::DEFAULT_MOUNT_BASE.to_string(),
            default_fs: config::DEFAULT_FS.to_string(),
            show_loops: true,
            rescan_seconds: config::DEFAULT_RESCAN_SECONDS,
            extra: Map::new(),
        }
    }
}

pub fn settings_path(data_dir: &Path) -> PathBuf {
    data_dir.join(config::SETTINGS_FILE)
}

/// What the user typed for the rescan interval: empty or negative is 0 (rescan off), not a number is the
/// default, else the number.
pub fn parse_rescan_input(text: &str) -> u64 {
    let text = text.trim();
    if text.is_empty() {
        return 0;
    }
    if let Some(digits) = text.strip_prefix('-') {
        if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) {
            return 0;
        }
    }
    text.parse().unwrap_or(config::DEFAULT_RESCAN_SECONDS)
}

/// The folders from just below `home` down to `data_dir`, top first. A data dir outside `home` is alone in the list.
fn folders_below(home: &Path, data_dir: &Path) -> Vec<PathBuf> {
    let Ok(rest) = data_dir.strip_prefix(home) else {
        return vec![data_dir.to_path_buf()];
    };
    let mut folder = home.to_path_buf();
    rest.components()
        .map(|part| {
            folder.push(part);
            folder.clone()
        })
        .collect()
}

impl Settings {
    /// Reads the settings of `data_dir`. A missing or broken file, or a value of the wrong type, gives the default.
    pub fn load(sys: &dyn Sys, data_dir: &Path) -> Settings {
        match sys.read_to_string(&settings_path(data_dir)) {
            Ok(text) => Settings::from_json(&text),
            Err(_) => Settings::default(),
        }
    }

    pub fn from_json(text: &str) -> Settings {
        let mut settings = Settings::default();
        let Ok(Value::Object(map)) = serde_json::from_str::<Value>(text) else {
            return settings;
        };
        for (key, value) in map {
            match (key.as_str(), &value) {
                ("theme", Value::String(s)) => settings.theme = s.clone(),
                ("transparent", Value::Bool(b)) => settings.transparent = *b,
                ("mount_base", Value::String(s)) => settings.mount_base = s.clone(),
                ("default_fs", Value::String(s)) => settings.default_fs = s.clone(),
                ("show_loops", Value::Bool(b)) => settings.show_loops = *b,
                ("rescan_seconds", Value::Number(n)) => {
                    // 0 is valid: it turns the automatic rescan off.
                    if let Some(seconds) = n.as_u64() {
                        settings.rescan_seconds = seconds;
                    }
                }
                (
                    "theme" | "transparent" | "mount_base" | "default_fs" | "show_loops"
                    | "rescan_seconds",
                    _,
                ) => {}
                _ => {
                    settings.extra.insert(key, value);
                }
            }
        }
        settings
    }

    /// The file's text: a JSON object with two-space indent and a trailing newline.
    pub fn to_json(&self) -> String {
        let mut map = Map::new();
        map.insert("theme".into(), Value::from(self.theme.clone()));
        map.insert("transparent".into(), Value::from(self.transparent));
        map.insert("mount_base".into(), Value::from(self.mount_base.clone()));
        map.insert("default_fs".into(), Value::from(self.default_fs.clone()));
        map.insert("show_loops".into(), Value::from(self.show_loops));
        map.insert("rescan_seconds".into(), Value::from(self.rescan_seconds));
        for (key, value) in &self.extra {
            map.entry(key.clone()).or_insert_with(|| value.clone());
        }
        let mut text =
            serde_json::to_string_pretty(&Value::Object(map)).unwrap_or_else(|_| "{}".to_string());
        text.push('\n');
        text
    }

    /// Writes the file atomically and hands the folders and file to `owner` (uid, gid), so a root session
    /// does not leave the user's settings root-owned. A failed chown is ignored.
    ///
    /// The app runs as root, so nothing under `home` may be trusted: if the settings folder, a folder above it
    /// (below `home`) or the file is a symbolic link, nothing is written. Missing folders are created 0700 and
    /// handed to `owner` one by one; every chown leaves links alone.
    pub fn save(
        &self,
        sys: &dyn Sys,
        home: &Path,
        data_dir: &Path,
        owner: (u32, u32),
    ) -> Result<(), OpError> {
        let path = settings_path(data_dir);
        let folders = folders_below(home, data_dir);
        for part in folders.iter().chain(std::iter::once(&path)) {
            match sys.is_symlink(part) {
                Ok(false) => {}
                Ok(true) => return Err(OpError::new(config::SETTINGS_SYMLINK_REFUSED)),
                Err(e) => {
                    return Err(OpError::with_detail(
                        "could not check the settings folder",
                        e.to_string(),
                    ))
                }
            }
        }
        let data_dir_existed = sys.path_exists(data_dir);
        for folder in folders.iter().filter(|f| !sys.path_exists(f)) {
            sys.mkdir_p(folder, config::SETTINGS_DIR_MODE)
                .map_err(|e| {
                    OpError::with_detail("could not create the settings folder", e.to_string())
                })?;
            let _ = sys.chown(folder, owner.0, owner.1);
        }
        sys.write_atomic(&path, self.to_json().as_bytes(), config::SETTINGS_FILE_MODE)
            .map_err(|e| OpError::with_detail("could not save the settings", e.to_string()))?;
        if data_dir_existed {
            let _ = sys.chown(data_dir, owner.0, owner.1);
        }
        let _ = sys.chown(&path, owner.0, owner.1);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::fake::SysOp;
    use crate::sys::FakeSys;
    use std::io;

    mod from_json {
        use super::*;

        #[test]
        fn known_keys_are_read() {
            // Arrange
            let text = r#"{"theme":"cryptic-vaults-dusk","transparent":true,"mount_base":"/mnt/{user}","default_fs":"btrfs","show_loops":false,"rescan_seconds":9}"#;
            // Act
            let s = Settings::from_json(text);
            // Assert
            assert_eq!(
                s,
                Settings {
                    theme: "cryptic-vaults-dusk".into(),
                    transparent: true,
                    mount_base: "/mnt/{user}".into(),
                    default_fs: "btrfs".into(),
                    show_loops: false,
                    rescan_seconds: 9,
                    extra: Map::new()
                }
            );
        }

        #[test]
        fn missing_keys_keep_defaults() {
            // Arrange / Act
            let s = Settings::from_json(r#"{"theme":"x"}"#);
            // Assert
            assert_eq!(
                s,
                Settings {
                    theme: "x".into(),
                    ..Settings::default()
                }
            );
        }

        #[test]
        fn wrong_types_fall_back_per_key() {
            // Arrange
            let text = r#"{"theme":5,"transparent":"yes","show_loops":1,"default_fs":"xfs"}"#;
            // Act
            let s = Settings::from_json(text);
            // Assert
            assert_eq!(
                s,
                Settings {
                    default_fs: "xfs".into(),
                    ..Settings::default()
                }
            );
        }

        #[test]
        fn zero_rescan_is_kept_it_means_off() {
            // Arrange / Act
            let s = Settings::from_json(r#"{"rescan_seconds":0}"#);
            // Assert
            assert_eq!(s.rescan_seconds, 0);
        }

        #[test]
        fn negative_or_fractional_rescan_is_ignored() {
            // Arrange / Act
            let a = Settings::from_json(r#"{"rescan_seconds":-3}"#);
            let b = Settings::from_json(r#"{"rescan_seconds":2.5}"#);
            // Assert
            assert_eq!(
                (a.rescan_seconds, b.rescan_seconds),
                (
                    config::DEFAULT_RESCAN_SECONDS,
                    config::DEFAULT_RESCAN_SECONDS
                )
            );
        }

        #[test]
        fn unknown_keys_are_kept() {
            // Arrange / Act
            let s = Settings::from_json(r#"{"future":{"a":1}}"#);
            // Assert
            assert_eq!(s.extra.get("future"), Some(&serde_json::json!({"a": 1})));
        }

        #[test]
        fn garbage_and_non_objects_give_defaults() {
            // Arrange / Act / Assert
            for text in ["", "not json", "[1,2]", "null", "{\"theme\":"] {
                assert_eq!(Settings::from_json(text), Settings::default(), "{text}");
            }
        }
    }

    mod to_json {
        use super::*;

        #[test]
        fn is_two_space_indented_with_trailing_newline() {
            // Arrange
            let s = Settings::default();
            // Act
            let text = s.to_json();
            // Assert
            assert!(text.starts_with("{\n  \"") && text.ends_with("}\n"));
        }

        #[test]
        fn round_trips_including_unknown_keys() {
            // Arrange
            let mut s = Settings {
                theme: "t".into(),
                rescan_seconds: 7,
                ..Settings::default()
            };
            s.extra.insert("future".into(), serde_json::json!([1, 2]));
            // Act
            let back = Settings::from_json(&s.to_json());
            // Assert
            assert_eq!(back, s);
        }

        #[test]
        fn unknown_key_cannot_shadow_a_known_one() {
            // Arrange
            let mut s = Settings::default();
            s.extra.insert("theme".into(), serde_json::json!("evil"));
            // Act
            let back = Settings::from_json(&s.to_json());
            // Assert
            assert_eq!(back.theme, config::DEFAULT_THEME);
        }
    }

    mod load {
        use super::*;

        #[test]
        fn reads_the_file_in_the_data_dir() {
            // Arrange
            let sys = FakeSys::new().with_file("/d/settings.json", r#"{"default_fs":"xfs"}"#);
            // Act
            let s = Settings::load(&sys, Path::new("/d"));
            // Assert
            assert_eq!(s.default_fs, "xfs");
        }

        #[test]
        fn missing_file_gives_defaults() {
            // Arrange
            let sys = FakeSys::new();
            // Act
            let s = Settings::load(&sys, Path::new("/d"));
            // Assert
            assert_eq!(s, Settings::default());
        }
    }

    mod parse_rescan_input {
        use super::*;

        #[test]
        fn empty_or_negative_means_off() {
            // Arrange / Act / Assert
            assert_eq!(
                ["", "  ", "-1", " -30 "].map(parse_rescan_input),
                [0, 0, 0, 0]
            );
        }

        #[test]
        fn non_numeric_gives_the_default() {
            // Arrange / Act / Assert
            assert_eq!(
                ["abc", "2.5", "-", "-x", "99999999999999999999999"].map(parse_rescan_input),
                [config::DEFAULT_RESCAN_SECONDS; 5]
            );
        }

        #[test]
        fn a_number_is_kept_zero_included() {
            // Arrange / Act / Assert
            assert_eq!(["0", "7", " 12 "].map(parse_rescan_input), [0, 7, 12]);
        }
    }

    mod save {
        use super::*;

        const HOME: &str = "/h";
        const DIR: &str = "/h/.config/cryptic-vaults";
        const FILE: &str = "/h/.config/cryptic-vaults/settings.json";

        #[test]
        fn creates_every_missing_folder_chowned_writes_private_file_and_chowns_it() {
            // Arrange
            let sys = FakeSys::new().with_dir(HOME);
            let s = Settings {
                theme: "t".into(),
                ..Settings::default()
            };
            // Act
            let r = s.save(&sys, Path::new(HOME), Path::new(DIR), (1000, 100));
            // Assert
            assert!(r.is_ok());
            assert_eq!(
                sys.ops(),
                [
                    SysOp::Mkdir("/h/.config".into(), 0o700),
                    SysOp::Chown("/h/.config".into(), 1000, 100),
                    SysOp::Mkdir(DIR.into(), 0o700),
                    SysOp::Chown(DIR.into(), 1000, 100),
                    SysOp::WriteAtomic(FILE.into(), 0o600),
                    SysOp::Chown(FILE.into(), 1000, 100),
                ]
            );
            assert_eq!(Settings::load(&sys, Path::new(DIR)), s);
        }

        #[test]
        fn existing_folders_are_not_recreated_only_the_data_dir_and_file_are_chowned() {
            // Arrange
            let sys = FakeSys::new()
                .with_dir(HOME)
                .with_dir("/h/.config")
                .with_dir(DIR);
            // Act
            let r = Settings::default().save(&sys, Path::new(HOME), Path::new(DIR), (1000, 100));
            // Assert
            assert!(r.is_ok());
            assert_eq!(
                sys.ops(),
                [
                    SysOp::WriteAtomic(FILE.into(), 0o600),
                    SysOp::Chown(DIR.into(), 1000, 100),
                    SysOp::Chown(FILE.into(), 1000, 100),
                ]
            );
        }

        #[test]
        fn symlinked_config_folder_is_refused_and_nothing_happens() {
            // Arrange
            let sys = FakeSys::new()
                .with_dir(HOME)
                .with_link("/h/.config", "/etc");
            // Act
            let r = Settings::default().save(&sys, Path::new(HOME), Path::new(DIR), (1, 1));
            // Assert
            assert_eq!(
                r.err().map(|e| e.user),
                Some("settings folder is a symbolic link — not saving".to_string())
            );
            assert!(sys.ops().is_empty());
        }

        #[test]
        fn symlinked_data_dir_is_refused() {
            // Arrange
            let sys = FakeSys::new()
                .with_dir(HOME)
                .with_dir("/h/.config")
                .with_link(DIR, "/etc");
            // Act
            let r = Settings::default().save(&sys, Path::new(HOME), Path::new(DIR), (1, 1));
            // Assert
            assert!(r
                .err()
                .is_some_and(|e| e.user == config::SETTINGS_SYMLINK_REFUSED));
            assert!(sys.ops().is_empty());
        }

        #[test]
        fn symlinked_settings_file_is_refused() {
            // Arrange
            let sys = FakeSys::new()
                .with_dir(HOME)
                .with_dir("/h/.config")
                .with_dir(DIR)
                .with_link(FILE, "/etc/passwd");
            // Act
            let r = Settings::default().save(&sys, Path::new(HOME), Path::new(DIR), (1, 1));
            // Assert
            assert!(r
                .err()
                .is_some_and(|e| e.user == config::SETTINGS_SYMLINK_REFUSED));
            assert!(sys.ops().is_empty());
        }

        #[test]
        fn load_still_reads_through_a_symlinked_folder() {
            // Arrange: the fake keeps files by exact path, so the file sits where load looks
            let sys = FakeSys::new()
                .with_link("/h/.config", "/elsewhere")
                .with_file(FILE, r#"{"default_fs":"xfs"}"#);
            // Act
            let s = Settings::load(&sys, Path::new(DIR));
            // Assert
            assert_eq!(s.default_fs, "xfs");
        }

        #[test]
        fn link_check_that_cannot_run_is_an_error_and_writes_nothing() {
            // Arrange
            let sys = FakeSys::new().failing("is_symlink", io::ErrorKind::PermissionDenied);
            // Act
            let r = Settings::default().save(&sys, Path::new(HOME), Path::new(DIR), (1, 1));
            // Assert
            assert_eq!(
                r.err().map(|e| e.user),
                Some("could not check the settings folder".to_string())
            );
            assert!(sys.ops().is_empty());
        }

        #[test]
        fn data_dir_outside_home_is_created_alone() {
            // Arrange
            let sys = FakeSys::new();
            // Act
            let r = Settings::default().save(&sys, Path::new(HOME), Path::new("/d"), (1, 2));
            // Assert
            assert!(r.is_ok());
            assert_eq!(
                sys.ops(),
                [
                    SysOp::Mkdir("/d".into(), 0o700),
                    SysOp::Chown("/d".into(), 1, 2),
                    SysOp::WriteAtomic("/d/settings.json".into(), 0o600),
                    SysOp::Chown("/d/settings.json".into(), 1, 2),
                ]
            );
        }

        #[test]
        fn failed_chown_is_ignored() {
            // Arrange
            let sys = FakeSys::new().failing("chown", io::ErrorKind::PermissionDenied);
            // Act
            let r = Settings::default().save(&sys, Path::new(HOME), Path::new(DIR), (1, 1));
            // Assert
            assert!(r.is_ok());
        }

        #[test]
        fn failed_mkdir_is_an_error_and_writes_nothing() {
            // Arrange
            let sys = FakeSys::new().failing("mkdir_p", io::ErrorKind::PermissionDenied);
            // Act
            let r = Settings::default().save(&sys, Path::new(HOME), Path::new(DIR), (1, 1));
            // Assert
            assert_eq!(
                r.err().map(|e| e.user),
                Some("could not create the settings folder".to_string())
            );
            assert!(!sys.exists(FILE));
        }

        #[test]
        fn failed_write_is_an_error_with_detail() {
            // Arrange
            let sys = FakeSys::new().failing("write_atomic", io::ErrorKind::StorageFull);
            // Act
            let r = Settings::default().save(&sys, Path::new(HOME), Path::new(DIR), (1, 1));
            // Assert
            assert!(r
                .as_ref()
                .err()
                .is_some_and(|e| e.user == "could not save the settings" && !e.detail.is_empty()));
        }
    }
}
