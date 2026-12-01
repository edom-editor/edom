//! Vim's registers (spec/input/evil.md R110 to R139, decision EV-0034): one store for text
//! and keyboard macros, as in Vim.
//!
//! - The **unnamed** register `"` is the kill ring's newest entry, as in evil: Emacs's kills
//!   and evil's deletes and yanks share it, and it reaches the pasteboard as the kill ring
//!   does ([`crate::clipboard`]).
//! - `0` holds the last yank, `1` to `9` the deletes of a line or more (shifting), `-` the
//!   small deletes, `a` to `z` what is named (`A` to `Z` append).
//! - `.`, `:`, `%`, `#` and `/` are read only: the last inserted text, the last ex line, the
//!   file names of the buffer and of the one before it, the last search.
//! - `_` is the black hole; `+` and `*` are the macOS pasteboard (one and the same).
//!
//! Each register keeps its kind (characters, lines, a block). A keyboard macro recorded with
//! `q` is stored as text, its keys in Vim's notation ([`keys_to_text`]), so `"ap` puts it
//! and `"ayy` after an edit changes it; `@` reads any register's text back as keys
//! ([`text_to_keys`]).
//!
//! Only the owner's commands write a register other than the unnamed one: another
//! principal's deletes and yanks go to the kill ring alone, kept off the pasteboard, so
//! nothing a client wrote is ever played as the owner's keys by `@`.

use std::collections::HashMap;

use edom_protocol::{Key, KeyChord, Modifiers, NamedKey, WireError};

use crate::clipboard::KILL_MAX_BYTES;
use crate::editor::Editor;
use crate::kmacro::MACRO_KEYS_MAX;

/// The error kind of a register that cannot be read or written as asked.
pub const REGISTER_ERROR: &str = "register-error";

/// How a register's text is put: as characters, as whole lines, or as a block of a width.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegisterKind {
    Chars,
    Lines,
    /// A block this many columns wide.
    Block(usize),
}

impl RegisterKind {
    /// The letter `:registers` shows: `c`, `l` or `b`.
    pub fn letter(self) -> char {
        match self {
            RegisterKind::Chars => 'c',
            RegisterKind::Lines => 'l',
            RegisterKind::Block(_) => 'b',
        }
    }
}

/// What a register holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisterText {
    pub text: String,
    pub kind: RegisterKind,
}

impl RegisterText {
    /// `text` as characters, or as lines when it ends with a line break (Vim's `setreg`).
    pub fn guess(text: String) -> RegisterText {
        let kind = if text.ends_with('\n') {
            RegisterKind::Lines
        } else {
            RegisterKind::Chars
        };
        RegisterText { text, kind }
    }
}

/// The registers' state, beside the kill ring that is the unnamed register.
#[derive(Debug, Default)]
pub(crate) struct Registers {
    /// `a` to `z`, `0` to `9` and `-`.
    store: HashMap<char, RegisterText>,
    /// The register `"x` named for the next command.
    pub(crate) pending: Option<char>,
    /// Set by the command that named it: the register stays for the next command.
    pub(crate) keep: bool,
    /// The operator's motion is one of Vim's that always fill `1` (`%`, `{`, `}`, `` ` ``).
    pub(crate) big_motion: bool,
    /// `.`: the text of the last visit to insert state.
    last_insert: Option<String>,
    /// The text typed in the visit to insert state now, while it can be told.
    pub(crate) inserting: Option<String>,
    /// `:`: the last ex line the owner typed.
    pub(crate) last_ex: Option<String>,
}

/// Whether `c` names a register at all.
pub fn is_register(c: char) -> bool {
    c.is_ascii_alphanumeric() || "\"-.:%#/_+*=".contains(c)
}

/// Whether `c` names a register text may be written to.
pub fn is_writable(c: char) -> bool {
    c.is_ascii_alphanumeric() || "\"-_+*".contains(c)
}

pub(crate) fn register_error(message: impl Into<String>) -> WireError {
    WireError::new(REGISTER_ERROR, message)
}

