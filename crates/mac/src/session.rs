//! The session: who the wrapper works for and what the terminal said, and the sudo re-exec.

use cryptic_vaults_core::user::User;

use crate::config;
use crate::host::Session;

/// Whether `text` is a macOS bundle identifier we will hand to `open -b`: letters, digits, `.`, `-`, `_`, and not
/// starting with `-` (that would be an option of `open`).
pub fn bundle_id_ok(text: &str) -> bool {
    !text.is_empty()
        && !text.starts_with('-')
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

impl Session {
    /// Builds the session from the environment (`env` answers for a variable name).
    pub fn from_env(user: User, is_root: bool, env: &dyn Fn(&str) -> Option<String>) -> Session {
        let non_empty = |key: &str| env(key).filter(|v| !v.is_empty());
        Session {
            user,
            is_root,
            path: non_empty(config::ENV_PATH_OVERRIDE)
                .unwrap_or_else(|| config::DEFAULT_USER_PATH.to_string()),
            term: non_empty("TERM"),
            colorterm: non_empty("COLORTERM"),
            terminal_app: non_empty(config::ENV_TERMINAL_APP).filter(|app| bundle_id_ok(app)),
        }
    }
}

/// The command that runs this program again under sudo (the raw disks are root-only), keeping the terminal's
/// variables and the user's PATH (as `CRYPTIC_VAULTS_PATH`; sudo would replace PATH).
pub fn sudo_argv(env: &dyn Fn(&str) -> Option<String>, exe: &str, args: &[String]) -> Vec<String> {
    let mut argv = vec![config::SUDO.to_string(), config::ENV_TOOL.to_string()];
    for key in config::SUDO_KEEP_ENV {
        if let Some(value) = env(key) {
            argv.push(format!("{key}={value}"));
        }
    }
    argv.push(format!(
        "{}={}",
        config::ENV_PATH_OVERRIDE,
        env("PATH").unwrap_or_default()
    ));
    argv.push(exe.to_string());
    argv.extend(args.iter().cloned());
    argv
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn env_of(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: BTreeMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |key| map.get(key).cloned()
    }

    fn ann() -> User {
        User {
            name: "ann".into(),
            uid: 501,
            gid: 20,
            home: "/Users/ann".into(),
        }
    }

    mod sudo_argv {
        use super::*;

        #[test]
        fn keeps_terminal_variables_and_passes_path_as_cryptic_vaults_path() {
            // Arrange
            let env = env_of(&[
                ("TERM", "xterm-256color"),
                ("LANG", "en_US.UTF-8"),
                ("__CFBundleIdentifier", "com.apple.Terminal"),
                ("PATH", "/opt/homebrew/bin:/usr/bin"),
                ("HOME", "/Users/ann"),
                ("SECRET", "x"),
            ]);
            // Act
            let argv = sudo_argv(
                &env,
                "/opt/cv/cryptic-vaults-mac",
                &["--root-share".to_string()],
            );
            // Assert
            assert_eq!(
                argv,
                [
                    "/usr/bin/sudo",
                    "/usr/bin/env",
                    "TERM=xterm-256color",
                    "LANG=en_US.UTF-8",
                    "__CFBundleIdentifier=com.apple.Terminal",
                    "CRYPTIC_VAULTS_PATH=/opt/homebrew/bin:/usr/bin",
                    "/opt/cv/cryptic-vaults-mac",
                    "--root-share"
                ]
            );
        }

        #[test]
        fn missing_variables_are_left_out_and_a_missing_path_is_empty() {
            // Arrange
            let env = env_of(&[]);
            // Act
            let argv = sudo_argv(&env, "/x/mac", &[]);
            // Assert
            assert_eq!(
                argv,
                [
                    "/usr/bin/sudo",
                    "/usr/bin/env",
                    "CRYPTIC_VAULTS_PATH=",
                    "/x/mac"
                ]
            );
        }
    }

    mod from_env {
        use super::*;

        #[test]
        fn takes_path_and_terminal_details_from_the_environment() {
            // Arrange
            let env = env_of(&[
                ("CRYPTIC_VAULTS_PATH", "/a:/b"),
                ("TERM", "screen"),
                ("COLORTERM", "24bit"),
                ("__CFBundleIdentifier", "com.googlecode.iterm2"),
            ]);
            // Act
            let s = Session::from_env(ann(), true, &env);
            // Assert
            assert_eq!(s.path, "/a:/b");
            assert_eq!(
                (s.term.as_deref(), s.colorterm.as_deref()),
                (Some("screen"), Some("24bit"))
            );
            assert_eq!(s.terminal_app.as_deref(), Some("com.googlecode.iterm2"));
            assert!(s.is_root);
        }

        #[test]
        fn empty_path_uses_the_homebrew_default() {
            // Arrange / Act
            let a = Session::from_env(ann(), true, &env_of(&[("CRYPTIC_VAULTS_PATH", "")]));
            let b = Session::from_env(ann(), false, &env_of(&[]));
            // Assert
            assert_eq!(a.path, "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin");
            assert_eq!(b.path, a.path);
            assert!(b.term.is_none() && !b.is_root);
        }

        #[test]
        fn a_terminal_app_that_looks_like_an_option_is_dropped() {
            // Arrange / Act
            let s = Session::from_env(
                ann(),
                true,
                &env_of(&[("__CFBundleIdentifier", "-a Calculator")]),
            );
            // Assert
            assert_eq!(s.terminal_app, None);
        }
    }

    mod bundle_id_ok {
        use super::*;

        #[test]
        fn accepts_identifiers_and_refuses_the_rest() {
            // Arrange / Act / Assert
            assert!(bundle_id_ok("com.apple.Terminal"));
            for bad in ["", "-b", "a b", "a/b", "a;b"] {
                assert!(!bundle_id_ok(bad), "{bad:?}");
            }
        }
    }
}
