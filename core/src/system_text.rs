//! Text macOS types other than as key events (spec/input/keymaps.md#R74, #R104, #R106 to
//! #R110): Dictation, the Character Viewer's emoji and symbols (Control-Command-Space,
//! fn-E), the accent menu of a held letter, and what a system input method composes. The
//! front end turns the system's input methods on only while such text would be taken
//! ([`Editor::system_text_taken`]); text that arrives anyway (the Character Viewer types
//! into whatever has the keyboard) is refused with a word, never dropped.
//!
//! - **Committed text** ([`Editor::system_text`]) goes where typing goes: to the program
//!   of a terminal that has the keyboard, as its bytes; into a buffer in insert state (or
//!   any buffer with evil off) and a prompt, as the keys that type it, which the front end
//!   sends through its usual key path so that input methods, self-insert remaps and Lisp
//!   commands see them. In evil's normal state, on a page edom has the keyboard of, and
//!   while keys are pending, it is refused with [`SYSTEM_TEXT_REFUSED`]: text is never
//!   read as commands (dictated "dd" deletes no line).
//! - **Marked text** ([`Editor::system_preedit`]), what is being composed (the held letter,
//!   dictation's words as they are heard), is shown in the echo area until it is committed
//!   or taken back; it is not in the buffer meanwhile.
//! - **The accent menu replaces the held letter.** The letter was typed when its key went
//!   down; when the menu opens over it, the letter becomes the marked text, and the accent
//!   chosen replaces it. A preedit that starts as just the letter of the key still held,
//!   right after it was typed, is taken as that: the commit deletes the letter first.

use edom_protocol::{BufferId, KeyChord, NamedKey};

use crate::editor::Editor;

/// What the echo area says when text the system typed cannot be taken where the keyboard
/// is (spec/input/keymaps.md#R104).
pub const SYSTEM_TEXT_REFUSED: &str = "System text input is not supported here";

/// What the echo area shows before the text being composed.
pub const SYSTEM_PREEDIT_LABEL: &str = "Composing: ";

/// The most characters of committed text taken at once; the rest is dropped.
pub const SYSTEM_TEXT_MAX: usize = 64 * 1024;

#[derive(Debug, Default)]
pub(crate) struct SystemText {
    /// The marked text, while something is being composed.
    preedit: Option<String>,
    /// The letter the composition began over, which the commit replaces.
    replaces: Option<Replace>,
    /// Where the keys of the text committed last are being typed: they are typed only
    /// while it stays so (spec/input/keymaps.md#R112).
    typing: Option<Typing>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Typing {
    buffer: BufferId,
    /// The prompt's buffer, when the text goes into a prompt.
    prompt: Option<BufferId>,
    /// What to say once the keys are typed: what was not.
    note: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Replace {
    buffer: BufferId,
    letter: char,
    /// Point just after the letter, in a buffer edom edits; `None` in a terminal.
    point: Option<usize>,
}

/// Where committed text goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SystemTextOutcome {
    /// Sent to the program of the terminal that has the keyboard.
    Terminal(BufferId),
    /// To be typed: the front end sends these keys through its key path, in order.
    Keys(Vec<KeyChord>),
    /// Not taken here; the echo area says so.
    Refused,
}

impl Editor {
    // See spec/input/keymaps.md#R74 and #R106.
    /// Whether text the system types would be taken where the keyboard is now: a terminal
    /// that has the keyboard, or a buffer (a prompt's too) that is typed into (evil's
    /// insert state, or evil off), with no keys pending. Not a web page: a page's field
    /// that has the keyboard is WebKit's, which takes such text itself. The front end
    /// turns the system's input methods on only while this holds, so that a held `l` in
    /// normal state repeats rather than opening the accent menu.
    ///
    /// Never while a secret is typed (a secret prompt, a terminal's password read, a page's
    /// secret field: spec/input/keymaps.md#R111), and only where a letter typed would be
    /// inserted, not run as a command (dired's, magit's letters with evil off: #R113).
    pub fn system_text_taken(&self) -> bool {
        if self.system_secret_has_keys() {
            return false;
        }
        if self.terminal_keys_owner().is_some() {
            return true;
        }
        let buffer = self.current_buffer();
        !self.is_web_page(buffer)
            && !self.is_terminal(buffer)
            && self.pending.is_empty()
            && self.inserts_text()
            && ('a'..='z').all(|c| self.chord_self_inserts(buffer, KeyChord::char(c)))
    }