/// The refusal of the expression register, which edom does not have (spec/input/evil.md,
/// Divergences).
pub(crate) fn no_expression_register() -> WireError {
    register_error(
        "The expression register (=) is read by p and P in normal state, C-r = and @=: \
         not here",
    )
}

/// Keep at most [`KILL_MAX_BYTES`] of `text`, at a character's edge.
fn cut(text: &mut String) {
    if text.len() <= KILL_MAX_BYTES {
        return;
    }
    let mut at = KILL_MAX_BYTES;
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    text.truncate(at);
}

/// `old` with `new` appended, as Vim's upper-case registers append: characters to
/// characters run on; anything with lines makes lines, each part on lines of its own; a
/// block is appended as lines.
fn append(old: RegisterText, new: RegisterText) -> RegisterText {
    use RegisterKind::{Chars, Lines};
    match (old.kind, new.kind) {
        (Chars, Chars) => RegisterText {
            text: old.text + &new.text,
            kind: Chars,
        },
        _ => {
            let mut text = old.text;
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(&new.text);
            if !text.ends_with('\n') {
                text.push('\n');
            }
            RegisterText { text, kind: Lines }
        }
    }
}

// ----- keys as text ------------------------------------------------------------------------

/// The name Vim's key notation gives a named key.
fn vim_name(key: NamedKey) -> String {
    match key {
        NamedKey::Return => "CR".to_owned(),
        NamedKey::Tab => "Tab".to_owned(),
        NamedKey::Space => "Space".to_owned(),
        NamedKey::Escape => "Esc".to_owned(),
        NamedKey::Backspace => "BS".to_owned(),
        NamedKey::Delete => "Del".to_owned(),
        NamedKey::Left => "Left".to_owned(),
        NamedKey::Right => "Right".to_owned(),
        NamedKey::Up => "Up".to_owned(),
        NamedKey::Down => "Down".to_owned(),
        NamedKey::Home => "Home".to_owned(),
        NamedKey::End => "End".to_owned(),
        NamedKey::PageUp => "PageUp".to_owned(),
        NamedKey::PageDown => "PageDown".to_owned(),
        NamedKey::F(n) => format!("F{n}"),
    }
}

/// A key name of Vim's notation (without `<`, `>` and modifiers), any case.
fn key_of_name(name: &str) -> Option<Key> {
    let lower = name.to_ascii_lowercase();
    let named = |key| Some(Key::Named(key));
    match lower.as_str() {
        "cr" | "return" | "enter" | "nl" => named(NamedKey::Return),
        "tab" => named(NamedKey::Tab),
        "space" => named(NamedKey::Space),
        "esc" => named(NamedKey::Escape),
        "bs" | "backspace" => named(NamedKey::Backspace),
        "del" | "delete" => named(NamedKey::Delete),
        "left" => named(NamedKey::Left),
        "right" => named(NamedKey::Right),
        "up" => named(NamedKey::Up),
        "down" => named(NamedKey::Down),
        "home" => named(NamedKey::Home),
        "end" => named(NamedKey::End),
        "pageup" => named(NamedKey::PageUp),
        "pagedown" => named(NamedKey::PageDown),
        "lt" => Some(Key::Char('<')),
        "bar" => Some(Key::Char('|')),
        "bslash" => Some(Key::Char('\\')),
        _ => {
            if let Some(n) = lower.strip_prefix('f') {
                let n: u8 = n.parse().ok().filter(|n| (1..=12).contains(n))?;
                if lower.len() > 1 && !lower[1..].starts_with('0') {
                    return named(NamedKey::F(n));
                }
                return None;
            }
            let code = lower.strip_prefix("char-")?;
            let value = if let Some(hex) = code.strip_prefix("0x") {
                u32::from_str_radix(hex, 16).ok()?
            } else if code.len() > 1 && code.starts_with('0') {
                u32::from_str_radix(&code[1..], 8).ok()?
            } else {
                code.parse().ok()?
            };
            char::from_u32(value).map(Key::Char)
        }
    }
}

