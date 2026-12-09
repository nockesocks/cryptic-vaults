//! The form dialog: inputs, masked passphrases with a strength meter, selects, checkboxes and a typed confirmation.
//! It owns what the user typed and says what to do next; drawing is `ui`, what a submit means is `actions`.
//!
//! A passphrase lives in a wiping buffer whose room is reserved up front, so typing never reallocates (a
//! reallocation would leave a copy behind). The meter reads it by reference; a submit hands it over as a `Secret`.

use cryptic_vaults_core::naming::{self, Verdict};
use cryptic_vaults_core::secret::Secret;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::cell::Cell;
use unicode_width::UnicodeWidthChar;
use zeroize::Zeroizing;

use crate::actions::Purpose;

/// Bytes reserved for a passphrase; typing or pasting more is refused (with a message) rather than moved to a new buffer.
pub const PASSWORD_CAPACITY: usize = 1024;
pub const PASSWORD_PLACEHOLDER: &str = "passphrase";
pub const MASK: char = '•';
pub const PW_MIN_CHARS: usize = 8;
pub const METER_CELLS: usize = 16;
pub const BITS_PER_CELL: u32 = 8;

pub fn err_pw_too_long() -> String {
    format!("passphrase too long (max {PASSWORD_CAPACITY} bytes)")
}
pub const ERR_PW_SHORT: &str = "passphrase must be at least 8 characters";
pub const ERR_PW_MISMATCH: &str = "passphrases do not match";
pub const ERR_PW_REQUIRED: &str = "passphrase required";
pub const ERR_MOUNTPOINT: &str = "mount point must be an absolute path, e.g. /mnt/usb";

/// Field keys the validation looks for.
pub const KEY_PW: &str = "pw";
pub const KEY_PW2: &str = "pw2";
pub const KEY_MOUNTPOINT: &str = "mountpoint";

/// One line of text being edited. The cursor is a byte offset on a character boundary.
pub struct LineEdit {
    text: Zeroizing<String>,
    cursor: usize,
    cap: Option<usize>,
    /// Something did not fit under `cap` and was refused (read and cleared by `take_overflow`).
    overflow: bool,
}

impl LineEdit {
    pub fn new(text: &str) -> LineEdit {
        LineEdit {
            text: Zeroizing::new(text.to_string()),
            cursor: text.len(),
            cap: None,
            overflow: false,
        }
    }