    /// Whether `chord` (RET, TAB) in `buffer` inserts what it names: a line break or a tab,
    /// not another command (spec/input/keymaps.md#R114).
    fn chord_inserts_itself(&self, buffer: BufferId, chord: KeyChord) -> bool {
        const INSERTING: &[&str] = &[
            "self-insert-command",
            "newline",
            "newline-and-indent",
            "electric-newline-and-maybe-indent",
            "evil-ret",
            "indent-for-tab-command",
            "tab-to-tab-stop",
            "insert-tab",
        ];
        if self.chord_self_inserts(buffer, chord) {
            return true;
        }
        match self.resolve(buffer, &[chord]) {
            crate::editor::Resolved::Command { command, .. } => {
                INSERTING.contains(&command.as_str())
            }
            _ => false,
        }
    }

    /// Whether a secret has the keyboard: a secret prompt, the terminal with the keyboard
    /// reading a password, a page's secret field (spec/input/keymaps.md#R111).
    fn system_secret_has_keys(&self) -> bool {
        self.minibuffer().is_some_and(|m| m.is_secret())
            || self
                .terminal_keys_owner()
                .is_some_and(|terminal| self.terminal_reads_secret(terminal))
            || self.web_secret_field_has_keys()
    }

    // See spec/input/keymaps.md#R104, #R107 and #R108.
    /// Text the system typed (`text`, committed). Sent to a terminal's program here;
    /// otherwise the keys that type it, for the front end to send through its key path,
    /// or refused with [`SYSTEM_TEXT_REFUSED`] in the echo area. A composition that began
    /// over a just-typed letter ([`Editor::system_preedit`]) deletes that letter first
    /// (`DEL`, or the byte 127 to a terminal). Line feeds are `RET`, tabs `TAB`; other
    /// control characters are dropped.
    pub fn system_text(&mut self, text: &str) -> SystemTextOutcome {
        let replaces = self.system_text.replaces.take();
        self.system_preedit_end();
        if text.is_empty() {
            return SystemTextOutcome::Keys(Vec::new());
        }
        if !self.system_text_taken() {
            self.set_message(SYSTEM_TEXT_REFUSED);
            return SystemTextOutcome::Refused;
        }
        let mut text: String = text.chars().take(SYSTEM_TEXT_MAX).collect();
        // Every character is typed, never run: a letter, a digit, a mark, a symbol or a
        // space bound to another command in this buffer refuses the whole commit
        // (spec/input/keymaps.md#R113, R114).
        let current = self.current_buffer();
        if self.terminal_keys_owner().is_none()
            && text
                .chars()
                .filter(|c| !c.is_control())
                .any(|c| !self.chord_self_inserts(current, text_chord(c)))
        {
            self.set_message(SYSTEM_TEXT_REFUSED);
            return SystemTextOutcome::Refused;
        }
        // A line break does not accept a prompt: the text after it is not typed
        // (spec/input/keymaps.md#R112).
        let prompt = self
            .minibuffer()
            .map(|m| m.buffer())
            .filter(|prompt| *prompt == current);
        let mut note = None;
        if prompt.is_some() {
            if let Some(at) = text.find('\n') {
                let dropped = text[at..].chars().count();
                text.truncate(at);
                note = Some(format!(
                    "A line break does not accept a prompt: {dropped} characters were not typed"
                ));
            }
        }
        // Outside a prompt a line break or a tab is typed only where it inserts one; where
        // RET or TAB runs something else, it is dropped, saying so (R114).
        if prompt.is_none() && self.terminal_keys_owner().is_none() {
            for (c, name) in [('\n', "line break"), ('\t', "tab")] {
                if text.contains(c) && !self.chord_inserts_itself(current, text_chord(c)) {
                    let dropped = text.chars().filter(|&x| x == c).count();
                    text.retain(|x| x != c);
                    note = Some(format!(
                        "A {name} does not run a command here: {dropped} were not typed"
                    ));
                }
            }
        }
        self.system_text.typing = Some(Typing {
            buffer: current,
            prompt,
            note,
        });
        let replace = replaces.filter(|r| self.system_replace_holds(r));
        if let Some(buffer) = self.terminal_keys_owner() {
            let mut bytes = Vec::with_capacity(text.len() + 1);
            if replace.is_some() {
                bytes.push(0x7f);
            }
            for c in text.chars() {
                match c {
                    // A typed RET sends a carriage return.
                    '\n' => bytes.push(b'\r'),
                    '\t' => bytes.push(b'\t'),
                    c if c.is_control() => {}
                    c => {
                        let mut buf = [0u8; 4];
                        bytes.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                    }
                }
            }
            let _ = self.terminal_send(buffer, &bytes);
            return SystemTextOutcome::Terminal(buffer);
        }
        let mut keys = Vec::with_capacity(text.chars().count() + 1);
        if replace.is_some() {
            keys.push(KeyChord::named(NamedKey::Backspace));
        }
        keys.extend(
            text.chars()
                .filter(|&c| matches!(c, '\n' | '\t') || !c.is_control())
                .map(text_chord),
        );
        SystemTextOutcome::Keys(keys)
    }

