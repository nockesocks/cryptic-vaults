//! What the TUI asks of the Mac: `ctl/requests/<n>.json`, `{"op": …, "id": …, "value": …}`.
//!
//! - `auto` (id = drive id, value = bool): the drive loads by itself, or not
//! - `load` / `release` (id = drive id): hand the drive to the VM, or give it back to macOS
//! - `url` (id = address): open it in the user's browser, if it is one of the app's own
//! - `clip` (value = text): put text on the Mac's clipboard
//! - `finder` / `terminal` / `copy` (id = share name): open its folder, open a terminal window there, or copy its path

use std::path::Path;

use serde_json::{Map, Value};

use crate::bridge::Bridge;
use crate::config;
use crate::diskutil;
use crate::error::Error;
use crate::host::UserCmd;

/// Python-style truth of a JSON value: null, false, 0, "", [] and {} are false.
fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// Whether the TUI may have this address opened: only the app's own pages.
pub fn url_allowed(url: &str) -> bool {
    config::ALLOWED_URL_PREFIXES
        .iter()
        .any(|prefix| url.starts_with(prefix))
}

impl Bridge {
    /// Takes every request file in name order, deletes it and acts on it. A file that cannot be a request (not a
    /// plain file, unreadable, too large, not valid JSON) is deleted and logged once; the other files still run.
    /// The state is pushed once after any request that was acted on.
    pub fn handle_requests(&mut self) -> Result<(), Error> {
        let host = self.host.clone();
        let dir = &host.paths.requests;
        let suffix = format!(".{}", config::REQUEST_EXT);
        let names: Vec<String> = host
            .fs
            .list(dir)
            .map_err(|e| Error::io(format!("reading {}", dir.display()), e))?
            .into_iter()
            .filter(|n| n.ends_with(&suffix))
            .collect();
        let mut handled = 0;
        for name in &names {
            let path = dir.join(name);
            let text = match host.fs.read_to_string(&path) {
                Ok(text) => text,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => {
                    self.drop_bad_request(&path, &format!("unreadable ({e})"));
                    continue;
                }
            };
            let Ok(request) = serde_json::from_str::<Value>(&text) else {
                self.drop_bad_request(&path, "not valid JSON");
                continue;
            };
            match host.fs.remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(Error::io(format!("removing {}", path.display()), e)),
            }
            handled += 1;
            if let Some(request) = request.as_object() {
                self.dispatch(request)?;
            }
        }
        if handled > 0 {
            self.push_state()?;
        }
        Ok(())
    }

    /// Deletes a file that cannot be a request and says so in the log. When even that fails, the log hears of it
    /// once, not every round.
    fn drop_bad_request(&mut self, path: &Path, why: &str) {
        let host = self.host.clone();
        let shown = path.display();
        match host.fs.remove_file(path) {
            Ok(()) => {
                self.undeletable_requests.remove(path);
                host.log
                    .write(&format!("bridge: dropped request {shown}: {why}"));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                if self.undeletable_requests.insert(path.to_path_buf()) {
                    host.log.write(&format!(
                        "bridge: bad request {shown} ({why}) could not be deleted: {e}"
                    ));
                }
            }
        }
    }

    fn dispatch(&mut self, request: &Map<String, Value>) -> Result<(), Error> {
        let host = self.host.clone();
        let op = request.get("op").and_then(Value::as_str).unwrap_or("");
        let id = request.get("id").and_then(Value::as_str);
        let value = request.get("value");
        let disk = id.and_then(|id| {
            self.info
                .iter()
                .find(|(_, drive)| drive.identity.id == id)
                .map(|(disk, _)| disk.clone())
        });
        match (op, id, disk) {
            ("auto", Some(id), Some(_)) => self.prefs.set_auto(id, truthy(value)),
            ("load", _, Some(disk)) if !self.disks.contains(&disk) => self.plug(&disk)?,
            ("release", _, Some(disk)) if self.disks.contains(&disk) => {
                self.unplug(&disk)?;
                diskutil::mount_disk(&host, &disk)?; // back to macOS
            }
            ("url", Some(url), _) if url_allowed(url) => {
                // updates and tips, in the user's browser
                host.as_user(UserCmd::new(&[config::OPEN, url]).check(false))?;
            }
            ("clip", _, _) => {
                if let Some(text) = value.and_then(Value::as_str) {
                    if text.chars().count() <= config::CLIP_MAX_CHARS {
                        self.copy_to_clipboard(text)?;
                    }
                }
            }
            ("finder" | "terminal" | "copy", Some(share), _) if self.mounted.contains(share) => {
                self.open_share(op, &self.base.join(share))?;
            }
            _ => {}
        }
        Ok(())
    }

    fn copy_to_clipboard(&self, text: &str) -> Result<(), Error> {
        let cmd = UserCmd::new(&[config::PBCOPY])
            .input(text.as_bytes().to_vec())
            .check(false);
        self.host.as_user(cmd).map(drop)
    }

    /// Finder, a new window of the terminal Cryptic Vaults runs in, or the clipboard: as the user, on the Mac.
    fn open_share(&self, op: &str, path: &Path) -> Result<(), Error> {
        let shown = path.to_string_lossy();
        match op {
            "finder" => self
                .host
                .as_user(UserCmd::new(&[config::OPEN, &shown]).check(false))
                .map(drop),
            // the app that started Cryptic Vaults; Terminal.app if macOS didn't say
            "terminal" => {
                let app = self
                    .host
                    .session
                    .terminal_app
                    .as_deref()
                    .unwrap_or(config::DEFAULT_TERMINAL_APP);
                self.host
                    .as_user(UserCmd::new(&[config::OPEN, "-b", app, &shown]).check(false))
                    .map(drop)
            }
            _ => self.copy_to_clipboard(&shown),
        }
    }
}