/// A macro's keys as a register holds them: Vim's key notation (`:help key-notation`).
/// Plain characters are themselves (a space too), `<` is `<lt>`, other keys and chords are
/// in angle brackets: `<Esc>`, `<CR>`, `<C-a>`, `<M-x>`, `<D-s>` (Command), `<S-Tab>`, a
/// control character `<Char-N>`. [`text_to_keys`] reads it back into the same keys.
pub fn keys_to_text(keys: &[KeyChord]) -> String {
    let mut out = String::new();
    for chord in keys {
        let name = match chord.key {
            Key::Char('<') => "lt".to_owned(),
            Key::Char(c) if c.is_control() => format!("Char-{}", c as u32),
            Key::Char(c) => c.to_string(),
            Key::Named(named) => vim_name(named),
        };
        if chord.mods.is_empty() {
            match chord.key {
                Key::Char(c) if c != '<' && !c.is_control() => out.push(c),
                Key::Named(NamedKey::Space) => out.push(' '),
                _ => {
                    out.push('<');
                    out.push_str(&name);
                    out.push('>');
                }
            }
            continue;
        }
        out.push('<');
        for (on, prefix) in [
            (chord.mods.ctrl, "C-"),
            (chord.mods.meta, "M-"),
            (chord.mods.super_, "D-"),
            (chord.mods.shift, "S-"),
        ] {
            if on {
                out.push_str(prefix);
            }
        }
        out.push_str(&name);
        out.push('>');
    }
    out
}

/// The key a character of a register's text types: a line break is `RET`, a tab `TAB`,
/// escape `ESC`, delete `DEL`, another control character `C-` its letter, as Vim types the
/// bytes of a register.
fn key_of_char(c: char) -> KeyChord {
    match c {
        '\n' | '\r' => KeyChord::named(NamedKey::Return),
        '\t' => KeyChord::named(NamedKey::Tab),
        '\u{1b}' => KeyChord::named(NamedKey::Escape),
        '\u{7f}' => KeyChord::named(NamedKey::Backspace),
        '\0' => KeyChord::ctrl('@'),
        '\u{1}'..='\u{1a}' => KeyChord::ctrl(char::from(b'a' + (c as u8 - 1))),
        '\u{1c}'..='\u{1f}' => KeyChord::ctrl(char::from(b'\\' + (c as u8 - 0x1c))),
        c if c.is_control() => KeyChord {
            mods: Modifiers::NONE,
            key: Key::Char(c),
        },
        c => KeyChord::char(c),
    }
}

/// The key at the start of `s` (which starts with `<`) in Vim's notation, and its length in
/// bytes; `None` when it is not one (the `<` is then typed as itself).
fn angle_key(s: &str) -> Option<(KeyChord, usize)> {
    let mut mods = Modifiers::NONE;
    let mut at = 1;
    loop {
        let rest = &s[at..];
        let mut chars = rest.chars();
        let first = chars.next()?;
        // One character and `>`: a key, but only with a modifier (`<a>` is text).
        if chars.next() == Some('>') && !mods.is_empty() {
            let len = first.len_utf8();
            return Some((KeyChord::new(mods, Key::Char(first)), at + len + 1));
        }
        // A name and `>`.
        let name_len = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
            .unwrap_or(rest.len());
        if name_len > 1 && rest[name_len..].starts_with('>') {
            if let Some(key) = key_of_name(&rest[..name_len]) {
                return Some((KeyChord::new(mods, key), at + name_len + 1));
            }
        }
        // A modifier.
        let bytes = rest.as_bytes();
        if bytes.len() < 3 || bytes[1] != b'-' {
            return None;
        }
        let flag = match bytes[0].to_ascii_uppercase() {
            b'C' => &mut mods.ctrl,
            b'M' | b'A' => &mut mods.meta,
            b'D' => &mut mods.super_,
            b'S' => &mut mods.shift,
            _ => return None,
        };
        if *flag {
            return None;
        }
        *flag = true;
        at += 2;
    }
}

