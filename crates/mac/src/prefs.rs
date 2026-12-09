//! `drives.json`: what the user chose per drive, `{<drive id>: {"auto": bool, "name": str}}`. New drives load
//! automatically.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::Error;
use crate::host::Host;
use crate::ports::Fs;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrivePref {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Prefs(pub BTreeMap<String, DrivePref>);

impl Prefs {
    /// A missing or unreadable file is no preferences.
    pub fn load(fs: &dyn Fs, path: &Path) -> Prefs {
        fs.read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    /// Whether the drive loads into the VM by itself (yes unless the user said no).
    pub fn auto(&self, id: &str) -> bool {
        self.0.get(id).and_then(|p| p.auto).unwrap_or(true)
    }

    /// A first sight of a drive: it loads automatically. Always remembers its current name.
    pub fn see(&mut self, id: &str, name: &str) {
        let pref = self.0.entry(id.to_string()).or_insert_with(|| DrivePref {
            auto: Some(true),
            name: None,
        });
        pref.name = Some(name.to_string());
    }

    pub fn set_auto(&mut self, id: &str, auto: bool) {
        self.0.entry(id.to_string()).or_default().auto = Some(auto);
    }

    /// The file text: JSON, 2-space indent, trailing newline.
    pub fn to_text(&self) -> String {
        let mut text = serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".to_string());
        text.push('\n');
        text
    }

    /// Writes the file; as root it then belongs to the user (the wrapper reads it back next run).
    pub fn save(&self, host: &Host) -> Result<(), Error> {
        let path = &host.paths.prefs;
        host.fs
            .write(path, self.to_text().as_bytes())
            .map_err(|e| Error::io(format!("writing {}", path.display()), e))?;
        if host.session.is_root {
            let user = &host.session.user;
            host.fs
                .chown(path, Some(user.uid), Some(user.gid))
                .map_err(|e| Error::io(format!("changing the owner of {}", path.display()), e))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use cryptic_vaults_core::runner::FakeRunner;

    use super::*;
    use crate::testkit::{FakeFs, Kit};

    mod load {
        use super::*;

        #[test]
        fn reads_the_file() {
            // Arrange
            let fs = FakeFs::new().with_file("/p", r#"{"S1": {"auto": false, "name": "Stick"}}"#);
            // Act
            let prefs = Prefs::load(&fs, Path::new("/p"));
            // Assert
            assert!(!prefs.auto("S1"));
            assert_eq!(prefs.0["S1"].name.as_deref(), Some("Stick"));
        }

        #[test]
        fn missing_or_invalid_file_is_empty() {
            // Arrange
            let bad = FakeFs::new().with_file("/p", "{not json");
            let list = FakeFs::new().with_file("/p", "[1,2]");
            // Act / Assert
            assert_eq!(
                Prefs::load(&FakeFs::new(), Path::new("/p")),
                Prefs::default()
            );
            assert_eq!(Prefs::load(&bad, Path::new("/p")), Prefs::default());
            assert_eq!(Prefs::load(&list, Path::new("/p")), Prefs::default());
        }
    }

    mod auto {
        use super::*;

        #[test]
        fn unknown_drive_and_unset_auto_default_to_true() {
            // Arrange
            let mut prefs = Prefs::default();
            prefs.0.insert("A".into(), DrivePref::default());
            // Act / Assert
            assert!(prefs.auto("A"));
            assert!(prefs.auto("never-seen"));
        }
    }

    mod see {
        use super::*;

        #[test]
        fn new_drive_gets_auto_true_and_its_name() {
            // Arrange
            let mut prefs = Prefs::default();
            // Act
            prefs.see("S1", "Stick");
            // Assert
            assert_eq!(
                prefs.0["S1"],
                DrivePref {
                    auto: Some(true),
                    name: Some("Stick".into())
                }
            );
        }

        #[test]
        fn known_drive_keeps_its_choice_and_gets_the_new_name() {
            // Arrange
            let mut prefs = Prefs::default();
            prefs.set_auto("S1", false);
            // Act
            prefs.see("S1", "Renamed");
            // Assert
            assert!(!prefs.auto("S1"));
            assert_eq!(prefs.0["S1"].name.as_deref(), Some("Renamed"));
        }
    }

    mod to_text {
        use super::*;

        #[test]
        fn is_indented_json_with_a_trailing_newline() {
            // Arrange
            let mut prefs = Prefs::default();
            prefs.see("S1", "Stick");
            // Act
            let text = prefs.to_text();
            // Assert
            assert_eq!(
                text,
                "{\n  \"S1\": {\n    \"auto\": true,\n    \"name\": \"Stick\"\n  }\n}\n"
            );
            assert_eq!(Prefs::default().to_text(), "{}\n");
        }
    }

    mod save {
        use super::*;

        #[test]
        fn writes_and_gives_the_file_to_the_user_when_root() {
            // Arrange
            let kit = Kit::new(FakeRunner::new());
            let mut prefs = Prefs::default();
            prefs.see("S1", "Stick");
            // Act
            let r = prefs.save(&kit.host);
            // Assert
            assert!(r.is_ok());
            let path = kit.host.paths.prefs.to_string_lossy().into_owned();
            assert_eq!(kit.fs.content(&path), Some(prefs.to_text()));
            assert_eq!(kit.fs.ops(), [format!("chown {path} Some(501) Some(20)")]);
        }

        #[test]
        fn not_root_does_not_chown() {
            // Arrange
            let kit = Kit::with_session(FakeRunner::new(), |s| s.is_root = false);
            // Act
            let r = Prefs::default().save(&kit.host);
            // Assert
            assert!(r.is_ok());
            assert!(kit.fs.ops().is_empty());
        }

        #[test]
        fn permission_failure_is_a_permission_error() {
            // Arrange
            let fs = FakeFs::new().failing_kind("write", std::io::ErrorKind::PermissionDenied);
            let kit = Kit::with_fs(FakeRunner::new(), fs);
            // Act
            let r = Prefs::default().save(&kit.host);
            // Assert
            assert!(matches!(r, Err(ref e) if e.is_permission()));
        }

        #[test]
        fn chown_failure_is_an_error() {
            // Arrange
            let kit = Kit::with_fs(FakeRunner::new(), FakeFs::new().failing("chown"));
            // Act
            let r = Prefs::default().save(&kit.host);
            // Assert
            assert!(r.is_err());
        }
    }
}
