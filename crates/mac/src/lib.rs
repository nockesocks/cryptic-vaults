//! The Cryptic Vaults host wrapper for macOS. Docker on a Mac runs in a VM that cannot see the Mac's USB sticks,
//! so this program starts the VM (Colima, QEMU), plugs each external drive into it through QEMU's monitor, runs
//! the app in a container there, and mounts every drive the app unlocks in a folder on the Mac over SMB.
//!
//! It builds only on macOS.

#![cfg(target_os = "macos")]

pub mod access;
pub mod app;
pub mod bridge;
pub mod cli;
pub mod colima;
pub mod compose;
pub mod config;
pub mod diskutil;
pub mod error;
pub mod folder;
pub mod host;
pub mod hotplug;
pub mod identity;
pub mod ioreg;
pub mod log;
pub mod ports;
pub mod prefs;
pub mod qmp;
pub mod real;
pub mod requests;
pub mod session;
pub mod shares;
pub mod smb;
pub mod teardown;
pub mod wiring;

#[cfg(test)]
mod testkit;