#[cfg(test)]
mod tests {
    use cryptic_vaults_core::runner::FakeRunner;
    use cryptic_vaults_core::secret::Secret;

    use super::*;
    use crate::bridge::Drive;
    use crate::diskutil::DiskInfo;
    use crate::identity::build_identity;
    use crate::ioreg::UsbOwner;
    use crate::testkit::{FakeFs, Kit};

    const REQ: &str = "/Users/ann/.config/cryptic-vaults/tui/ctl/requests";

    fn bridge(kit: &Kit) -> Bridge {
        let mut b = Bridge::new(kit.host.clone(), Secret::from_string("pw".into()));
        let owner = UsbOwner {
            serial: "SER1".into(),
            vendor: None,
        };
        let info = DiskInfo {
            media_name: "Disk".into(),
            size: 1,
            block_size: 512,
        };
        b.info.insert(
            "disk4".into(),
            Drive {
                identity: build_identity(&info, Some(&owner)),
                error: None,
            },
        );
        b
    }

    fn kit_with(requests: &[(&str, &str)]) -> Kit {
        let mut fs = FakeFs::new();
        for (name, body) in requests {
            fs = fs.with_file(&format!("{REQ}/{name}"), body);
        }
        Kit::with_fs(FakeRunner::new(), fs)
    }

    fn run(kit: &Kit, b: &mut Bridge) -> Result<(), Error> {
        let r = b.handle_requests();
        let _ = kit;
        r
    }

