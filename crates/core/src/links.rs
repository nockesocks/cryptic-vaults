//! Opening a link: Cryptic Vaults never goes online itself, the user's own browser does (inventory 3.8).

use crate::config;
use crate::mac::Bridge;
use crate::runner::{Cmd, Runner};
use crate::user::{valid_user_name, User};

pub const OPENING: &str = "opening in your browser";

/// What tells `open_url` how to reach a browser.
pub struct LinkHost<'a> {
    pub macos: bool,
    /// The user the app works for (`$SUDO_USER` under sudo).
    pub user: &'a User,
    /// Whether this process runs as root: then the browser must start as `user`, not as root.
    pub root: bool,
    /// `DISPLAY` and the other session variables that are set (`config::SESSION_ENV_KEYS`).
    pub session_env: Vec<(String, String)>,
}

impl<'a> LinkHost<'a> {
    /// This process's own situation.
    pub fn detect(user: &'a User, macos: bool) -> Self {
        LinkHost {
            macos,
            user,
            root: rustix::process::geteuid().is_root(),
            session_env: config::SESSION_ENV_KEYS
                .iter()
                .filter_map(|k| std::env::var(k).ok().map(|v| (k.to_string(), v)))
                .collect(),
        }
    }
}

fn fallback(url: &str) -> String {
    format!("open this in your browser: {url}")
}

