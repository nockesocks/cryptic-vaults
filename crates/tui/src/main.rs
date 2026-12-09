//! `cryptic-vaults`: privilege (sudo re-exec), terminal setup, and the event loop. The loop only draws, reads
//! input and applies finished jobs: it never waits on a drive.

use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use cryptic_vaults_core::config;
use cryptic_vaults_core::mac::{Bridge, MacPaths};
use cryptic_vaults_core::runner::{Runner, SystemRunner};
use cryptic_vaults_core::settings::Settings;
use cryptic_vaults_core::sys::{RealSys, Sys};
use cryptic_vaults_core::user::invoking_user;
use ratatui::crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event, KeyEventKind,
};
use tui::adapter::CoreSource;
use tui::app::App;
use tui::clip::Osc52;
use tui::links::CoreLinks;
use tui::mac_link::{CoreProbe, MacClipboard, MacHandle};

const CLI_HELP: &str = "NAME
  cryptic-vaults - unlock, mount and encrypt LUKS2 drives and containers
  Author: nocke

USAGE
  cryptic-vaults [--no-sudo]

ARGS:

  --no-sudo        start without root, to browse read-only
  --help           shows this menu

EXAMPLES:

  no flags

  Manage your drives. Asks for your sudo password, which unlocking and
  mounting need.

  cryptic-vaults

  --no-sudo

  Look at your drives without root. Nothing can be changed.

  cryptic-vaults --no-sudo

  The full guide is in the app: press h.
  To update, run the install command again:

  curl -fsSL https://raw.githubusercontent.com/nockesocks/\\
cryptic-vaults/main/install.sh | sh";

/// The environment that survives the sudo re-exec (terminal, display and session bus).
const KEEP_ENV: [&str; 7] = [
    "TERM",
    "COLORTERM",
    "LANG",
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XDG_RUNTIME_DIR",
    "DBUS_SESSION_BUS_ADDRESS",
];
/// Where the Mac wrapper shows mounted drives, as the Mac names it (the wrapper sets the variable).
const ENV_MAC_FOLDER: &str = "CRYPTIC_VAULTS_MAC_FOLDER";
const DEFAULT_MAC_FOLDER: &str = "~/cryptic-vaults";
const TICK: Duration = Duration::from_secs(1);
const POLL: Duration = Duration::from_millis(50);

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args == ["--help"] {
        return println!("{CLI_HELP}");
    }
    if !args.is_empty() && args != ["--no-sudo"] {
        exit("cryptic-vaults: unknown option; see cryptic-vaults --help");
    }
    let readonly = !args.is_empty();
    if !rustix::process::geteuid().is_root() && !readonly {
        reexec_with_sudo(&args);
    }
    if on_path("cryptsetup").is_none() {
        exit("cryptsetup not found");
    }
    if let Err(e) = run(readonly) {
        exit(&format!("cryptic-vaults: {e}"));
    }
}

fn exit(message: &str) -> ! {
    eprintln!("{message}");
    std::process::exit(1)
}

fn on_path(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

/// Replaces this process with `sudo /usr/bin/env K=V... <this program> args`; only returns by exiting.
fn reexec_with_sudo(args: &[String]) -> ! {
    if on_path("sudo").is_none() {
        exit("Cryptic Vaults needs root (sudo not found). Use --no-sudo to browse read-only.");
    }
    let me = std::env::current_exe().unwrap_or_else(|e| {
        exit(&format!(
            "cryptic-vaults: cannot find its own program file to restart with sudo: {e}"
        ))
    });
    let env = KEEP_ENV
        .iter()
        .filter_map(|k| std::env::var(k).ok().map(|v| format!("{k}={v}")));
    let err = std::process::Command::new("sudo")
        .arg("/usr/bin/env")
        .args(env)
        .arg(me)
        .args(args)
        .exec();
    exit(&format!("cryptic-vaults: could not run sudo: {err}"))
}

fn run(readonly: bool) -> Result<(), String> {
    let data_dir = config::data_dir().map_err(|e| e.user)?;
    let settings = Settings::load(&RealSys, &data_dir);
    let user = invoking_user().map_err(|e| e.user)?;
    let macos = config::is_mac_host();
    let mac_folder = std::env::var(ENV_MAC_FOLDER).unwrap_or_else(|_| DEFAULT_MAC_FOLDER.into());
    let runner: Arc<dyn Runner> = Arc::new(SystemRunner);
    let sys: Arc<dyn Sys> = Arc::new(RealSys);
    // On a Mac the wrapper link runs on its own worker thread; its clipboard also reaches the Mac's.
    let mac = macos.then(|| {
        MacHandle::start(
            Bridge::new(sys.clone(), MacPaths::default()),
            Arc::new(CoreProbe {
                runner: runner.clone(),
                sys: sys.clone(),
            }),
        )
    });
    let links = CoreLinks {
        runner: runner.clone(),
        bridge: Bridge::new(sys.clone(), MacPaths::default()),
        user: user.clone(),
        macos,
        mac: mac.as_ref().map(|handle| (**handle).clone()),
    };
    let clip: Box<dyn tui::clip::Clipboard> = match &mac {
        Some(handle) => Box::new(MacClipboard {
            inner: Box::new(Osc52),
            mac: (**handle).clone(),
        }),
        None => Box::new(Osc52),
    };
    let source = CoreSource::new(runner, sys, user, macos, mac_folder, data_dir);
    let mut app =
        App::new(Arc::new(source), settings, readonly, macos, clip).with_links(Box::new(links));
    if let Some(handle) = mac {
        app = app.with_mac(handle);
    }
    let stop = tui::term::termination_flag().map_err(|e| e.to_string())?;
    let mut terminal = ratatui::init();
    tui::term::install_panic_hooks(leave_terminal);
    if let Err(e) =
        ratatui::crossterm::execute!(std::io::stdout(), EnableMouseCapture, EnableBracketedPaste)
    {
        leave_terminal();
        return Err(e.to_string());
    }
    app.start();
    let result = event_loop(&mut terminal, &mut app, &stop);
    leave_terminal();
    result.map_err(|e| e.to_string())
}

fn event_loop(
    terminal: &mut ratatui::DefaultTerminal,
    app: &mut App,
    stop: &AtomicBool,
) -> std::io::Result<()> {
    let mut last = Instant::now();
    while !app.quit && !stop.load(Ordering::Relaxed) {
        terminal.draw(|f| app.hits = tui::ui::draw(f, app))?;
        if event::poll(POLL)? {
            match event::read()? {
                Event::Key(k) if k.kind == KeyEventKind::Press => app.key(k),
                Event::Mouse(m) => app.mouse(m),
                Event::Paste(text) => app.paste_event(text),
                _ => {}
            }
        }
        app.pump();
        if last.elapsed() >= TICK {
            app.tick();
            last = Instant::now();
        }
    }
    Ok(())
}

fn leave_terminal() {
    let _ = ratatui::crossterm::execute!(
        std::io::stdout(),
        DisableMouseCapture,
        DisableBracketedPaste
    );
    ratatui::restore();
}
