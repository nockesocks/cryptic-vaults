//! Quitting on a Mac: the container goes away with the app, so every drive is closed first (Linux leaves mounts
//! in place on purpose). The app asks `check` on a job thread; on `Next::Close` it opens its task screen titled
//! `TITLE` (closing by itself when done), runs `run` in it, and calls `after` with the result.

use cryptic_vaults_core::ctx::Ctx;
use cryptic_vaults_core::device::load_devices;
use cryptic_vaults_core::error::TaskError;
use cryptic_vaults_core::ops::Env;
use cryptic_vaults_core::runner::Runner;
use cryptic_vaults_core::sys::Sys;
use cryptic_vaults_core::tasks::{quit_close_all, quit_roots};

pub const TITLE: &str = "Closing your drives before quitting";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    /// Nothing is mounted or unlocked: leave at once.
    Exit,
    /// Close the drives first.
    Close,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum After {
    Exit,
    /// The close failed or was cancelled: stay, and rescan to show what is still open.
    Rescan,
}

/// Whether anything needs closing. Blocking (lsblk): a job thread only. An error is lsblk's own message; the app
/// shows it and stays.
pub fn check(runner: &dyn Runner, sys: &dyn Sys, macos: bool) -> Result<Next, String> {
    let (roots, _) = load_devices(runner, sys, macos).map_err(|e| format!("lsblk failed: {e}"))?;
    Ok(if quit_roots(&roots).is_empty() {
        Next::Exit
    } else {
        Next::Close
    })
}

/// The task body.
pub fn run(ctx: &Ctx, env: &Env) -> Result<(), TaskError> {
    quit_close_all(ctx, env)
}

/// What to do when the task screen ends: exit only when every drive closed.
pub fn after<T>(result: &Result<T, TaskError>) -> After {
    if result.is_ok() {
        After::Exit
    } else {
        After::Rescan
    }
}
