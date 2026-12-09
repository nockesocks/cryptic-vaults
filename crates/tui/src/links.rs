//! Opening a link in the user's own browser (the app never goes online itself). The core does the opening
//! (`CoreLinks`); tests use a recording fake.

use std::sync::{Arc, Mutex};

use cryptic_vaults_core::links::{open_url, LinkHost};
use cryptic_vaults_core::mac::Bridge;

use crate::mac_link::MacSender;
use cryptic_vaults_core::runner::Runner;
use cryptic_vaults_core::user::User;

pub use cryptic_vaults_core::links::OPENING;

/// What to tell the user after asking to open `url` and failing.
pub fn open_yourself(url: &str) -> String {
    format!("open this in your browser: {url}")
}

pub trait Links {
    /// Asks for `url` to open; returns what to tell the user.
    fn open_url(&self, url: &str) -> String;
}

/// Opens nothing: says where the link is, so the user can open it themselves.
pub struct NoLinks;

impl Links for NoLinks {
    fn open_url(&self, url: &str) -> String {
        open_yourself(url)
    }
}

/// The real links: `xdg-open` as the invoking user on Linux (one detached start, so the UI thread may call it);
/// on a Mac the request file is written by the wrapper link's worker thread, never on the UI thread.
pub struct CoreLinks {
    pub runner: Arc<dyn Runner>,
    pub bridge: Bridge,
    pub user: User,
    pub macos: bool,
    /// The Mac worker (`Some` on a Mac).
    pub mac: Option<MacSender>,
}

impl Links for CoreLinks {
    fn open_url(&self, url: &str) -> String {
        if let (true, Some(mac)) = (self.macos, &self.mac) {
            mac.open_url(url);
            return OPENING.to_string();
        }
        let host = LinkHost::detect(&self.user, self.macos);
        open_url(self.runner.as_ref(), &self.bridge, &host, url)
    }
}

/// Records the links asked for; clones share the record.
#[derive(Clone, Default)]
pub struct FakeLinks {
    pub opened: Arc<Mutex<Vec<String>>>,
}

impl FakeLinks {
    pub fn all(&self) -> Vec<String> {
        self.opened.lock().map(|o| o.clone()).unwrap_or_default()
    }
}

impl Links for FakeLinks {
    fn open_url(&self, url: &str) -> String {
        if let Ok(mut o) = self.opened.lock() {
            o.push(url.to_string());
        }
        OPENING.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    mod fake_links {
        use super::*;

        #[test]
        fn records_the_url_and_says_it_is_opening() {
            // Arrange
            let links = FakeLinks::default();
            // Act
            let said = links.open_url("https://a.b");
            // Assert
            assert_eq!(
                (said.as_str(), links.all()),
                (OPENING, vec!["https://a.b".to_string()])
            );
        }
    }
}
