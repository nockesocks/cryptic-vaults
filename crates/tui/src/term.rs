//! Terminal hygiene: the panic hook that gives the terminal back, and the flag the termination signals set.

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use crate::jobs;

/// Installs the panic hooks. A panic on a job thread is caught and reported to the user as a failed operation:
/// it neither prints nor calls `restore`. A panic anywhere else calls `restore` first, then prints.
/// Call it after the terminal is initialised.
pub fn install_panic_hooks(restore: fn()) {
    jobs::quiet_job_panics();
    let earlier = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if !jobs::in_job() {
            restore();
        }
        earlier(info);
    }));
}

/// A flag that SIGTERM and SIGHUP set; the event loop checks it and leaves cleanly.
pub fn termination_flag() -> std::io::Result<Arc<AtomicBool>> {
    let flag = Arc::new(AtomicBool::new(false));
    for signal in [signal_hook::consts::SIGTERM, signal_hook::consts::SIGHUP] {
        signal_hook::flag::register(signal, flag.clone())?;
    }
    Ok(flag)
}
