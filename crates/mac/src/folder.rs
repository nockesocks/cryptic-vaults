//! The folder the unlocked drives appear in on the Mac (`mac.json`, written by the installer).

use std::path::{Path, PathBuf};

use crate::config::{self, Paths};
use crate::ports::Fs;

/// `mount_folder` from `mac.json`: `~/…` is the user's home (the wrapper's own `HOME` is root's), an absolute
/// path is taken as is. A missing or unreadable file, an empty value or a relative path gives `~/cryptic-vaults`
/// (a relative path would land wherever the wrapper happens to run).
pub fn mount_folder(fs: &dyn Fs, paths: &Paths) -> PathBuf {
    let default = paths.home.join(config::DEFAULT_MOUNT_FOLDER);
    let chosen = fs
        .read_to_string(&paths.mac_json)
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|v| {
            v.get(config::MAC_JSON_FOLDER_KEY)?
                .as_str()
                .map(str::to_string)
        });
    match chosen {
        Some(folder) => match folder.strip_prefix("~/") {
            Some(rest) if !rest.is_empty() => paths.home.join(rest),
            _ if Path::new(&folder).is_absolute() => PathBuf::from(folder),
            _ => default,
        },
        None => default,
    }
}

/// The folder as the user knows it: under their home it starts with `~`.
pub fn display_folder(folder: &Path, home: &Path) -> String {
    match folder.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => folder.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::FakeFs;

    fn paths() -> Paths {
        Paths::new(Path::new("/Users/ann"), Path::new("/opt/cv"))
    }

    fn with_json(text: &str) -> FakeFs {
        FakeFs::new().with_file("/Users/ann/.config/cryptic-vaults/tui/mac.json", text)
    }

    mod mount_folder {
        use super::*;

        #[test]
        fn tilde_is_the_users_home() {
            // Arrange
            let fs = with_json(r#"{"mount_folder": "~/Drives/vaults"}"#);
            // Act / Assert
            assert_eq!(
                mount_folder(&fs, &paths()),
                Path::new("/Users/ann/Drives/vaults")
            );
        }

        #[test]
        fn absolute_path_is_kept() {
            // Arrange
            let fs = with_json(r#"{"mount_folder": "/Volumes/Vaults"}"#);
            // Act / Assert
            assert_eq!(mount_folder(&fs, &paths()), Path::new("/Volumes/Vaults"));
        }

        #[test]
        fn missing_file_bad_json_wrong_key_or_type_give_the_default() {
            // Arrange
            let default = Path::new("/Users/ann/cryptic-vaults");
            // Act / Assert
            assert_eq!(mount_folder(&FakeFs::new(), &paths()), default);
            assert_eq!(mount_folder(&with_json("{oops"), &paths()), default);
            assert_eq!(mount_folder(&with_json("{}"), &paths()), default);
            assert_eq!(
                mount_folder(&with_json(r#"{"mount_folder": 5}"#), &paths()),
                default
            );
        }

        #[test]
        fn empty_relative_and_bare_tilde_give_the_default() {
            // Arrange
            let default = Path::new("/Users/ann/cryptic-vaults");
            // Act / Assert
            for value in ["", "drives", "~", "~/", "../x"] {
                let fs = with_json(&format!(r#"{{"mount_folder": "{value}"}}"#));
                assert_eq!(mount_folder(&fs, &paths()), default, "{value:?}");
            }
        }
    }

    mod display_folder {
        use super::*;

        #[test]
        fn under_home_starts_with_tilde() {
            // Arrange / Act / Assert
            assert_eq!(
                display_folder(
                    Path::new("/Users/ann/cryptic-vaults"),
                    Path::new("/Users/ann")
                ),
                "~/cryptic-vaults"
            );
            assert_eq!(
                display_folder(Path::new("/Users/ann"), Path::new("/Users/ann")),
                "~"
            );
        }

        #[test]
        fn outside_home_is_shown_in_full() {
            // Arrange / Act / Assert
            assert_eq!(
                display_folder(Path::new("/Volumes/V"), Path::new("/Users/ann")),
                "/Volumes/V"
            );
        }

        #[test]
        fn a_folder_that_only_shares_the_text_prefix_is_outside_home() {
            // Arrange / Act / Assert
            assert_eq!(
                display_folder(Path::new("/Users/annabel/x"), Path::new("/Users/ann")),
                "/Users/annabel/x"
            );
        }
    }
}
