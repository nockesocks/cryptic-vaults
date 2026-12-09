//! Toasts: short messages in the corner. The text is drawn verbatim and never parsed as markup (a `[m]` or a
//! drive named `[bad` is plain text). Clicking one copies it.

use std::time::{Duration, Instant};

use unicode_width::UnicodeWidthChar;

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);
pub const COPIED_TIMEOUT: Duration = Duration::from_secs(3);
pub const RESCAN_TIMEOUT: Duration = Duration::from_millis(1500);
pub const READONLY_TIMEOUT: Duration = Duration::from_secs(6);
/// Toasts that stay drawn at once; older ones are dropped.
pub const MAX_TOASTS: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Information,
    Warning,
    Error,
}

#[derive(Debug, Clone)]
pub struct Toast {
    pub id: u64,
    pub title: String,
    pub message: String,
    pub severity: Severity,
    born: Instant,
    timeout: Duration,
}

impl Toast {
    /// What a click copies: the title and message, or just the message when there is no title.
    pub fn copy_text(&self) -> String {
        if self.title.is_empty() {
            self.message.clone()
        } else {
            format!("{}\n{}", self.title, self.message)
        }
    }
}

#[derive(Debug, Default)]
pub struct Toasts {
    pub list: Vec<Toast>,
    next: u64,
}

impl Toasts {
    pub fn push(&mut self, message: &str, severity: Severity, timeout: Duration) {
        self.next += 1;
        self.list.push(Toast {
            id: self.next,
            title: String::new(),
            message: message.to_string(),
            severity,
            born: Instant::now(),
            timeout,
        });
        if self.list.len() > MAX_TOASTS {
            self.list.remove(0);
        }
    }

    /// Drops the toasts whose time is up at `now`.
    pub fn expire(&mut self, now: Instant) {
        self.list
            .retain(|t| now.saturating_duration_since(t.born) < t.timeout);
    }

    /// Removes and returns a toast.
    pub fn take(&mut self, id: u64) -> Option<Toast> {
        let at = self.list.iter().position(|t| t.id == id)?;
        Some(self.list.remove(at))
    }
}

/// Wraps text to `width` columns, at spaces where it can, inside words where it must. Spaces are kept as typed.
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut out = Vec::new();
    for line in text.split('\n') {
        let mut cur = String::new();
        let mut cur_w = 0;
        for word in line.split(' ') {
            let w: usize = word.chars().map(|c| c.width().unwrap_or(0)).sum();
            let sep = usize::from(!cur.is_empty() || cur_w > 0);
            if cur_w + sep + w <= width {
                if sep == 1 {
                    cur.push(' ');
                }
                cur.push_str(word);
                cur_w += sep + w;
                continue;
            }
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            let mut piece_w = 0;
            for c in word.chars() {
                let cw = c.width().unwrap_or(0);
                if piece_w + cw > width {
                    out.push(std::mem::take(&mut cur));
                    piece_w = 0;
                }
                cur.push(c);
                piece_w += cw;
            }
            cur_w = piece_w;
        }
        out.push(cur);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    mod wrap {
        use super::*;

        #[test]
        fn bracketed_text_is_kept_verbatim() {
            // Arrange
            let text = "mount it with [m] or [SWAP] [/] [bad";
            // Act
            let lines = wrap(text, 60);
            // Assert
            assert_eq!(lines, vec![text.to_string()]);
        }

        #[test]
        fn long_word_is_cut_at_the_width() {
            assert_eq!(wrap("abcdefgh", 3), vec!["abc", "def", "gh"]);
        }

        #[test]
        fn words_move_to_the_next_line() {
            assert_eq!(wrap("aa bb cc", 5), vec!["aa bb", "cc"]);
        }
    }

    mod expire {
        use super::*;

        #[test]
        fn toast_past_its_timeout_is_dropped() {
            // Arrange
            let mut t = Toasts::default();
            t.push("hi", Severity::Information, Duration::from_secs(1));
            // Act
            t.expire(Instant::now() + Duration::from_secs(2));
            // Assert
            assert!(t.list.is_empty());
        }
    }
}