    /// Calls of the commands a request starts as the user (everything but the state push).
    fn user_commands(kit: &Kit) -> Vec<String> {
        kit.runner
            .argvs()
            .into_iter()
            .filter(|a| !a.iter().any(|w| w == "docker"))
            .map(|a| {
                let start = a
                    .iter()
                    .position(|w| w == "/usr/bin/env")
                    .map_or(0, |i| i + 1);
                a[start..]
                    .iter()
                    .skip_while(|w| ["HOME=", "USER=", "PATH="].iter().any(|k| w.starts_with(k)))
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect()
    }

    mod handle_requests {
        use super::*;

        #[test]
        fn auto_sets_the_choice_deletes_the_file_and_pushes_the_state() {
            // Arrange
            let kit = kit_with(&[("1.json", r#"{"op": "auto", "id": "SER1", "value": false}"#)]);
            let mut b = bridge(&kit);
            // Act
            let r = run(&kit, &mut b);
            // Assert
            assert!(r.is_ok());
            assert!(!b.prefs.auto("SER1"));
            assert!(!kit.fs.has_file(&format!("{REQ}/1.json")));
            assert_eq!(kit.runner.lines_with("docker").len(), 1);
        }

        #[test]
        fn auto_value_truthiness_follows_python() {
            // Arrange / Act / Assert
            for (value, expected) in [
                ("true", true),
                ("1", true),
                ("\"x\"", true),
                ("false", false),
                ("0", false),
                ("null", false),
                ("\"\"", false),
                ("[]", false),
            ] {
                let kit = kit_with(&[(
                    "1.json",
                    &format!(r#"{{"op": "auto", "id": "SER1", "value": {value}}}"#),
                )]);
                let mut b = bridge(&kit);
                let _ = b.handle_requests();
                assert_eq!(b.prefs.auto("SER1"), expected, "{value}");
            }
        }

        #[test]
        fn load_plugs_a_drive_that_is_on_the_mac() {
            // Arrange
            let kit = kit_with(&[("1.json", r#"{"op": "load", "id": "SER1"}"#)]);
            let mut b = bridge(&kit);
            // Act
            let r = run(&kit, &mut b);
            // Assert
            assert!(r.is_ok(), "{r:?}");
            assert!(b.disks.contains("disk4"));
        }

        #[test]
        fn load_of_a_drive_already_in_the_vm_or_unknown_does_nothing() {
            // Arrange
            let kit = kit_with(&[
                ("1.json", r#"{"op": "load", "id": "SER1"}"#),
                ("2.json", r#"{"op": "load", "id": "nobody"}"#),
            ]);
            let mut b = bridge(&kit);
            b.disks.insert("disk4".into());
            // Act
            let r = run(&kit, &mut b);
            // Assert
            assert!(r.is_ok());
            assert_eq!(kit.qmp.connections(), 0);
        }

        #[test]
        fn release_unplugs_then_gives_the_disk_back_to_macos() {
            // Arrange
            let kit = kit_with(&[("1.json", r#"{"op": "release", "id": "SER1"}"#)]);
            let mut b = bridge(&kit);
            b.disks.insert("disk4".into());
            // Act
            let r = run(&kit, &mut b);
            // Assert
            assert!(r.is_ok(), "{r:?}");
            assert!(b.disks.is_empty());
            let events = kit.rec.events();
            let del = events.iter().position(|e| e == "qmp: device_del");
            let mount = events
                .iter()
                .position(|e| e.ends_with("diskutil mountDisk disk4"));
            assert!(
                del.is_some() && mount.is_some() && del < mount,
                "{events:?}"
            );
        }

        #[test]
        fn release_of_a_drive_that_is_not_in_the_vm_does_nothing() {
            // Arrange
            let kit = kit_with(&[("1.json", r#"{"op": "release", "id": "SER1"}"#)]);
            let mut b = bridge(&kit);
            // Act
            let _ = run(&kit, &mut b);
            // Assert
            assert!(kit.runner.lines_with("mountDisk").is_empty());
        }

        #[test]
        fn url_of_the_app_is_opened_as_the_user() {
            // Arrange
            let url = "https://github.com/nockesocks/cryptic-vaults/releases/latest";
            let kit = kit_with(&[("1.json", &format!(r#"{{"op": "url", "id": "{url}"}}"#))]);
            let mut b = bridge(&kit);
            // Act
            let _ = run(&kit, &mut b);
            // Assert
            assert_eq!(user_commands(&kit)[0], format!("/usr/bin/open {url}"));
        }

        #[test]
        fn all_four_app_urls_are_opened() {
            // Arrange
            let urls = [
                "https://github.com/nockesocks/cryptic-vaults/releases/latest",
                "https://github.com/nockesocks?tab=repositories&q=cryptic",
                "https://github.com/nockesocks/cryptic-vaults-android",
                "https://nockesocks.github.io/tip/?app=cryptic-vaults",
            ];
            for url in urls {
                let kit = kit_with(&[("1.json", &format!(r#"{{"op": "url", "id": "{url}"}}"#))]);
                let mut b = bridge(&kit);
                // Act
                let _ = run(&kit, &mut b);
                // Assert
                assert_eq!(
                    user_commands(&kit)[0],
                    format!("/usr/bin/open {url}"),
                    "{url}"
                );
            }
        }

        #[test]
        fn url_that_is_not_allowed_is_ignored() {
            // Arrange
            let kit = kit_with(&[
                (
                    "1.json",
                    r#"{"op": "url", "id": "https://evil.example/releases/latest"}"#,
                ),
                ("2.json", r#"{"op": "url", "id": "file:///etc/passwd"}"#),
                (
                    "3.json",
                    r#"{"op": "url", "id": "https://nockesocks.github.io/tip"}"#,
                ),
                ("4.json", r#"{"op": "url", "id": 5}"#),
            ]);
            let mut b = bridge(&kit);
            // Act
            let _ = run(&kit, &mut b);
            // Assert
            assert!(kit.runner.lines_with("/usr/bin/open").is_empty());
        }

        #[test]
        fn clip_puts_the_text_on_the_clipboard() {
            // Arrange
            let kit = kit_with(&[("1.json", r#"{"op": "clip", "value": "hello"}"#)]);
            let mut b = bridge(&kit);
            // Act
            let _ = run(&kit, &mut b);
            // Assert
            let call = kit
                .runner
                .calls()
                .into_iter()
                .find(|c| c.argv.contains(&"/usr/bin/pbcopy".to_string()));
            assert!(call.is_some_and(|c| c.stdin_is(b"hello")));
        }

        #[test]
        fn clip_over_the_limit_or_not_text_is_ignored() {
            // Arrange
            let big = "x".repeat(config::CLIP_MAX_CHARS + 1);
            let kit = kit_with(&[
                ("1.json", &format!(r#"{{"op": "clip", "value": "{big}"}}"#)),
                ("2.json", r#"{"op": "clip", "value": 5}"#),
                ("3.json", r#"{"op": "clip"}"#),
            ]);
            let mut b = bridge(&kit);
            // Act
            let _ = run(&kit, &mut b);
            // Assert
            assert!(kit.runner.lines_with("/usr/bin/pbcopy").is_empty());
        }

        #[test]
        fn clip_at_exactly_the_limit_is_accepted() {
            // Arrange
            let text = "é".repeat(config::CLIP_MAX_CHARS);
            let kit = kit_with(&[("1.json", &format!(r#"{{"op": "clip", "value": "{text}"}}"#))]);
            let mut b = bridge(&kit);
            // Act
            let _ = run(&kit, &mut b);
            // Assert
            assert_eq!(kit.runner.lines_with("/usr/bin/pbcopy").len(), 1);
        }

        #[test]
        fn finder_terminal_and_copy_work_on_a_mounted_share() {
            // Arrange
            let kit = kit_with(&[
                ("1.json", r#"{"op": "finder", "id": "usb"}"#),
                ("2.json", r#"{"op": "terminal", "id": "usb"}"#),
                ("3.json", r#"{"op": "copy", "id": "usb"}"#),
            ]);
            let mut b = bridge(&kit);
            b.mounted.insert("usb".into());
            // Act
            let r = run(&kit, &mut b);
            // Assert
            assert!(r.is_ok());
            let cmds = user_commands(&kit);
            assert_eq!(cmds[0], "/usr/bin/open /Users/ann/cryptic-vaults/usb");
            assert_eq!(
                cmds[1],
                "/usr/bin/open -b com.apple.Terminal /Users/ann/cryptic-vaults/usb"
            );
            assert_eq!(cmds[2], "/usr/bin/pbcopy");
            assert!(kit.runner.calls()[2].stdin_is(b"/Users/ann/cryptic-vaults/usb"));
        }

        #[test]
        fn terminal_opens_in_the_app_that_started_the_wrapper() {
            // Arrange
            let mut fs = FakeFs::new();
            fs = fs.with_file(
                &format!("{REQ}/1.json"),
                r#"{"op": "terminal", "id": "usb"}"#,
            );
            let kit = Kit::build(FakeRunner::new(), fs, crate::testkit::FakeQmp::new(), |s| {
                s.terminal_app = Some("com.googlecode.iterm2".into())
            });
            let mut b = bridge(&kit);
            b.mounted.insert("usb".into());
            // Act
            let _ = run(&kit, &mut b);
            // Assert
            assert_eq!(
                user_commands(&kit)[0],
                "/usr/bin/open -b com.googlecode.iterm2 /Users/ann/cryptic-vaults/usb"
            );
        }

        #[test]
        fn finder_for_a_share_that_is_not_mounted_is_ignored() {
            // Arrange
            let kit = kit_with(&[("1.json", r#"{"op": "finder", "id": "../../etc"}"#)]);
            let mut b = bridge(&kit);
            // Act
            let _ = run(&kit, &mut b);
            // Assert
            assert!(kit.runner.lines_with("/usr/bin/open").is_empty());
        }

        #[test]
        fn invalid_json_is_logged_and_deleted_and_the_others_run() {
            // Arrange
            let kit = kit_with(&[
                ("1.json", "{\"op\": \"au"),
                ("2.json", r#"{"op": "auto", "id": "SER1", "value": false}"#),
            ]);
            let mut b = bridge(&kit);
            // Act
            let r = run(&kit, &mut b);
            // Assert
            assert!(r.is_ok());
            assert!(!kit.fs.has_file(&format!("{REQ}/1.json")));
            assert!(!kit.fs.has_file(&format!("{REQ}/2.json")));
            assert!(!b.prefs.auto("SER1"));
            assert!(kit.log_text().contains("1.json: not valid JSON"));
        }

        #[test]
        fn requests_run_in_name_order() {
            // Arrange
            let kit = kit_with(&[
                ("2.json", r#"{"op": "auto", "id": "SER1", "value": true}"#),
                ("1.json", r#"{"op": "auto", "id": "SER1", "value": false}"#),
            ]);
            let mut b = bridge(&kit);
            // Act
            let _ = run(&kit, &mut b);
            // Assert
            assert!(b.prefs.auto("SER1"));
        }

        #[test]
        fn only_json_files_are_requests() {
            // Arrange
            let kit = kit_with(&[
                ("1.tmp", r#"{"op": "auto", "id": "SER1", "value": false}"#),
                (".hidden.json", "{}"),
            ]);
            let mut b = bridge(&kit);
            // Act
            let _ = run(&kit, &mut b);
            // Assert
            assert!(b.prefs.auto("SER1"));
            assert!(kit.fs.has_file(&format!("{REQ}/1.tmp")));
            assert!(kit.runner.argvs().is_empty());
        }

        #[test]
        fn json_that_is_not_an_object_and_unknown_ops_are_dropped_quietly() {
            // Arrange
            let kit = kit_with(&[
                ("1.json", "[1, 2]"),
                ("2.json", r#"{"op": "format-disk", "id": "SER1"}"#),
                ("3.json", "\"x\""),
                ("4.json", "{}"),
            ]);
            let mut b = bridge(&kit);
            // Act
            let r = run(&kit, &mut b);
            // Assert
            assert!(r.is_ok());
            assert!(
                kit.fs
                    .ops()
                    .iter()
                    .filter(|o| o.starts_with("remove"))
                    .count()
                    == 4
            );
        }

        #[test]
        fn no_requests_no_push() {
            // Arrange
            let kit = Kit::new(FakeRunner::new());
            let mut b = bridge(&kit);
            // Act
            let r = run(&kit, &mut b);
            // Assert
            assert!(r.is_ok());
            assert!(kit.runner.argvs().is_empty());
        }

        #[test]
        fn unreadable_folder_is_an_error() {
            // Arrange
            let kit = Kit::with_fs(
                FakeRunner::new(),
                FakeFs::new().failing_kind("list", std::io::ErrorKind::PermissionDenied),
            );
            let mut b = bridge(&kit);
            // Act
            let r = run(&kit, &mut b);
            // Assert
            assert!(matches!(r, Err(ref e) if e.is_permission()));
        }

        #[test]
        fn file_that_cannot_be_deleted_is_an_error() {
            // Arrange
            let fs = FakeFs::new()
                .with_file(
                    &format!("{REQ}/1.json"),
                    r#"{"op": "auto", "id": "SER1", "value": false}"#,
                )
                .failing_kind("remove_file", std::io::ErrorKind::PermissionDenied);
            let kit = Kit::with_fs(FakeRunner::new(), fs);
            let mut b = bridge(&kit);
            // Act
            let r = run(&kit, &mut b);
            // Assert
            assert!(r.is_err());
            assert!(b.prefs.auto("SER1"));
        }

        #[test]
        fn unreadable_entry_is_deleted_logged_and_the_pass_goes_on() {
            // Arrange
            let fs = FakeFs::new()
                .with_unreadable(
                    &format!("{REQ}/1.json"),
                    std::io::ErrorKind::PermissionDenied,
                )
                .with_file(
                    &format!("{REQ}/2.json"),
                    r#"{"op": "auto", "id": "SER1", "value": false}"#,
                );
            let kit = Kit::with_fs(FakeRunner::new(), fs);
            let mut b = bridge(&kit);
            // Act
            let r = run(&kit, &mut b);
            // Assert
            assert!(r.is_ok());
            assert!(!kit.fs.has_file(&format!("{REQ}/1.json")));
            assert!(!b.prefs.auto("SER1"));
            assert!(kit.log_text().contains("1.json: unreadable"));
        }

        #[test]
        fn not_a_plain_file_or_too_large_is_deleted_without_stopping() {
            // Arrange
            let fs = FakeFs::new()
                .with_unreadable(&format!("{REQ}/1.json"), std::io::ErrorKind::InvalidData)
                .with_unreadable(&format!("{REQ}/2.json"), std::io::ErrorKind::InvalidData)
                .with_file(
                    &format!("{REQ}/3.json"),
                    r#"{"op": "auto", "id": "SER1", "value": false}"#,
                );
            let kit = Kit::with_fs(FakeRunner::new(), fs);
            let mut b = bridge(&kit);
            // Act
            let r = run(&kit, &mut b);
            // Assert
            assert!(r.is_ok());
            assert!(!kit.fs.has_file(&format!("{REQ}/1.json")));
            assert!(!kit.fs.has_file(&format!("{REQ}/2.json")));
            assert!(!b.prefs.auto("SER1"));
        }

        #[test]
        fn bad_entry_that_cannot_be_deleted_is_logged_once() {
            // Arrange
            let fs = FakeFs::new()
                .with_unreadable(&format!("{REQ}/1.json"), std::io::ErrorKind::InvalidData)
                .failing("remove_file");
            let kit = Kit::with_fs(FakeRunner::new(), fs);
            let mut b = bridge(&kit);
            // Act
            let first = run(&kit, &mut b);
            let second = run(&kit, &mut b);
            // Assert
            assert!(first.is_ok() && second.is_ok());
            assert_eq!(kit.log_text().matches("could not be deleted").count(), 1);
        }

        #[test]
        fn dropped_bad_files_do_not_push_the_state() {
            // Arrange
            let kit = kit_with(&[("1.json", "{\"op\": \"au")]);
            let mut b = bridge(&kit);
            // Act
            let r = run(&kit, &mut b);
            // Assert
            assert!(r.is_ok());
            assert!(kit.runner.argvs().is_empty());
        }

        #[test]
        fn auto_for_an_unknown_drive_id_is_ignored() {
            // Arrange
            let kit = kit_with(&[(
                "1.json",
                r#"{"op": "auto", "id": "nobody", "value": false}"#,
            )]);
            let mut b = bridge(&kit);
            // Act
            let _ = run(&kit, &mut b);
            // Assert
            assert!(!b.prefs.0.contains_key("nobody"));
        }
    }

    mod url_allowed {
        use super::*;

        #[test]
        fn accepts_only_the_apps_own_prefixes() {
            // Arrange / Act / Assert
            assert!(url_allowed("https://nockesocks.github.io/tip/?app=x"));
            assert!(!url_allowed(
                "http://github.com/nockesocks/cryptic-vaults/releases/latest"
            ));
            assert!(!url_allowed("-a Calculator"));
            assert!(!url_allowed(""));
        }
    }

    mod truthy {
        use super::*;

        #[test]
        fn objects_and_missing_values() {
            // Arrange / Act / Assert
            assert!(!truthy(None));
            assert!(!truthy(Some(&serde_json::json!({}))));
            assert!(truthy(Some(&serde_json::json!({"a": 1}))));
            assert!(truthy(Some(&serde_json::json!([0]))));
            assert!(truthy(Some(&serde_json::json!(0.5))));
        }
    }
}
