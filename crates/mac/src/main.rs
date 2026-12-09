//! `cryptic-vaults-mac`: the Mac's `cryptic-vaults` command. Runs the Linux app in a VM and bridges drives and
//! shares (see the library). This file only reads the command line and reports the outcome.

#[cfg(target_os = "macos")]
mod mac {
    use std::os::unix::process::CommandExt;
    use std::process::Command;
    use std::sync::Arc;

    use cryptic_vaults_core::secret::Secret;
    use cryptic_vaults_core::user::invoking_user;
    use cryptic_vaults_mac::cli::{self, Cli};
    use cryptic_vaults_mac::error::{report_lines, Error};
    use cryptic_vaults_mac::host::{Host, Session};
    use cryptic_vaults_mac::ports::Console;
    use cryptic_vaults_mac::real::RealConsole;
    use cryptic_vaults_mac::{app, config, session, smb, wiring};

    fn env(key: &str) -> Option<String> {
        std::env::var(key).ok()
    }

    /// The Mac user (the one who ran sudo, if any) and the real host for them.
    fn host_for_user() -> Result<Arc<Host>, Error> {
        let user = invoking_user().map_err(|e| Error::Other(e.to_string()))?;
        let session = Session::from_env(user, app::running_as_root(), &env);
        let dir = app::app_dir().map_err(|e| Error::io("finding the install folder", e))?;
        wiring::real_host(session, &dir)
    }

    /// Prints what failed, the way the Python wrapper did, and returns the exit code. `secrets` never appear.
    fn report(error: &Error, secrets: &[&str]) -> i32 {
        for line in report_lines(error, secrets) {
            RealConsole.error_line(&line);
        }
        1
    }

    fn run_session(root_share: bool, smb_password: &Secret) -> Result<i32, Error> {
        if !app::running_as_root() {
            // sudo first, as on Linux; the raw disks are root-only
            let exe = std::env::current_exe().map_err(|e| Error::io("finding this program", e))?;
            let args: Vec<String> = std::env::args().skip(1).collect();
            let argv = session::sudo_argv(&env, &exe.to_string_lossy(), &args);
            let failed = Command::new(&argv[0]).args(&argv[1..]).exec();
            return Err(Error::io("starting sudo", failed));
        }
        let host = host_for_user()?;
        if host.session.user.name == "root" {
            return Err(Error::Other(config::MSG_NOT_ROOT.to_string()));
        }
        app::run(
            &host,
            Secret::new(smb_password.as_bytes().to_vec()),
            root_share,
        )
    }

    pub fn main() -> i32 {
        let args: Vec<String> = std::env::args().skip(1).collect();
        match cli::parse(&args) {
            Cli::Help => {
                RealConsole.line(cli::HELP);
                0
            }
            Cli::Unknown => {
                RealConsole.error_line(cli::unknown_option());
                1
            }
            Cli::Build => match host_for_user().and_then(|host| app::build(&host)) {
                Ok(()) => 0,
                Err(e) => report(&e, &[]),
            },
            Cli::Run { root_share } => {
                let password = match smb::new_password() {
                    Ok(password) => password,
                    Err(e) => return report(&e, &[]),
                };
                let text = String::from_utf8_lossy(password.as_bytes()).into_owned();
                match run_session(root_share, &password) {
                    Ok(code) => code,
                    Err(Error::Other(text)) if text == config::MSG_NOT_ROOT => {
                        RealConsole.error_line(&text);
                        1
                    }
                    Err(e) => report(&e, &[&text]),
                }
            }
        }
    }
}

#[cfg(target_os = "macos")]
fn main() {
    std::process::exit(mac::main());
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("cryptic-vaults-mac runs on macOS only");
    std::process::exit(1);
}