    /// An empty line with room for `PASSWORD_CAPACITY` bytes, never grown.
    pub fn password() -> LineEdit {
        LineEdit {
            text: Zeroizing::new(String::with_capacity(PASSWORD_CAPACITY)),
            cursor: 0,
            cap: Some(PASSWORD_CAPACITY),
            overflow: false,
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn char_count(&self) -> usize {
        self.text.chars().count()
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// Hands the text over (its own buffer, no copy) and leaves the line empty.
    pub fn take(&mut self) -> String {
        self.cursor = 0;
        std::mem::take(&mut *self.text)
    }

    pub fn insert(&mut self, c: char) {
        if c.is_control() {
            return;
        }
        if self.exceeds(c.len_utf8()) {
            self.overflow = true;
            return;
        }
        self.text.insert(self.cursor, c);
        self.cursor += c.len_utf8();
    }

    fn exceeds(&self, extra: usize) -> bool {
        self.cap.is_some_and(|cap| self.text.len() + extra > cap)
    }

    /// Inserts pasted text: control characters (a trailing newline) are dropped. Text that would not fit is
    /// refused whole, never cut short: a shortened passphrase would be a different one.
    pub fn insert_str(&mut self, s: &str) {
        let kept: usize = s
            .chars()
            .filter(|c| !c.is_control())
            .map(char::len_utf8)
            .sum();
        if self.exceeds(kept) {
            self.overflow = true;
            return;
        }
        for c in s.chars() {
            self.insert(c);
        }
    }

    /// Whether something was refused for lack of room since the last call.
    pub fn take_overflow(&mut self) -> bool {
        std::mem::take(&mut self.overflow)
    }

    pub fn backspace(&mut self) {
        if let Some(c) = self.text[..self.cursor].chars().next_back() {
            self.cursor -= c.len_utf8();
            self.text.remove(self.cursor);
        }
    }

    pub fn delete(&mut self) {
        if self.cursor < self.text.len() {
            self.text.remove(self.cursor);
        }
    }

    pub fn left(&mut self) {
        if let Some(c) = self.text[..self.cursor].chars().next_back() {
            self.cursor -= c.len_utf8();
        }
    }

    pub fn right(&mut self) {
        if let Some(c) = self.text[self.cursor..].chars().next() {
            self.cursor += c.len_utf8();
        }
    }

    pub fn home(&mut self) {
        self.cursor = 0;
    }

    pub fn end(&mut self) {
        self.cursor = self.text.len();
    }

    /// Handles an editing key; false when the key is not one.
    pub fn key(&mut self, code: KeyCode) -> bool {
        match code {
            KeyCode::Char(c) => self.insert(c),
            KeyCode::Backspace => self.backspace(),
            KeyCode::Delete => self.delete(),
            KeyCode::Left => self.left(),
            KeyCode::Right => self.right(),
            KeyCode::Home => self.home(),
            KeyCode::End => self.end(),
            _ => return false,
        }
        true
    }

    /// What to draw in a box `width` columns wide: the text (masked if asked), scrolled so the cursor shows,
    /// and the cursor's column. The text is shown as characters, never as bytes.
    pub fn view(&self, width: usize, masked: bool) -> (String, usize) {
        let shown = |c: char| if masked { MASK } else { c };
        let before: Vec<char> = self.text[..self.cursor].chars().map(shown).collect();
        let after: Vec<char> = self.text[self.cursor..].chars().map(shown).collect();
        let w = |cs: &[char]| cs.iter().map(|c| c.width().unwrap_or(0)).sum::<usize>();
        // Leave one column for the cursor at the end.
        let room = width.saturating_sub(1);
        let mut skip = 0;
        while w(&before[skip..]) > room && skip < before.len() {
            skip += 1;
        }
        let before = &before[skip..];
        let mut out: String = before.iter().collect();
        let col = w(before);
        let mut used = col;
        for c in &after {
            let cw = c.width().unwrap_or(0);
            if used + cw > width {
                break;
            }
            out.push(*c);
            used += cw;
        }
        (out, col)
    }
}

pub enum Kind {
    Input,
    Password {
        meter: bool,
    },
    Select {
        options: Vec<(String, String)>,
        index: usize,
    },
    Checkbox {
        on: bool,
    },
}

pub struct Field {
    pub key: &'static str,
    pub label: String,
    pub kind: Kind,
    pub edit: LineEdit,
}

impl Field {
    pub fn input(key: &'static str, label: &str, value: &str) -> Field {
        Field {
            key,
            label: label.to_string(),
            kind: Kind::Input,
            edit: LineEdit::new(value),
        }
    }

    pub fn password(key: &'static str, label: &str, meter: bool) -> Field {
        Field {
            key,
            label: label.to_string(),
            kind: Kind::Password { meter },
            edit: LineEdit::password(),
        }
    }

    /// `options` are (label, value); `default` is a value, the first option when it is not found.
    pub fn select(
        key: &'static str,
        label: &str,
        options: Vec<(String, String)>,
        default: &str,
    ) -> Field {
        let index = options.iter().position(|(_, v)| v == default).unwrap_or(0);
        Field {
            key,
            label: label.to_string(),
            kind: Kind::Select { options, index },
            edit: LineEdit::new(""),
        }
    }

    pub fn checkbox(key: &'static str, label: &str, on: bool) -> Field {
        Field {
            key,
            label: label.to_string(),
            kind: Kind::Checkbox { on },
            edit: LineEdit::new(""),
        }
    }

    pub fn is_text(&self) -> bool {
        matches!(self.kind, Kind::Input | Kind::Password { .. })
    }

    pub fn is_password(&self) -> bool {
        matches!(self.kind, Kind::Password { .. })
    }

    /// The label of the chosen option of a select.
    pub fn choice_label(&self) -> Option<&str> {
        match &self.kind {
            Kind::Select { options, index } => options.get(*index).map(|(l, _)| l.as_str()),
            _ => None,
        }
    }

    fn cycle(&mut self, delta: isize) {
        if let Kind::Select { options, index } = &mut self.kind {
            if !options.is_empty() {
                let n = options.len() as isize;
                *index = (*index as isize + delta).rem_euclid(n) as usize;
            }
        }
    }
}

/// The confirmation field: the text to type before OK works.
pub struct Confirm {
    pub expected: String,
    pub edit: LineEdit,
}

/// A line of the red warning block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WarnLine {
    pub text: String,
    pub bold: bool,
}

impl WarnLine {
    pub fn plain(text: impl Into<String>) -> WarnLine {
        WarnLine {
            text: text.into(),
            bold: false,
        }
    }

    pub fn bold(text: impl Into<String>) -> WarnLine {
        WarnLine {
            text: text.into(),
            bold: true,
        }
    }
}

/// What the user typed, by field key.
pub enum Value {
    Text(String),
    Secret(Secret),
    Choice(String),
    Flag(bool),
}

pub struct Values(Vec<(&'static str, Value)>);

impl Values {
    pub fn text(&self, key: &str) -> &str {
        self.0
            .iter()
            .find_map(|(k, v)| match v {
                Value::Text(t) if *k == key => Some(t.as_str()),
                _ => None,
            })
            .unwrap_or("")
    }

    pub fn choice(&self, key: &str) -> &str {
        self.0
            .iter()
            .find_map(|(k, v)| match v {
                Value::Choice(c) if *k == key => Some(c.as_str()),
                _ => None,
            })
            .unwrap_or("")
    }

    pub fn flag(&self, key: &str) -> bool {
        self.0
            .iter()
            .any(|(k, v)| *k == key && matches!(v, Value::Flag(true)))
    }

    pub fn has(&self, key: &str) -> bool {
        self.0.iter().any(|(k, _)| *k == key)
    }

    /// Takes a passphrase out (once).
    pub fn secret(&mut self, key: &str) -> Option<Secret> {
        let at = self
            .0
            .iter()
            .position(|(k, v)| *k == key && matches!(v, Value::Secret(_)))?;
        match self.0.remove(at).1 {
            Value::Secret(s) => Some(s),
            _ => None,
        }
    }

    /// Whether the passphrase field was filled (without taking it).
    pub fn secret_filled(&self, key: &str) -> bool {
        self.0
            .iter()
            .any(|(k, v)| *k == key && matches!(v, Value::Secret(s) if !s.is_empty()))
    }

    /// Whether two passphrase fields hold the same bytes.
    pub fn secrets_equal(&self, a: &str, b: &str) -> bool {
        let find = |key: &str| {
            self.0.iter().find_map(|(k, v)| match v {
                Value::Secret(s) if *k == key => Some(s.as_bytes()),
                _ => None,
            })
        };
        matches!((find(a), find(b)), (Some(x), Some(y)) if x == y)
    }

    /// How many characters a passphrase field holds.
    pub fn secret_chars(&self, key: &str) -> usize {
        self.0
            .iter()
            .find_map(|(k, v)| match v {
                Value::Secret(s) if *k == key => {
                    Some(String::from_utf8_lossy(s.as_bytes()).chars().count())
                }
                _ => None,
            })
            .unwrap_or(0)
    }
}

/// What a key or click did to the form.
pub enum Outcome {
    Pending,
    Cancel,
    Submit(Values),
}

/// Where the focus can be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    Field(usize),
    Confirm,
    Cancel,
    Ok,
}

/// The strength meter of a passphrase field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Meter {
    pub bits: u32,
    pub verdict: Verdict,
    /// How many of the `METER_CELLS` cells are filled.
    pub filled: usize,
}

impl Meter {
    pub fn bar(&self) -> String {
        let filled = self.filled.min(METER_CELLS);
        format!("{}{}", "█".repeat(filled), "░".repeat(METER_CELLS - filled))
    }
}

pub struct Form {
    pub title: String,
    pub warning: Vec<WarnLine>,
    pub note: String,
    pub fields: Vec<Field>,
    pub confirm: Option<Confirm>,
    pub ok_label: String,
    pub danger: bool,
    /// The red `⚠` line inside the form.
    pub error: String,
    /// Index into `slots()`.
    pub focus: usize,
    /// First visible content row; `ui` keeps the focused row in view.
    pub scroll: Cell<usize>,
    /// The focus the scroll last followed: scrolling by hand is not pulled back until the focus moves.
    pub seen_focus: Cell<usize>,
    /// What a submit means.
    pub purpose: Purpose,
}

impl Form {
    pub fn new(title: &str, purpose: Purpose, fields: Vec<Field>) -> Form {
        let mut form = Form {
            title: title.to_string(),
            warning: Vec::new(),
            note: String::new(),
            fields,
            confirm: None,
            ok_label: "Apply".to_string(),
            danger: false,
            error: String::new(),
            focus: 0,
            scroll: Cell::new(0),
            seen_focus: Cell::new(usize::MAX),
            purpose,
        };
        form.focus = form.first_input();
        form
    }

    /// The first input is focused when the form opens (the confirmation counts, once it is added).
    fn first_input(&self) -> usize {
        self.fields
            .iter()
            .position(Field::is_text)
            .or_else(|| self.confirm.as_ref().map(|_| self.fields.len()))
            .unwrap_or(0)
    }

    pub fn warning(mut self, lines: Vec<WarnLine>) -> Form {
        self.warning = lines;
        self
    }

    pub fn note(mut self, note: &str) -> Form {
        self.note = note.to_string();
        self
    }

    pub fn confirm(mut self, expected: &str) -> Form {
        self.confirm = Some(Confirm {
            expected: expected.to_string(),
            edit: LineEdit::new(""),
        });
        self.focus = self.first_input();
        self
    }

    pub fn ok(mut self, label: &str, danger: bool) -> Form {
        self.ok_label = label.to_string();
        self.danger = danger;
        self
    }

    pub fn error(mut self, error: &str) -> Form {
        self.error = error.to_string();
        self
    }

    pub fn slots(&self) -> Vec<Slot> {
        let mut s: Vec<Slot> = (0..self.fields.len()).map(Slot::Field).collect();
        if self.confirm.is_some() {
            s.push(Slot::Confirm);
        }
        s.push(Slot::Cancel);
        s.push(Slot::Ok);
        s
    }

    pub fn focused(&self) -> Slot {
        self.slots()
            .get(self.focus)
            .copied()
            .unwrap_or(Slot::Cancel)
    }

    /// OK works once the confirmation (if any) has been typed.
    pub fn ok_enabled(&self) -> bool {
        self.confirm
            .as_ref()
            .is_none_or(|c| c.edit.text().trim() == c.expected)
    }

    fn field(&self, key: &str) -> Option<&Field> {
        self.fields.iter().find(|f| f.key == key)
    }

    /// The meter of the `pw` field, when it has one and something is typed.
    pub fn meter(&self) -> Option<Meter> {
        let f = self.field(KEY_PW)?;
        if !matches!(f.kind, Kind::Password { meter: true }) || f.edit.is_empty() {
            return None;
        }
        let (bits, verdict) = naming::strength(f.edit.text());
        Some(Meter {
            bits,
            verdict,
            filled: (bits / BITS_PER_CELL) as usize,
        })
    }

    pub fn set_focus(&mut self, slot: Slot) {
        if let Some(i) = self.slots().iter().position(|s| *s == slot) {
            self.focus = i;
        }
    }

    fn step_focus(&mut self, delta: isize) {
        let n = self.slots().len() as isize;
        self.focus = (self.focus as isize + delta).rem_euclid(n) as usize;
    }

    fn edit_mut(&mut self) -> Option<&mut LineEdit> {
        match self.focused() {
            Slot::Field(i) if self.fields.get(i)?.is_text() => Some(&mut self.fields[i].edit),
            Slot::Confirm => self.confirm.as_mut().map(|c| &mut c.edit),
            _ => None,
        }
    }

    /// The text line of a text slot (for drawing it and its cursor).
    pub fn edit_of(&self, slot: Slot) -> Option<&LineEdit> {
        match slot {
            Slot::Field(i) => self.fields.get(i).filter(|f| f.is_text()).map(|f| &f.edit),
            Slot::Confirm => self.confirm.as_ref().map(|c| &c.edit),
            _ => None,
        }
    }

    pub fn paste(&mut self, text: &str) {
        self.clear_too_long();
        let refused = self.edit_mut().is_some_and(|edit| {
            edit.insert_str(text);
            edit.take_overflow()
        });
        if refused {
            self.error = err_pw_too_long();
        }
    }

    fn clear_too_long(&mut self) {
        if self.error == err_pw_too_long() {
            self.error.clear();
        }
    }

    fn toggle(&mut self, i: usize) {
        match self.fields.get_mut(i).map(|f| &mut f.kind) {
            Some(Kind::Checkbox { on }) => *on = !*on,
            Some(Kind::Select { .. }) => self.fields[i].cycle(1),
            _ => {}
        }
    }

    pub fn key(&mut self, k: KeyEvent) -> Outcome {
        if k.modifiers.contains(KeyModifiers::CONTROL) {
            return Outcome::Pending;
        }
        match k.code {
            KeyCode::Esc => return Outcome::Cancel,
            KeyCode::Tab | KeyCode::Down => return self.moved(1),
            KeyCode::BackTab | KeyCode::Up => return self.moved(-1),
            _ => {}
        }
        match self.focused() {
            Slot::Cancel => match k.code {
                KeyCode::Enter | KeyCode::Char(' ') => Outcome::Cancel,
                _ => Outcome::Pending,
            },
            Slot::Ok => match k.code {
                KeyCode::Enter | KeyCode::Char(' ') => self.submit(),
                _ => Outcome::Pending,
            },
            Slot::Field(i) if !self.fields[i].is_text() => {
                match (&self.fields[i].kind, k.code) {
                    (Kind::Checkbox { .. }, KeyCode::Char(' ') | KeyCode::Enter) => self.toggle(i),
                    (Kind::Select { .. }, KeyCode::Left) => self.fields[i].cycle(-1),
                    (Kind::Select { .. }, KeyCode::Right | KeyCode::Char(' ')) => {
                        self.fields[i].cycle(1)
                    }
                    (Kind::Select { .. }, KeyCode::Enter) => return self.moved(1),
                    _ => {}
                }
                Outcome::Pending
            }
            _ => {
                if k.code == KeyCode::Enter {
                    return if self.ok_enabled() {
                        self.submit()
                    } else {
                        self.moved(1)
                    };
                }
                self.clear_too_long();
                let refused = self.edit_mut().is_some_and(|edit| {
                    edit.key(k.code);
                    edit.take_overflow()
                });
                if refused {
                    self.error = err_pw_too_long();
                }
                Outcome::Pending
            }
        }
    }

    fn moved(&mut self, delta: isize) -> Outcome {
        self.step_focus(delta);
        Outcome::Pending
    }

    /// A click on a slot: focuses it, toggles a checkbox or select, presses a button.
    pub fn click(&mut self, slot: Slot) -> Outcome {
        self.set_focus(slot);
        match slot {
            Slot::Cancel => Outcome::Cancel,
            Slot::Ok => self.submit(),
            Slot::Field(i) => {
                self.toggle(i);
                if let Some(edit) = self.edit_mut() {
                    edit.end();
                }
                Outcome::Pending
            }
            Slot::Confirm => Outcome::Pending,
        }
    }

    /// Checks the form and, when it is fine, hands the values over (passphrases leave as `Secret`s).
    /// A problem is shown inside the form and the form stays open. A disabled OK does nothing.
    pub fn submit(&mut self) -> Outcome {
        if !self.ok_enabled() {
            return Outcome::Pending;
        }
        if let Some(error) = self.problem() {
            self.error = error.to_string();
            return Outcome::Pending;
        }
        let mut out: Vec<(&'static str, Value)> = Vec::new();
        for f in &mut self.fields {
            let value = match &f.kind {
                Kind::Input => Value::Text(f.edit.text().to_string()),
                Kind::Password { .. } => Value::Secret(Secret::from_string(f.edit.take())),
                Kind::Select { options, index } => Value::Choice(
                    options
                        .get(*index)
                        .map(|(_, v)| v.clone())
                        .unwrap_or_default(),
                ),
                Kind::Checkbox { on } => Value::Flag(*on),
            };
            out.push((f.key, value));
        }
        Outcome::Submit(Values(out))
    }

    /// The first thing wrong with what was typed, in the Python app's order and words.
    fn problem(&self) -> Option<&'static str> {
        if let (Some(pw), Some(pw2)) = (self.field(KEY_PW), self.field(KEY_PW2)) {
            if pw.edit.char_count() < PW_MIN_CHARS {
                return Some(ERR_PW_SHORT);
            }
            if pw.edit.text() != pw2.edit.text() {
                return Some(ERR_PW_MISMATCH);
            }
        } else if self.field(KEY_PW).is_some_and(|f| f.edit.is_empty()) {
            return Some(ERR_PW_REQUIRED);
        }
        if let Some(mp) = self.field(KEY_MOUNTPOINT) {
            if !mp.edit.text().trim().starts_with('/') {
                return Some(ERR_MOUNTPOINT);
            }
        }
        None
    }
}

/// Shows no content: a form holds passphrases.
impl std::fmt::Debug for Form {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Form(..)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(form: &mut Form, code: KeyCode) -> Outcome {
        form.key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    fn type_text(form: &mut Form, text: &str) {
        for c in text.chars() {
            press(form, KeyCode::Char(c));
        }
    }

    fn new_pw_form() -> Form {
        Form::new(
            "t",
            Purpose::Attach { attempt: 1 },
            vec![
                Field::password("pw", "New", true),
                Field::password("pw2", "Repeat", false),
            ],
        )
    }

    mod line_edit {
        use super::*;

        #[test]
        fn typing_moving_and_deleting_edit_in_place() {
            // Arrange
            let mut e = LineEdit::new("");
            // Act
            for c in "héllo".chars() {
                e.insert(c);
            }
            e.left();
            e.left();
            e.backspace();
            e.delete();
            // Assert
            assert_eq!(e.text(), "héo");
        }

        #[test]
        fn password_never_grows_past_its_reserved_room() {
            // Arrange
            let mut e = LineEdit::password();
            let room = e.text.capacity();
            e.insert_str(&"a".repeat(PASSWORD_CAPACITY - 1));
            // Act
            e.insert('é');
            e.insert('b');
            // Assert
            assert_eq!(e.text().len(), PASSWORD_CAPACITY);
            assert_eq!(e.text.capacity(), room);
            assert!(e.take_overflow());
        }

        #[test]
        fn a_paste_that_does_not_fit_is_refused_whole_and_flags_overflow() {
            // Arrange
            let mut e = LineEdit::password();
            e.insert_str("abc");
            // Act
            e.insert_str(&"a".repeat(PASSWORD_CAPACITY));
            // Assert
            assert_eq!(e.text(), "abc");
            assert!(e.take_overflow() && !e.take_overflow());
        }

        #[test]
        fn control_characters_in_a_paste_are_dropped() {
            // Arrange
            let mut e = LineEdit::new("");
            // Act
            e.insert_str("abc\r\ndef\t\u{7}");
            // Assert
            assert_eq!(e.text(), "abcdef");
        }

        #[test]
        fn take_hands_over_the_text_and_empties_the_line() {
            // Arrange
            let mut e = LineEdit::new("secret");
            // Act
            let taken = e.take();
            // Assert
            assert_eq!((taken.as_str(), e.is_empty()), ("secret", true));
        }

        #[test]
        fn view_scrolls_to_keep_the_cursor_in_the_box() {
            // Arrange
            let e = LineEdit::new("abcdefghij");
            // Act
            let (shown, col) = e.view(5, false);
            // Assert
            assert_eq!(shown, "ghij");
            assert_eq!(col, 4);
        }

        #[test]
        fn masked_view_shows_dots_not_text() {
            // Arrange
            let e = LineEdit::new("abc");
            // Act
            let (shown, _) = e.view(10, true);
            // Assert
            assert_eq!(shown, "•••");
        }
    }

    mod meter {
        use super::*;

        #[test]
        fn empty_passphrase_has_no_meter() {
            assert!(new_pw_form().meter().is_none());
        }

        #[test]
        fn nometer_field_has_none() {
            // Arrange
            let mut f = Form::new(
                "t",
                Purpose::Attach { attempt: 1 },
                vec![Field::password("pw", "P", false)],
            );
            // Act
            type_text(&mut f, "correct horse battery");
            // Assert
            assert!(f.meter().is_none());
        }

        #[test]
        fn eight_lowercase_letters_is_weak_with_a_short_bar() {
            // Arrange
            let mut f = new_pw_form();
            // Act
            type_text(&mut f, "abcdefgh");
            let m = f.meter().unwrap();
            // Assert: 8 * log2(26) = 37 bits, 4 of 16 cells
            assert_eq!((m.bits, m.verdict, m.filled), (37, Verdict::Weak, 4));
            assert_eq!(m.bar(), "████░░░░░░░░░░░░");
        }

        #[test]
        fn long_mixed_passphrase_is_strong_and_the_bar_is_full() {
            // Arrange
            let mut f = new_pw_form();
            // Act
            type_text(&mut f, "Correct-Horse-Battery-Staple-9");
            let m = f.meter().unwrap();
            // Assert
            assert_eq!(m.verdict, Verdict::Strong);
            assert_eq!(m.bar(), "█".repeat(16));
        }
    }

    mod submit {
        use super::*;

        #[test]
        fn short_passphrase_is_refused_first() {
            // Arrange
            let mut f = new_pw_form();
            type_text(&mut f, "short");
            // Act
            let out = f.submit();
            // Assert
            assert!(matches!(out, Outcome::Pending));
            assert_eq!(f.error, ERR_PW_SHORT);
        }

        #[test]
        fn mismatch_is_refused_after_the_length_check() {
            // Arrange
            let mut f = new_pw_form();
            type_text(&mut f, "long enough one");
            press(&mut f, KeyCode::Tab);
            type_text(&mut f, "long enough two");
            // Act
            let out = f.submit();
            // Assert
            assert!(matches!(out, Outcome::Pending));
            assert_eq!(f.error, ERR_PW_MISMATCH);
        }

        #[test]
        fn single_empty_passphrase_is_required() {
            // Arrange
            let mut f = Form::new(
                "t",
                Purpose::Attach { attempt: 1 },
                vec![Field::password("pw", "P", false)],
            );
            // Act
            let out = f.submit();
            // Assert
            assert!(matches!(out, Outcome::Pending));
            assert_eq!(f.error, ERR_PW_REQUIRED);
        }

        #[test]
        fn relative_mount_point_is_refused() {
            // Arrange
            let mut f = Form::new(
                "t",
                Purpose::Attach { attempt: 1 },
                vec![Field::input("mountpoint", "At", "  mnt/usb")],
            );
            // Act
            let out = f.submit();
            // Assert
            assert!(matches!(out, Outcome::Pending));
            assert_eq!(f.error, ERR_MOUNTPOINT);
        }

        #[test]
        fn good_values_leave_with_secrets_and_the_form_is_emptied() {
            // Arrange
            let mut f = Form::new(
                "t",
                Purpose::Attach { attempt: 1 },
                vec![
                    Field::input("file", "F", "/a"),
                    Field::password("pw", "P", false),
                    Field::checkbox("keep", "K", true),
                    Field::select(
                        "fs",
                        "S",
                        vec![("ext4".into(), "ext4".into()), ("xfs".into(), "xfs".into())],
                        "xfs",
                    ),
                ],
            );
            f.set_focus(Slot::Field(1));
            type_text(&mut f, "hunter22");
            // Act
            let Outcome::Submit(mut v) = f.submit() else {
                panic!("not submitted");
            };
            // Assert
            assert_eq!(v.text("file"), "/a");
            assert!(v.flag("keep"));
            assert_eq!(v.choice("fs"), "xfs");
            assert_eq!(v.secret("pw").unwrap().as_bytes(), b"hunter22");
            assert!(f.fields[1].edit.is_empty());
        }
    }

    mod confirm {
        use super::*;

        fn danger() -> Form {
            Form::new(
                "t",
                Purpose::Attach { attempt: 1 },
                vec![Field::input("label", "L", "x")],
            )
            .confirm("/dev/sdb")
            .ok("Wipe", true)
        }

        #[test]
        fn ok_waits_for_the_exact_text_trimmed() {
            // Arrange
            let mut f = danger();
            let before = f.ok_enabled();
            f.set_focus(Slot::Confirm);
            // Act
            type_text(&mut f, "/dev/sd");
            let partial = f.ok_enabled();
            type_text(&mut f, "b  ");
            // Assert
            assert_eq!((before, partial, f.ok_enabled()), (false, false, true));
        }

        #[test]
        fn disabled_ok_does_nothing_and_enter_moves_on() {
            // Arrange
            let mut f = danger();
            // Act
            let click = f.click(Slot::Ok);
            f.set_focus(Slot::Field(0));
            let enter = press(&mut f, KeyCode::Enter);
            // Assert
            assert!(matches!(click, Outcome::Pending));
            assert!(matches!(enter, Outcome::Pending));
            assert_eq!(f.focused(), Slot::Confirm);
        }

        #[test]
        fn enter_in_the_confirm_field_submits_once_it_matches() {
            // Arrange
            let mut f = danger();
            f.set_focus(Slot::Confirm);
            type_text(&mut f, "/dev/sdb");
            // Act
            let out = press(&mut f, KeyCode::Enter);
            // Assert
            assert!(matches!(out, Outcome::Submit(_)));
        }
    }

    mod keys {
        use super::*;

        #[test]
        fn tab_and_shift_tab_cycle_through_fields_and_buttons() {
            // Arrange
            let mut f = new_pw_form();
            // Act
            let mut seen = vec![f.focused()];
            for _ in 0..4 {
                press(&mut f, KeyCode::Tab);
                seen.push(f.focused());
            }
            press(&mut f, KeyCode::BackTab);
            // Assert
            assert_eq!(
                seen,
                [
                    Slot::Field(0),
                    Slot::Field(1),
                    Slot::Cancel,
                    Slot::Ok,
                    Slot::Field(0)
                ]
            );
            assert_eq!(f.focused(), Slot::Ok);
        }

        #[test]
        fn esc_cancels() {
            assert!(matches!(
                press(&mut new_pw_form(), KeyCode::Esc),
                Outcome::Cancel
            ));
        }

        #[test]
        fn select_cycles_with_arrows_and_wraps() {
            // Arrange
            let mut f = Form::new(
                "t",
                Purpose::Attach { attempt: 1 },
                vec![Field::select(
                    "m",
                    "M",
                    vec![("A".into(), "a".into()), ("B".into(), "b".into())],
                    "a",
                )],
            );
            // Act
            press(&mut f, KeyCode::Right);
            press(&mut f, KeyCode::Right);
            press(&mut f, KeyCode::Left);
            let Outcome::Submit(v) = f.submit() else {
                panic!()
            };
            // Assert
            assert_eq!(v.choice("m"), "b");
        }

        #[test]
        fn space_toggles_a_checkbox() {
            // Arrange
            let mut f = Form::new(
                "t",
                Purpose::Attach { attempt: 1 },
                vec![Field::checkbox("k", "K", false)],
            );
            // Act
            press(&mut f, KeyCode::Char(' '));
            let Outcome::Submit(v) = f.submit() else {
                panic!()
            };
            // Assert
            assert!(v.flag("k"));
        }

        #[test]
        fn first_text_field_has_the_focus_on_open() {
            // Arrange / Act
            let f = Form::new(
                "t",
                Purpose::Attach { attempt: 1 },
                vec![
                    Field::select("s", "S", vec![("A".into(), "a".into())], "a"),
                    Field::input("i", "I", ""),
                ],
            );
            // Assert
            assert_eq!(f.focused(), Slot::Field(1));
        }

        #[test]
        fn paste_goes_into_the_focused_field_only() {
            // Arrange
            let mut f = new_pw_form();
            // Act
            f.paste("pasted\n");
            // Assert
            assert_eq!(f.fields[0].edit.text(), "pasted");
            assert!(f.fields[1].edit.is_empty());
        }
    }

    mod too_long_passphrase {
        use super::*;

        #[test]
        fn typing_past_the_capacity_shows_the_error_in_the_form() {
            // Arrange
            let mut f = new_pw_form();
            type_text(&mut f, &"a".repeat(PASSWORD_CAPACITY));
            // Act
            type_text(&mut f, "b");
            // Assert
            assert_eq!(f.error, "passphrase too long (max 1024 bytes)");
            assert_eq!(f.fields[0].edit.text().len(), PASSWORD_CAPACITY);
        }

        #[test]
        fn a_paste_past_the_capacity_shows_the_error_and_adds_nothing() {
            // Arrange
            let mut f = new_pw_form();
            f.paste("abc");
            // Act
            f.paste(&"x".repeat(PASSWORD_CAPACITY));
            // Assert
            assert_eq!(f.error, "passphrase too long (max 1024 bytes)");
            assert_eq!(f.fields[0].edit.text(), "abc");
        }

        #[test]
        fn the_next_key_that_fits_clears_the_error() {
            // Arrange
            let mut f = new_pw_form();
            f.paste(&"x".repeat(PASSWORD_CAPACITY + 1));
            // Act
            press(&mut f, KeyCode::Char('a'));
            // Assert
            assert!(f.error.is_empty());
            assert_eq!(f.fields[0].edit.text(), "a");
        }
    }
}