/// A register's text as keys to type (`@a`): each character is the key that types it,
/// `<...>` a key in Vim's notation ([`keys_to_text`]); a `<` that starts no key name is
/// typed as itself. More than [`MACRO_KEYS_MAX`] keys fail with `kmacro-error`, before
/// more are read.
pub fn text_to_keys(text: &str) -> Result<Vec<KeyChord>, WireError> {
    let mut keys = Vec::new();
    let mut at = 0;
    while at < text.len() {
        if keys.len() >= MACRO_KEYS_MAX {
            return Err(WireError::new(
                crate::kmacro::KMACRO_ERROR,
                format!("A keyboard macro has at most {MACRO_KEYS_MAX} keys"),
            ));
        }
        let rest = &text[at..];
        if rest.starts_with('<') {
            if let Some((chord, len)) = angle_key(rest) {
                keys.push(chord);
                at += len;
                continue;
            }
        }
        let c = rest.chars().next().expect("not at the end");
        keys.push(key_of_char(c));
        at += c.len_utf8();
    }
    Ok(keys)
}

// ----- the editor's side ---------------------------------------------------------------------

/// What reading a register is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReadFor {
    /// To put in a buffer: a marked pasteboard item (a password manager's) is put once.
    Put,
    /// To type as keys (`@`): a marked item, or a kill another principal made, is refused.
    Keys,
    /// To show (`:registers`): nothing is taken.
    Show,
}

impl Editor {
    /// The unnamed register's kind: what the evil command that stored the kill ring's
    /// newest entry said, while the ring still has the length it had then.
    fn unnamed_kind(&self) -> RegisterKind {
        let len = self.kill_ring.len();
        if let Some((_, width)) = self.evil.block_len.filter(|(l, _)| *l == len) {
            RegisterKind::Block(width)
        } else if self.evil.linewise_len == Some(len) {
            RegisterKind::Lines
        } else {
            RegisterKind::Chars
        }
    }

    /// Read register `name` for `why`: `Ok(None)` when it is empty or never set.
    pub(crate) fn evil_read_register(
        &mut self,
        name: char,
        why: ReadFor,
    ) -> Result<Option<RegisterText>, WireError> {
        let chars = |text: Option<String>| {
            text.filter(|t| !t.is_empty()).map(|text| RegisterText {
                text,
                kind: RegisterKind::Chars,
            })
        };
        Ok(match name {
            '"' => {
                let kind = self.unnamed_kind();
                let text = match why {
                    ReadFor::Put => self.take_yank(),
                    ReadFor::Keys => {
                        if self.newest_kill_not_playable() {
                            return Err(register_error(
                                "The unnamed register holds what a password manager copied or \
                                 another principal killed: it is not typed as keys",
                            ));
                        }
                        self.kill_ring.last().cloned()
                    }
                    ReadFor::Show => {
                        if self.newest_kill_not_playable() {
                            None
                        } else {
                            self.kill_ring.last().cloned()
                        }
                    }
                };
                text.filter(|t| !t.is_empty())
                    .map(|text| RegisterText { text, kind })
            }
            '+' | '*' => {
                let Some(text) = self.pasteboard_register(why)? else {
                    return Ok(None);
                };
                let kind = if self.kill_ring.last() == Some(&text) {
                    self.unnamed_kind()
                } else if text.ends_with('\n') {
                    RegisterKind::Lines
                } else {
                    RegisterKind::Chars
                };
                Some(RegisterText { text, kind })
            }
            '_' => None,
            '=' => Some(
                self.expression_take_ready()
                    .ok_or_else(no_expression_register)?,
            ),
            '.' => chars(self.evil.registers.last_insert.clone()),
            ':' => chars(self.evil.registers.last_ex.clone()),
            '/' => {
                // A search made for another principal chose the pattern: `@/` does not type
                // it as the owner's keys (spec/input/kmacro.md#R122).
                if why == ReadFor::Keys {
                    if let Some(who) = self.last_search_by() {
                        return Err(register_error(format!(
                            "The last search was made for {}: it is not typed as keys",
                            crate::unicode::shown_name(who, 80)
                        )));
                    }
                }
                chars(self.last_search().map(str::to_owned))
            }
            '%' => {
                let buffer = self.main_buffer();
                chars(self.buffer_file_name(buffer).map(|f| f.to_string()))
            }
            '#' => {
                let other = self.last_buffer();
                // A buffer's name without a file may be one a page's title chose: `@#`
                // types only a file's name (spec/input/kmacro.md#R122).
                let file = other.and_then(|b| self.buffer_file_name(b).map(|f| f.to_string()));
                if why == ReadFor::Keys && file.is_none() && other.is_some() {
                    return Err(register_error(
                        "The other buffer has no file: its name is not typed as keys",
                    ));
                }
                chars(file.or_else(|| other.and_then(|b| self.buffer_name(b).map(str::to_owned))))
            }
            c if c.is_ascii_alphanumeric() || c == '-' => self
                .evil
                .registers
                .store
                .get(&c.to_ascii_lowercase())
                .filter(|r| !r.text.is_empty())
                .cloned(),
            c => return Err(register_error(format!("Invalid register name: {c}"))),
        })
    }

