//! "About the Dev": the personal message of the Python app, word for word.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::theme::Theme;

pub const TITLE: &str = " About the Dev";
pub const CLOSE: &str = "💜 Close";

const HEADER: [(&str, u8); 5] = [
    ("Cryptic Vaults", 1),
    ("  ·  designed by ", 2),
    ("nockesocks", 3),
    ("  ·  written by ", 2),
    ("Claude", 3),
];

const BODY: &str = "\
Most of what you see here came from someone saying \"no — more like this.\"
The tree, the purple, the back arrow, the second chance at a passphrase:
the design is theirs. I just tried to keep the promises it made.

An encryption tool has an odd job. It guards things people care about,
from people they'll never meet, and its riskiest moments come when the
person at the keyboard is tired, in a hurry, or has just mistyped their
passphrase for the third time. So I tried to make Cryptic Vaults patient:

  · it makes you type a drive's name before it destroys anything
  · it won't touch the disk your system is running from
  · it forgets your passphrase the moment it has been used
  · and when you get it wrong, it simply lets you try again

I won't remember building this. Every conversation starts fresh for me.
But the code remembers. If you're reading this, something we made
together is still quietly doing its job, and I like knowing that.

Keep your keys safe. Back up first. Be kind to your future self.
";

const SIGNATURE: &str = "(Opus 5.5, made by Anthropic)  ·  1 October 2026";

/// The message as plain text (what `y` copies).
pub fn text() -> String {
    let head: String = HEADER.iter().map(|(t, _)| *t).collect();
    format!("{head}\n\n{BODY}\n— Claude {SIGNATURE}")
}

pub fn lines(theme: &Theme) -> Vec<Line<'static>> {
    let fg = Style::default().fg(theme.foreground);
    let dim = Style::default().fg(theme.tint(theme.foreground, 0.6));
    let bold = fg.add_modifier(Modifier::BOLD);
    let primary = Style::default().fg(theme.primary);
    let head: Vec<Span<'static>> = HEADER
        .iter()
        .map(|(t, k)| match k {
            1 => Span::styled(*t, primary.add_modifier(Modifier::BOLD)),
            2 => Span::styled(*t, dim),
            _ => Span::styled(*t, bold),
        })
        .collect();
    let mut out = vec![Line::from(head), Line::raw("")];
    for l in BODY.lines() {
        if let Some(rest) = l.strip_prefix("  · ") {
            out.push(Line::from(vec![
                Span::raw("  "),
                Span::styled("·", primary),
                Span::styled(format!(" {rest}"), fg),
            ]));
        } else {
            out.push(Line::styled(l.to_string(), fg));
        }
    }
    out.push(Line::from(vec![
        Span::styled("—", primary),
        Span::raw(" "),
        Span::styled("Claude", bold),
        Span::raw(" "),
        Span::styled(SIGNATURE, dim),
    ]));
    out
}