    /// Whether the keys of the text committed last may go on being typed, `left` of them
    /// still to come (spec/input/keymaps.md#R112).
    /// The front end asks before each key after the first; once the keys have left the
    /// buffer or prompt they began in, or it no longer takes text (insert state left, a
    /// secret prompt opened), the rest is dropped and the echo area says how many.
    pub fn system_text_may_go_on(&mut self, left: usize) -> bool {
        let Some(typing) = self.system_text.typing.as_ref() else {
            return true;
        };
        let prompt = self.minibuffer().map(|m| m.buffer());
        let holds = self.current_buffer() == typing.buffer
            && (typing.prompt.is_none() || prompt == typing.prompt)
            && self.system_text_taken();
        if !holds {
            self.system_text.typing = None;
            self.set_message(format!(
                "The system's text left where it was typed: {left} characters were not typed"
            ));
        }
        holds
    }

    /// The front end has typed the keys of the text committed last (or stopped): what was
    /// not typed is said now, after the keys, so that typing does not clear it.
    pub fn system_text_done(&mut self) {
        if let Some(note) = self.system_text.typing.take().and_then(|t| t.note) {
            self.set_message(note);
        }
    }

    // See spec/input/keymaps.md#R109.
    /// What is being composed changed: `text` is the marked text, empty when the
    /// composition ended or was taken back. `held` is the character of the key still held
    /// down, if one is: a composition that starts as just that character, over that
    /// character just typed, is the accent menu of the held letter, and its commit
    /// replaces the letter. The marked text is shown in the echo area.
    pub fn system_preedit(&mut self, text: &str, held: Option<char>) {
        // Nothing composed over a secret is shown (spec/input/keymaps.md#R111).
        if text.is_empty() || self.system_secret_has_keys() {
            self.system_preedit_end();
            return;
        }
        if self.system_text.preedit.is_none() {
            let mut chars = text.chars();
            let single = chars.next().filter(|_| chars.next().is_none());
            self.system_text.replaces = held
                .filter(|letter| single == Some(*letter))
                .and_then(|letter| self.system_replace_here(letter));
        }
        self.system_text.preedit = Some(text.to_owned());
        self.set_message_unlogged(format!("{SYSTEM_PREEDIT_LABEL}{text}"));
    }

    /// The text being composed, while something is ([`Editor::system_preedit`]).
    pub fn system_preedit_text(&self) -> Option<&str> {
        self.system_text.preedit.as_deref()
    }

    /// The composition ended: its text leaves the echo area.
    fn system_preedit_end(&mut self) {
        if let Some(text) = self.system_text.preedit.take() {
            self.clear_message_if(&format!("{SYSTEM_PREEDIT_LABEL}{text}"));
        }
    }

    /// The letter a composition starting now would replace: `letter` just before point in
    /// the buffer typed into, or the terminal with the keyboard's.
    fn system_replace_here(&self, letter: char) -> Option<Replace> {
        if let Some(buffer) = self.terminal_keys_owner() {
            return Some(Replace {
                buffer,
                letter,
                point: None,
            });
        }
        if !self.system_text_taken() {
            return None;
        }
        let buffer = self.current_buffer();
        let point = self.point();
        let before = point
            .checked_sub(1)
            .and_then(|at| self.buffer(buffer)?.char_at(at));
        (before == Some(letter)).then_some(Replace {
            buffer,
            letter,
            point: Some(point),
        })
    }

    /// Whether the letter a composition began over is still where it was.
    fn system_replace_holds(&self, replace: &Replace) -> bool {
        if self.current_buffer() != replace.buffer {
            return false;
        }
        match replace.point {
            None => self.terminal_keys_owner() == Some(replace.buffer),
            Some(point) => {
                self.point() == point
                    && point
                        .checked_sub(1)
                        .and_then(|at| self.buffer(replace.buffer)?.char_at(at))
                        == Some(replace.letter)
            }
        }
    }
}

/// The chord a character of system text is typed as: a line feed `RET`, a tab `TAB`, a
/// space `SPC`, anything else itself.
fn text_chord(c: char) -> KeyChord {
    match c {
        '\n' => KeyChord::named(NamedKey::Return),
        '\t' => KeyChord::named(NamedKey::Tab),
        ' ' => KeyChord::named(NamedKey::Space),
        c => KeyChord::char(c),
    }
}