    /// Write `text` to register `name` (`None`: no register was named), as a delete when
    /// `deleted`, with Vim's side effects: the unnamed register (the kill ring) follows
    /// every write but the black hole's, `0` takes a yank made without a name, `1` to `9`
    /// shift for a delete of a line or more (`big` for the motions that always count as
    /// one), `-` takes a smaller delete made without a name. Another principal's text goes
    /// to the kill ring alone.
    pub(crate) fn evil_write_register(
        &mut self,
        name: Option<char>,
        mut text: String,
        kind: RegisterKind,
        deleted: bool,
        big: bool,
    ) -> Result<(), WireError> {
        let owner = self.allowed_now(crate::principal::RequestKind::KeepAsOwners);
        let name = name.filter(|_| owner).filter(|c| *c != '"');
        match name {
            Some('_') => return Ok(()),
            Some('=') => return Err(register_error("Register = is read-only")),
            Some(c) if !is_register(c) => {
                return Err(register_error(format!("Invalid register name: {c}")))
            }
            Some(c) if !is_writable(c) => {
                return Err(register_error(format!("Register {c} is read-only")))
            }
            _ => {}
        }
        cut(&mut text);
        let multi = big
            || text.contains('\n')
            || matches!(kind, RegisterKind::Lines)
            || matches!(kind, RegisterKind::Block(_)) && text.contains('\n');
        let new = RegisterText { text, kind };
        let unnamed = match name {
            None => {
                if owner {
                    let within_line = kind == RegisterKind::Chars && !new.text.contains('\n');
                    match (deleted, multi) {
                        (false, _) => self.set_register('0', new.clone()),
                        (true, true) => {
                            self.shift_numbered(new.clone());
                            // `d%` within a line: `-` as well, as Vim's.
                            if within_line {
                                self.set_register('-', new.clone());
                            }
                        }
                        (true, false) => self.set_register('-', new.clone()),
                    }
                }
                new
            }
            Some('+' | '*') => {
                if deleted && multi {
                    self.shift_numbered(new.clone());
                }
                // The owner named the pasteboard: it gets the text, deleted or not.
                self.push_register_kill(&new, false);
                return Ok(());
            }
            Some(c) => {
                let lower = c.to_ascii_lowercase();
                let entry = match self.evil.registers.store.get(&lower).cloned() {
                    Some(old) if c.is_ascii_uppercase() => {
                        let mut joined = append(old, new.clone());
                        cut(&mut joined.text);
                        joined
                    }
                    _ => new.clone(),
                };
                self.set_register(lower, entry.clone());
                if deleted && multi && !c.is_ascii_digit() {
                    self.shift_numbered(new);
                }
                entry
            }
        };
        self.push_register_kill(&unnamed, deleted);
        Ok(())
    }

    /// Make `entry` the kill ring's newest entry: the unnamed register.
    fn push_register_kill(&mut self, entry: &RegisterText, deleted: bool) {
        if deleted {
            self.push_deleted(entry.text.clone());
        } else {
            self.push_copied(entry.text.clone());
        }
        let len = self.kill_ring.len();
        self.evil.linewise_len = (entry.kind == RegisterKind::Lines).then_some(len);
        self.evil.block_len = match entry.kind {
            RegisterKind::Block(width) => Some((len, width)),
            _ => None,
        };
    }

