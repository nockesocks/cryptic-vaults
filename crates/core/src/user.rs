//! Who the app works for: `$SUDO_USER` when started with sudo, else the user running it.

use std::path::PathBuf;

use crate::config;
use crate::error::OpError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User {
    pub name: String,
    pub uid: u32,
    pub gid: u32,
    pub home: PathBuf,
}

/// A user name safe to pass on to other programs: not empty, not starting with `-`, only `A-Z a-z 0-9 . _ -`.
pub fn valid_user_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

fn passwd_entries(text: &str) -> impl Iterator<Item = User> + '_ {
    text.lines().filter_map(|line| {
        let f: Vec<&str> = line.split(':').collect();
        if f.len() < 6 {
            return None;
        }
        Some(User {
            name: f[0].to_string(),
            uid: f[2].parse().ok()?,
            gid: f[3].parse().ok()?,
            home: PathBuf::from(f[5]),
        })
    })
}

/// The user called `name` in the text of an `/etc/passwd` file.
pub fn passwd_by_name(text: &str, name: &str) -> Option<User> {
    passwd_entries(text).find(|u| u.name == name)
}

/// The first user with `uid` in the text of an `/etc/passwd` file.
pub fn passwd_by_uid(text: &str, uid: u32) -> Option<User> {
    passwd_entries(text).find(|u| u.uid == uid)
}

/// The user from the text of `dscl . -read /Users/<name>` (macOS).
pub fn parse_dscl(name: &str, text: &str) -> Option<User> {
    let mut lines = text.lines();
    let (mut uid, mut gid, mut home) = (None, None, None);
    while let Some(line) = lines.next() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let mut value = value.trim().to_string();
        if value.is_empty() {
            value = lines.next().unwrap_or("").trim().to_string();
        }
        match key {
            "UniqueID" => uid = value.parse().ok(),
            "PrimaryGroupID" => gid = value.parse().ok(),
            "NFSHomeDirectory" if !value.is_empty() => home = Some(PathBuf::from(value)),
            _ => {}
        }
    }
    Some(User {
        name: name.to_string(),
        uid: uid?,
        gid: gid?,
        home: home?,
    })
}

/// Picks the user from what the environment and the system say. `lookup_other` asks the system's own
/// directory when the passwd file does not know a name (macOS).
pub fn resolve(
    sudo_user: Option<&str>,
    login_name: Option<&str>,
    current_uid: u32,
    passwd: &str,
    lookup_other: &dyn Fn(&str) -> Option<User>,
) -> Result<User, OpError> {
    let find = |name: &str| passwd_by_name(passwd, name).or_else(|| lookup_other(name));
    if let Some(name) = sudo_user.filter(|n| !n.is_empty()) {
        if !valid_user_name(name) {
            return Err(OpError::new("SUDO_USER is not a valid user name"));
        }
        return find(name).ok_or_else(|| OpError::new(format!("cannot find the user {name}")));
    }
    if let Some(user) = passwd_by_uid(passwd, current_uid) {
        return Ok(user);
    }
    login_name
        .filter(|n| valid_user_name(n))
        .and_then(find)
        .ok_or_else(|| OpError::new("cannot find the user running Cryptic Vaults"))
}

#[cfg(target_os = "macos")]
fn lookup_in_directory(name: &str) -> Option<User> {
    use crate::runner::{Cmd, Runner, SystemRunner};
    let path = format!("/Users/{name}");
    let out = SystemRunner
        .run(Cmd::new(&[
            "dscl",
            ".",
            "-read",
            &path,
            "UniqueID",
            "PrimaryGroupID",
            "NFSHomeDirectory",
        ]))
        .ok()?;
    parse_dscl(name, &out.stdout)
}

#[cfg(not(target_os = "macos"))]
fn lookup_in_directory(_name: &str) -> Option<User> {
    None
}

