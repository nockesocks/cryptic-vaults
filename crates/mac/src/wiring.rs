//! Puts the real edges into a `Host`.

use std::sync::Arc;

use crate::config::Paths;
use crate::error::Error;
use crate::host::{Host, Session};
use crate::log::Log;
use crate::qmp::SocketConnector;
use crate::real::{RealClock, RealConsole, RealFs, RealInteractive};
use cryptic_vaults_core::runner::SystemRunner;

/// The host for a real run: real processes, files, clock, terminal and QEMU socket.
pub fn real_host(session: Session, app_dir: &std::path::Path) -> Result<Arc<Host>, Error> {
    let paths = Paths::new(&session.user.home, app_dir);
    let fs = Arc::new(RealFs);
    let clock = Arc::new(RealClock::new());
    let log = Log::new(fs.clone(), clock.clone(), paths.log.clone());
    Ok(Arc::new(Host {
        runner: Arc::new(SystemRunner),
        interactive: Arc::new(RealInteractive),
        fs,
        qmp: Arc::new(SocketConnector {
            path: paths.qmp_socket.clone(),
        }),
        clock,
        console: Arc::new(RealConsole),
        session,
        paths,
        log,
    }))
}