    fn set_register(&mut self, name: char, entry: RegisterText) {
        self.evil.registers.store.insert(name, entry);
    }

    /// A delete of a line or more: `1` takes it, the older ones move up to `9`.
    fn shift_numbered(&mut self, entry: RegisterText) {
        let store = &mut self.evil.registers.store;
        for n in (b'1'..b'9').rev() {
            if let Some(older) = store.remove(&char::from(n)) {
                store.insert(char::from(n + 1), older);
            }
        }
        store.insert('1', entry);
    }

    /// Store a recorded keyboard macro in register `name` as text (`q`), changing nothing
    /// else: `"` is the kill ring.
    pub(crate) fn evil_store_macro(&mut self, name: char, keys: &[KeyChord]) {
        let entry = RegisterText {
            text: keys_to_text(keys),
            kind: RegisterKind::Chars,
        };
        if name == '"' {
            self.push_register_kill(&entry, false);
        } else {
            self.set_register(name.to_ascii_lowercase(), entry);
        }
    }

    /// What a named, numbered or small-delete register holds (`A` names `a`), even empty:
    /// `None` when it was never set.
    pub fn evil_named_register(&self, name: char) -> Option<&RegisterText> {
        self.evil.registers.store.get(&name.to_ascii_lowercase())
    }

    /// The keys register `name` holds as a macro: its text read as keys.
    pub(crate) fn evil_register_keys(&mut self, name: char) -> Result<Vec<KeyChord>, WireError> {
        match self.evil_read_register(name, ReadFor::Keys)? {
            Some(entry) => text_to_keys(&entry.text),
            None => Ok(Vec::new()),
        }
    }

    /// The register named for the next command (`"x`), taken: the command uses it.
    pub(crate) fn evil_take_register(&mut self) -> Option<char> {
        self.evil.registers.pending.take()
    }

    /// Text typed in insert state, for `.`.
    pub(crate) fn evil_note_inserted(&mut self, text: Option<char>, back: bool) {
        let buffer = self.current;
        if self.minibuffer_buffer() == Some(buffer)
            || self.kills_refused_in(buffer)
            || !self.allowed_now(crate::principal::RequestKind::KeepAsOwners)
        {
            return;
        }
        let Some(inserting) = self.evil.registers.inserting.as_mut() else {
            return;
        };
        if back {
            inserting.pop();
        } else if let Some(c) = text {
            if inserting.len() < KILL_MAX_BYTES {
                inserting.push(c);
            }
        }
    }

    /// A marked item (a password manager's) was put in insert state: this visit's text is
    /// not kept for the `.` register (spec/input/evil.md#R139).
    pub(crate) fn evil_forget_inserted(&mut self) {
        self.evil.registers.inserting = None;
    }

    /// Text put in insert state other than by typing (`C-r`), for `.`.
    pub(crate) fn evil_note_inserted_text(&mut self, text: &str) {
        if let Some(inserting) = self.evil.registers.inserting.as_mut() {
            if inserting.len() + text.len() <= KILL_MAX_BYTES {
                inserting.push_str(text);
            }
        }
    }

    /// Insert state begins in the current buffer: what is typed is told for `.` unless it is
    /// a prompt's input or a secret, or another principal types it.
    pub(crate) fn evil_insert_begins(&mut self) {
        let buffer = self.current;
        let told = self.minibuffer_buffer() != Some(buffer)
            && !self.kills_refused_in(buffer)
            && self.allowed_now(crate::principal::RequestKind::KeepAsOwners);
        self.evil.registers.inserting = told.then(String::new);
    }

    /// Insert state ends: what was typed is `.`.
    pub(crate) fn evil_insert_ends(&mut self) {
        if let Some(text) = self.evil.registers.inserting.take() {
            self.evil.registers.last_insert = Some(text);
        }
    }

    /// The owner typed the ex line `line` at `:`: it is `:`.
    pub(crate) fn evil_note_ex_line(&mut self, line: &str) {
        // Nor a line a password manager's item was put into (spec/input/minibuffer.md#R99).
        if self.allowed_now(crate::principal::RequestKind::KeepAsOwners)
            && !line.trim().is_empty()
            && !self.minibuffer.accepted_pasted_secret
        {
            self.evil.registers.last_ex = Some(line.to_owned());
        }
    }

