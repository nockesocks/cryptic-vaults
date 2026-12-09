//! Cryptic Vaults core: every rule and every system call of the app, with no terminal code.
//! Outside access goes through `runner::Runner` (processes) and `sys::Sys` (files), so tests script both.

pub mod config;
pub mod ctx;
pub mod details;
pub mod device;
pub mod error;
pub mod guard;
pub mod links;
pub mod mac;
pub mod naming;
pub mod ops;
pub mod runner;
pub mod secret;
pub mod settings;
pub mod sys;
pub mod tasks;
pub mod user;
pub mod volume;
