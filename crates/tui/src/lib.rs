//! Cryptic Vaults terminal app: `app` is the state machine, `ui` draws it, `jobs` keeps every slow call off the UI thread.

pub mod actions;
pub mod adapter;
pub mod app;
pub mod clip;
pub mod form;
pub mod jobs;
pub mod keys;
pub mod links;
pub mod mac_link;
pub mod mac_panel;
pub mod markdown;
pub mod panel;
pub mod quit_close;
pub mod screens;
pub mod source;
pub mod table;
pub mod task;
pub mod term;
pub mod theme;
pub mod toast;
pub mod ui;

/// The app version, shown in the top bar (one place: the workspace Cargo.toml).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