    /// Register `name`'s text (`evil-get-register`): `None` when it is empty. `+` is the
    /// pasteboard as edom last heard of it, for the owner only.
    pub fn evil_get_register(&mut self, name: char) -> Result<Option<String>, WireError> {
        Ok(self
            .evil_read_register(name, ReadFor::Show)?
            .map(|entry| entry.text))
    }

    /// Register `name`'s text and kind.
    pub fn evil_register(&mut self, name: char) -> Result<Option<RegisterText>, WireError> {
        self.evil_read_register(name, ReadFor::Show)
    }

    /// Set register `name` to `text` (`evil-set-register`): lines when it ends with a line
    /// break, characters otherwise; an upper-case letter appends. The unnamed register
    /// follows, as for a yank.
    pub fn evil_set_register(&mut self, name: char, text: &str) -> Result<(), WireError> {
        let entry = RegisterText::guess(text.to_owned());
        if name == '"' {
            self.evil_write_register(None, entry.text, entry.kind, false, false)
        } else {
            self.evil_write_register(Some(name), entry.text, entry.kind, false, false)
        }
    }

    /// The registers that hold something, in the order `:registers` lists them, as it shows
    /// them.
    pub fn evil_registers(&mut self) -> Vec<(char, RegisterText)> {
        let mut names: Vec<char> = vec!['"'];
        names.extend('0'..='9');
        names.extend('a'..='z');
        names.extend(['-', '.', ':', '%', '#', '/', '+']);
        let mut out = Vec::new();
        for name in names {
            if (name == '+') && !self.allowed_now(crate::principal::RequestKind::ReadPasteboard) {
                continue;
            }
            if let Ok(Some(entry)) = self.evil_read_register(name, ReadFor::Show) {
                out.push((name, entry));
            }
        }
        out
    }
}

/// The commands of this module that are not keys: `evil-set-register`, for Lisp.
pub(crate) fn install(ed: &mut Editor) {
    use crate::command::Command;
    use crate::here;
    ed.define_command(
        Command::new(
            "evil-set-register",
            edom_protocol::Effect::Local,
            "Set a register to a text, as evil's evil-set-register: from Lisp, \
             (evil-set-register #\\a \"text\"); lines when the text ends with a line break, \
             an upper-case letter appends. The unnamed register follows, as for a yank.",
            here!(),
        )
        .run(|ed, inv| {
            use edom_protocol::Value;
            let name = match inv.args.first() {
                Some(Value::Str(name)) => name.chars().next(),
                Some(Value::Int(code)) => u32::try_from(*code).ok().and_then(char::from_u32),
                _ => None,
            };
            let (Some(name), Some(Value::Str(text))) = (name, inv.args.get(1)) else {
                return Err(WireError::new(
                    crate::minibuffer::BAD_INPUT,
                    "evil-set-register takes a register's name and a text",
                ));
            };
            ed.evil_set_register(name, text)
        }),
    );
}