/// Opens `url` and returns what to tell the user. On a Mac the wrapper opens it (the VM has no browser); on
/// Linux `xdg-open` starts detached, as the invoking user when the app runs as root.
pub fn open_url(runner: &dyn Runner, bridge: &Bridge, host: &LinkHost, url: &str) -> String {
    if host.macos {
        return match bridge.request(config::OP_URL, url, None) {
            Ok(()) => OPENING.to_string(),
            Err(_) => fallback(url),
        };
    }
    // An option-looking URL would be read by xdg-open as a flag.
    if url.starts_with('-') {
        return fallback(url);
    }
    let cmd = if host.root && host.user.uid != 0 {
        if !valid_user_name(&host.user.name) {
            return fallback(url);
        }
        // The browser runs as you, not as root: sudo drops the environment, so it is handed over in the argv.
        let mut argv = vec![
            "sudo".to_string(),
            "-u".into(),
            host.user.name.clone(),
            "env".into(),
        ];
        argv.extend(host.session_env.iter().map(|(k, v)| format!("{k}={v}")));
        argv.extend(["xdg-open".to_string(), url.to_string()]);
        Cmd::new(&argv)
    } else {
        // The runner's environment is fixed and empty otherwise: the browser needs the user's home and session.
        let mut cmd = Cmd::new(&["xdg-open", url]).env("HOME", &host.user.home.to_string_lossy());
        for (k, v) in &host.session_env {
            cmd = cmd.env(k, v);
        }
        cmd
    };
    match runner.spawn_detached(cmd) {
        Ok(()) => OPENING.to_string(),
        Err(_) => fallback(url),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mac::MacPaths;
    use crate::runner::{FakeRunner, Output, RunError};
    use crate::sys::{FakeSys, Sys};
    use std::sync::Arc;

    fn user(uid: u32) -> User {
        User {
            name: "ann".into(),
            uid,
            gid: uid,
            home: "/home/ann".into(),
        }
    }

    fn host(u: &User, macos: bool, root: bool) -> LinkHost<'_> {
        LinkHost {
            macos,
            user: u,
            root,
            session_env: vec![("DISPLAY".into(), ":0".into())],
        }
    }

    fn bridge(sys: &FakeSys) -> Bridge {
        Bridge::new(Arc::new(sys.clone()), MacPaths::default())
    }

    /// Keeps the environment of every command it is asked to run (the fake runner does not).
    struct EnvSpy(std::sync::Mutex<Vec<Vec<(String, String)>>>);

    impl Runner for EnvSpy {
        fn run(&self, cmd: Cmd) -> Result<Output, RunError> {
            if let Ok(mut all) = self.0.lock() {
                all.push(cmd.env.clone());
            }
            Ok(Output::ok(""))
        }
    }

    mod open_url {
        use super::*;

        #[test]
        fn a_normal_user_gets_home_and_the_session_variables() {
            // Arrange
            let (spy, sys, u) = (EnvSpy(Default::default()), FakeSys::new(), user(1000));
            let mut h = host(&u, false, false);
            h.session_env = config::SESSION_ENV_KEYS
                .iter()
                .map(|k| (k.to_string(), format!("v-{k}")))
                .collect();
            // Act
            open_url(&spy, &bridge(&sys), &h, "https://x.y/");
            // Assert
            let seen = spy.0.lock().map(|a| a.clone()).unwrap_or_default();
            let mut want = vec![("HOME".to_string(), "/home/ann".to_string())];
            want.extend(
                config::SESSION_ENV_KEYS
                    .iter()
                    .map(|k| (k.to_string(), format!("v-{k}"))),
            );
            assert_eq!(seen, vec![want]);
        }

        #[test]
        fn root_runs_the_browser_as_the_invoking_user() {
            // Arrange
            let (runner, sys, u) = (FakeRunner::new(), FakeSys::new(), user(1000));
            // Act
            let said = open_url(
                &runner,
                &bridge(&sys),
                &host(&u, false, true),
                "https://x.y/",
            );
            // Assert
            assert_eq!(said, "opening in your browser");
            assert_eq!(
                runner.argvs(),
                [[
                    "sudo",
                    "-u",
                    "ann",
                    "env",
                    "DISPLAY=:0",
                    "xdg-open",
                    "https://x.y/"
                ]]
            );
        }

        #[test]
        fn a_normal_user_runs_xdg_open_directly() {
            // Arrange
            let (runner, sys, u) = (FakeRunner::new(), FakeSys::new(), user(1000));
            // Act
            open_url(
                &runner,
                &bridge(&sys),
                &host(&u, false, false),
                "https://x.y/",
            );
            // Assert
            assert_eq!(runner.argvs(), [["xdg-open", "https://x.y/"]]);
        }

        #[test]
        fn a_failed_start_says_where_to_go_by_hand() {
            // Arrange
            let runner = FakeRunner::new().on(
                &["xdg-open"],
                vec![Err(RunError::Spawn {
                    argv0: "xdg-open".into(),
                    source: std::io::Error::from(std::io::ErrorKind::NotFound),
                })],
            );
            let (sys, u) = (FakeSys::new(), user(1000));
            // Act
            let said = open_url(
                &runner,
                &bridge(&sys),
                &host(&u, false, false),
                "https://x.y/",
            );
            // Assert
            assert_eq!(said, "open this in your browser: https://x.y/");
        }

        #[test]
        fn an_option_looking_url_is_never_passed_on() {
            // Arrange
            let (runner, sys, u) = (FakeRunner::new(), FakeSys::new(), user(1000));
            // Act
            let said = open_url(&runner, &bridge(&sys), &host(&u, false, false), "--help");
            // Assert
            assert!(runner.argvs().is_empty() && said.starts_with("open this"));
        }

        #[test]
        fn a_user_name_that_could_be_an_option_is_refused() {
            // Arrange
            let (runner, sys) = (FakeRunner::new(), FakeSys::new());
            let u = User {
                name: "-evil".into(),
                ..user(1000)
            };
            // Act
            let said = open_url(
                &runner,
                &bridge(&sys),
                &host(&u, false, true),
                "https://x.y/",
            );
            // Assert
            assert!(runner.argvs().is_empty() && said.starts_with("open this"));
        }

        #[test]
        fn on_a_mac_the_wrapper_is_asked_to_open_it() {
            // Arrange
            let (runner, sys, u) = (FakeRunner::new(), FakeSys::new(), user(1000));
            // Act
            let said = open_url(
                &runner,
                &bridge(&sys),
                &host(&u, true, true),
                "https://x.y/",
            );
            // Assert
            let file = sys.glob("/ctl/requests/*");
            let body = sys.read_to_string(&file[0]).unwrap_or_default();
            assert_eq!(said, "opening in your browser");
            assert!(runner.argvs().is_empty());
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&body).ok(),
                Some(serde_json::json!({"op": "url", "id": "https://x.y/", "value": null}))
            );
        }

        #[test]
        fn a_request_that_cannot_be_written_falls_back() {
            // Arrange
            let sys = FakeSys::new().failing("write_atomic", std::io::ErrorKind::PermissionDenied);
            let (runner, u) = (FakeRunner::new(), user(1000));
            // Act
            let said = open_url(
                &runner,
                &bridge(&sys),
                &host(&u, true, true),
                "https://x.y/",
            );
            // Assert
            assert!(said.starts_with("open this in your browser"));
            let _ = Output::ok("");
        }
    }
}
