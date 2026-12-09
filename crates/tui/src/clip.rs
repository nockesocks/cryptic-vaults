//! The clipboard, behind a trait so tests never touch the real one.

use std::io::Write;
use std::sync::{Arc, Mutex};

use base64::Engine;

/// What OSC 52 carries at most; terminals drop more.
const MAX_BYTES: usize = 100_000;

/// The part of `text` that is sent: at most `MAX_BYTES`, cut on a character boundary.
pub fn capped(text: &str) -> &str {
    let mut end = text.len().min(MAX_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

pub trait Clipboard {
    fn copy(&mut self, text: &str);
}

/// OSC 52: asks the terminal to set its clipboard. Reaches it only if every multiplexer passes it on.
pub struct Osc52;

impl Clipboard for Osc52 {
    fn copy(&mut self, text: &str) {
        let encoded = base64::engine::general_purpose::STANDARD.encode(capped(text).as_bytes());
        let mut out = std::io::stdout();
        let _ = write!(out, "\x1b]52;c;{encoded}\x07");
        let _ = out.flush();
    }
}

/// Records what was copied (after the same cap as OSC 52); clones share the record.
#[derive(Clone, Default)]
pub struct FakeClipboard {
    pub copies: Arc<Mutex<Vec<String>>>,
}

impl FakeClipboard {
    pub fn all(&self) -> Vec<String> {
        self.copies.lock().map(|c| c.clone()).unwrap_or_default()
    }
}

impl Clipboard for FakeClipboard {
    fn copy(&mut self, text: &str) {
        if let Ok(mut c) = self.copies.lock() {
            c.push(capped(text).to_string());
        }
    }
}