/// How a register's text is shown on one line of `:registers`: line breaks as `^J`, other
/// control characters as `^X`, at most 60 characters.
pub(crate) fn shown(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars().take(60) {
        match c {
            '\n' => out.push_str("^J"),
            c if (c as u32) < 0x20 => {
                out.push('^');
                out.push(char::from(b'@' + c as u8));
            }
            '\u{7f}' => out.push_str("^?"),
            c if c.is_control() => out.push('?'),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn keys(text: &str) -> Vec<KeyChord> {
        text_to_keys(text).unwrap()
    }

    fn chord(text: &str) -> KeyChord {
        text.parse().unwrap()
    }

    // spec: input/evil#R121
    #[test]
    fn keys_are_written_in_vims_notation() {
        let typed = vec![
            KeyChord::char('d'),
            KeyChord::char('w'),
            chord("ESC"),
            chord("RET"),
            chord("C-a"),
            chord("M-x"),
            chord("s-s"),
            chord("S-TAB"),
            KeyChord::char('<'),
            KeyChord::char(' '),
            chord("<f3>"),
            chord("C-<"),
            chord("C->"),
            chord("C--"),
            chord("DEL"),
        ];
        let text = keys_to_text(&typed);
        assert_eq!(
            text,
            "dw<Esc><CR><C-a><M-x><D-s><S-Tab><lt> <F3><C-lt><C->><C--><BS>"
        );
        assert_eq!(keys(&text), typed);
    }

    // spec: input/evil#R121
    #[test]
    fn text_is_typed_as_vim_types_a_register() {
        // Line breaks, tabs and escape characters are the keys they are; control
        // characters are C- their letter.
        assert_eq!(
            keys("x\n\t\u{1b}\u{1}"),
            vec![
                KeyChord::char('x'),
                chord("RET"),
                chord("TAB"),
                chord("ESC"),
                chord("C-a")
            ]
        );
        // A `<` that starts no key is itself, and `<b>` is text, not a key.
        assert_eq!(keys("<b>").len(), 3);
        assert_eq!(keys("a<nonsense>").len(), 11);
        assert_eq!(keys("<esc><ESC><Esc>"), vec![chord("ESC"); 3]);
        assert_eq!(keys("<C-x><C-s>"), vec![chord("C-x"), chord("C-s")]);
        assert_eq!(keys("<Char-65><Char-0x42><Char-0103>"), keys("ABC"));
        assert_eq!(keys("<Bar><Bslash><lt>"), keys("|\\<lt>"));
        assert_eq!(keys("<A-x>"), vec![chord("M-x")]);
    }

    #[test]
    fn a_long_text_fails_before_it_is_all_read() {
        let text = "x".repeat(MACRO_KEYS_MAX + 1);
        assert!(text_to_keys(&text).is_err());
        assert_eq!(
            text_to_keys(&"x".repeat(MACRO_KEYS_MAX)).unwrap().len(),
            MACRO_KEYS_MAX
        );
    }

    #[test]
    fn appending_keeps_vims_kinds() {
        let c = |t: &str| RegisterText {
            text: t.to_owned(),
            kind: RegisterKind::Chars,
        };
        let l = |t: &str| RegisterText {
            text: t.to_owned(),
            kind: RegisterKind::Lines,
        };
        assert_eq!(append(c("ab"), c("cd")), c("abcd"));
        assert_eq!(append(c("ab"), l("cd\n")), l("ab\ncd\n"));
        assert_eq!(append(l("ab\n"), c("cd")), l("ab\ncd\n"));
        assert_eq!(append(l("ab\n"), l("cd\n")), l("ab\ncd\n"));
    }

    fn any_chord() -> impl Strategy<Value = KeyChord> {
        let named = prop_oneof![
            Just(NamedKey::Return),
            Just(NamedKey::Tab),
            Just(NamedKey::Space),
            Just(NamedKey::Escape),
            Just(NamedKey::Backspace),
            Just(NamedKey::Delete),
            Just(NamedKey::Left),
            Just(NamedKey::Right),
            Just(NamedKey::Up),
            Just(NamedKey::Down),
            Just(NamedKey::Home),
            Just(NamedKey::End),
            Just(NamedKey::PageUp),
            Just(NamedKey::PageDown),
            (1u8..=12).prop_map(NamedKey::F),
        ];
        let key = prop_oneof![
            any::<char>().prop_map(Key::Char),
            prop_oneof![Just('<'), Just('>'), Just('-'), Just(' '), Just('a')].prop_map(Key::Char),
            named.prop_map(Key::Named),
        ];
        (any::<[bool; 4]>(), key).prop_map(|([ctrl, meta, super_, shift], key)| {
            KeyChord::new(
                Modifiers {
                    ctrl,
                    meta,
                    super_,
                    shift,
                },
                key,
            )
        })
    }

    proptest! {
        // spec: input/evil#R121
        #[test]
        fn any_macro_round_trips_through_its_text(typed in proptest::collection::vec(any_chord(), 0..40)) {
            let text = keys_to_text(&typed);
            prop_assert_eq!(text_to_keys(&text).unwrap(), typed);
        }
    }
}
