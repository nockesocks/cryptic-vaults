//! The container's side of the macOS bridge: files the wrapper reads and writes, and Samba.

pub mod bridge;

pub use bridge::{
    busy, facts, mac_drive, mac_share, parse_drives, Bridge, MacDrive, MacFacts, MacPaths,
    MacShares, RequestValue, Where,
};