/// The user the app works for: name, ids and home. Used for the data dir, chown, mount owner and `{user}`.
pub fn invoking_user() -> Result<User, OpError> {
    let passwd = std::fs::read_to_string("/etc/passwd").unwrap_or_default();
    let sudo_user = std::env::var(config::ENV_SUDO_USER).ok();
    let login_name = std::env::var("USER").ok();
    resolve(
        sudo_user.as_deref(),
        login_name.as_deref(),
        rustix::process::getuid().as_raw(),
        &passwd,
        &lookup_in_directory,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASSWD: &str = "root:x:0:0:root:/root:/bin/bash\n# comment\nbad line\nann:x:1000:100:Ann:/home/ann:/bin/zsh\nbob:x:1001:101::/home/bob:/bin/sh\nnum:x:abc:1:x:/h:/bin/sh\n";

    fn ann() -> User {
        User {
            name: "ann".into(),
            uid: 1000,
            gid: 100,
            home: "/home/ann".into(),
        }
    }

    mod passwd_lookup {
        use super::*;

        #[test]
        fn by_name_finds_the_user() {
            // Arrange / Act / Assert
            assert_eq!(passwd_by_name(PASSWD, "ann"), Some(ann()));
        }

        #[test]
        fn by_uid_finds_the_user() {
            // Arrange / Act / Assert
            assert_eq!(
                passwd_by_uid(PASSWD, 1001).map(|u| u.name),
                Some("bob".to_string())
            );
        }

        #[test]
        fn unknown_name_uid_and_malformed_lines_give_none() {
            // Arrange / Act / Assert
            assert!(passwd_by_name(PASSWD, "nobody").is_none());
            assert!(passwd_by_uid(PASSWD, 4242).is_none());
            assert!(passwd_by_name(PASSWD, "num").is_none());
            assert!(passwd_by_name("", "ann").is_none());
        }
    }

    mod valid_user_name {
        use super::*;

        #[test]
        fn accepts_ordinary_names_and_refuses_the_rest() {
            // Arrange / Act / Assert
            assert!(valid_user_name("ann") && valid_user_name("a.b_c-d9"));
            for bad in ["", "-rf", "a b", "a/b", "a;b", "$(x)", "é"] {
                assert!(!valid_user_name(bad), "{bad}");
            }
        }
    }

    mod parse_dscl {
        use super::*;

        #[test]
        fn reads_ids_and_home() {
            // Arrange
            let text = "NFSHomeDirectory: /Users/ann\nPrimaryGroupID: 20\nUniqueID: 501\n";
            // Act
            let u = parse_dscl("ann", text);
            // Assert
            assert_eq!(
                u,
                Some(User {
                    name: "ann".into(),
                    uid: 501,
                    gid: 20,
                    home: "/Users/ann".into()
                })
            );
        }

        #[test]
        fn value_on_the_next_line_is_read() {
            // Arrange
            let text = "NFSHomeDirectory:\n /Users/a b\nPrimaryGroupID: 20\nUniqueID: 501\n";
            // Act
            let u = parse_dscl("ann", text);
            // Assert
            assert_eq!(u.map(|u| u.home), Some(PathBuf::from("/Users/a b")));
        }

        #[test]
        fn missing_or_bad_field_gives_none() {
            // Arrange / Act / Assert
            assert!(parse_dscl("a", "UniqueID: 501\nPrimaryGroupID: 20\n").is_none());
            assert!(parse_dscl(
                "a",
                "UniqueID: x\nPrimaryGroupID: 20\nNFSHomeDirectory: /h\n"
            )
            .is_none());
            assert!(parse_dscl("a", "").is_none());
        }
    }

    mod resolve {
        use super::*;

        fn nothing(_: &str) -> Option<User> {
            None
        }

        #[test]
        fn sudo_user_wins_over_the_current_uid() {
            // Arrange / Act
            let u = resolve(Some("ann"), Some("bob"), 0, PASSWD, &nothing);
            // Assert
            assert_eq!(u.ok(), Some(ann()));
        }

        #[test]
        fn no_sudo_user_uses_the_current_uid() {
            // Arrange / Act
            let u = resolve(None, None, 1000, PASSWD, &nothing);
            // Assert
            assert_eq!(u.ok(), Some(ann()));
        }

        #[test]
        fn empty_sudo_user_counts_as_unset() {
            // Arrange / Act
            let u = resolve(Some(""), None, 1000, PASSWD, &nothing);
            // Assert
            assert_eq!(u.ok(), Some(ann()));
        }

        #[test]
        fn invalid_sudo_user_is_refused() {
            // Arrange / Act
            let u = resolve(Some("-x; rm"), None, 0, PASSWD, &nothing);
            // Assert
            assert_eq!(
                u.err().map(|e| e.user),
                Some("SUDO_USER is not a valid user name".to_string())
            );
        }

        #[test]
        fn unknown_sudo_user_is_an_error() {
            // Arrange / Act
            let u = resolve(Some("ghost"), None, 0, PASSWD, &nothing);
            // Assert
            assert_eq!(
                u.err().map(|e| e.user),
                Some("cannot find the user ghost".to_string())
            );
        }

        #[test]
        fn directory_lookup_covers_names_missing_from_passwd() {
            // Arrange
            let mac_user = User {
                name: "mac".into(),
                uid: 501,
                gid: 20,
                home: "/Users/mac".into(),
            };
            let lookup = |n: &str| (n == "mac").then(|| mac_user.clone());
            // Act
            let u = resolve(Some("mac"), None, 0, PASSWD, &lookup);
            // Assert
            assert_eq!(u.ok().map(|u| u.uid), Some(501));
        }

        #[test]
        fn unknown_uid_falls_back_to_the_login_name() {
            // Arrange
            let mac_user = User {
                name: "mac".into(),
                uid: 501,
                gid: 20,
                home: "/Users/mac".into(),
            };
            let lookup = |n: &str| (n == "mac").then(|| mac_user.clone());
            // Act
            let u = resolve(None, Some("mac"), 501, PASSWD, &lookup);
            // Assert
            assert_eq!(u.ok().map(|u| u.name), Some("mac".to_string()));
        }

        #[test]
        fn nothing_found_is_an_error() {
            // Arrange / Act
            let u = resolve(None, Some("bad name"), 4242, PASSWD, &nothing);
            // Assert
            assert_eq!(
                u.err().map(|e| e.user),
                Some("cannot find the user running Cryptic Vaults".to_string())
            );
        }
    }
}
