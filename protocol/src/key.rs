//! Key syntax (docs/reference/protocol.md section 10): chords and key sequences.

use std::fmt;
use std::str::FromStr;

/// Keys that are written by name rather than as a character.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum NamedKey {
    Return,
    Tab,
    Space,
    Escape,
    Backspace,
    Delete,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    /// `<f1>` to `<f12>`.
    F(u8),
}

impl NamedKey {
    const FIXED: [(NamedKey, &'static str); 14] = [
        (NamedKey::Return, "RET"),
        (NamedKey::Tab, "TAB"),
        (NamedKey::Space, "SPC"),
        (NamedKey::Escape, "ESC"),
        (NamedKey::Backspace, "DEL"),
        (NamedKey::Delete, "<delete>"),
        (NamedKey::Left, "<left>"),
        (NamedKey::Right, "<right>"),
        (NamedKey::Up, "<up>"),
        (NamedKey::Down, "<down>"),
        (NamedKey::Home, "<home>"),
        (NamedKey::End, "<end>"),
        (NamedKey::PageUp, "<prior>"),
        (NamedKey::PageDown, "<next>"),
    ];

    fn parse(name: &str) -> Option<NamedKey> {
        if let Some((key, _)) = NamedKey::FIXED.iter().find(|(_, n)| *n == name) {
            return Some(*key);
        }
        let digits = name.strip_prefix("<f")?.strip_suffix('>')?;
        if digits.starts_with('0') {
            return None;
        }
        digits
            .parse::<u8>()
            .ok()
            .filter(|n| (1..=12).contains(n))
            .map(NamedKey::F)
    }
}

impl fmt::Display for NamedKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let NamedKey::F(n) = self {
            return write!(f, "<f{n}>");
        }
        let (_, name) = NamedKey::FIXED
            .iter()
            .find(|(key, _)| key == self)
            .expect("fixed key");
        f.write_str(name)
    }
}

/// The base key of a chord.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Key {
    /// A printable character other than space, with shift already folded in (`A`, not shift+`a`).
    Char(char),
    Named(NamedKey),
}

/// Modifier set. Canonical print order is `C- M- s- S-`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Modifiers {
    pub ctrl: bool,
    pub meta: bool,
    pub super_: bool,
    pub shift: bool,
}

impl Modifiers {
    pub const NONE: Modifiers = Modifiers {
        ctrl: false,
        meta: false,
        super_: false,
        shift: false,
    };
    pub const CTRL: Modifiers = Modifiers {
        ctrl: true,
        ..Modifiers::NONE
    };
    pub const META: Modifiers = Modifiers {
        meta: true,
        ..Modifiers::NONE
    };
    pub const SUPER: Modifiers = Modifiers {
        super_: true,
        ..Modifiers::NONE
    };
    pub const SHIFT: Modifiers = Modifiers {
        shift: true,
        ..Modifiers::NONE
    };

    pub fn is_empty(self) -> bool {
        self == Modifiers::NONE
    }
}

/// One key press with modifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct KeyChord {
    pub mods: Modifiers,
    pub key: Key,
}

/// Why a key string was rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyParseError(pub String);

impl fmt::Display for KeyParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "bad key: {}", self.0)
    }
}

impl std::error::Error for KeyParseError {}

impl KeyChord {
    /// Build a chord, normalising it: space becomes `SPC`, and shift on a cased letter is folded
    /// into the character.
    pub fn new(mods: Modifiers, key: Key) -> KeyChord {
        let mut chord = KeyChord { mods, key };
        match chord.key {
            Key::Char(' ') => chord.key = Key::Named(NamedKey::Space),
            Key::Char(c) if chord.mods.shift => {
                let mut upper = c.to_uppercase();
                if let (Some(u), None) = (upper.next(), upper.next()) {
                    if u != c || c.is_uppercase() {
                        chord.key = Key::Char(u);
                        chord.mods.shift = false;
                    }
                }
            }
            _ => {}
        }
        chord
    }

    /// An unmodified character key.
    pub fn char(c: char) -> KeyChord {
        KeyChord::new(Modifiers::NONE, Key::Char(c))
    }

    pub fn named(key: NamedKey) -> KeyChord {
        KeyChord::new(Modifiers::NONE, Key::Named(key))
    }

    pub fn ctrl(c: char) -> KeyChord {
        KeyChord::new(Modifiers::CTRL, Key::Char(c))
    }

    pub fn meta(c: char) -> KeyChord {
        KeyChord::new(Modifiers::META, Key::Char(c))
    }

    /// The character this chord types when it is not bound to anything: an unmodified printable
    /// character, or space.
    pub fn text(&self) -> Option<char> {
        if !self.mods.is_empty() {
            return None;
        }
        match self.key {
            Key::Char(c) => Some(c),
            Key::Named(NamedKey::Space) => Some(' '),
            Key::Named(_) => None,
        }
    }
}

impl FromStr for KeyChord {
    type Err = KeyParseError;

    fn from_str(text: &str) -> Result<KeyChord, KeyParseError> {
        let err = |why: &str| KeyParseError(format!("{text:?}: {why}"));
        let mut mods = Modifiers::NONE;
        let mut rest = text;
        loop {
            let mut chars = rest.chars();
            let (first, dash) = (chars.next(), chars.next());
            // A modifier prefix is `X-` followed by at least one more character, so that `-`
            // and `C--` (control-minus) parse.
            if dash != Some('-') || chars.next().is_none() {
                break;
            }
            let flag = match first {
                Some('C') => &mut mods.ctrl,
                Some('M') => &mut mods.meta,
                Some('s') => &mut mods.super_,
                Some('S') => &mut mods.shift,
                _ => break,
            };
            if *flag {
                return Err(err("repeated modifier"));
            }
            *flag = true;
            rest = &rest[2..];
        }
        if let Some(named) = NamedKey::parse(rest) {
            return Ok(KeyChord::new(mods, Key::Named(named)));
        }
        let mut chars = rest.chars();
        match (chars.next(), chars.next()) {
            (Some(c), None) if !c.is_whitespace() && !c.is_control() => {
                Ok(KeyChord::new(mods, Key::Char(c)))
            }
            (None, _) => Err(err("empty key")),
            _ => Err(err("unknown key name")),
        }
    }
}

impl fmt::Display for KeyChord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (on, prefix) in [
            (self.mods.ctrl, "C-"),
            (self.mods.meta, "M-"),
            (self.mods.super_, "s-"),
            (self.mods.shift, "S-"),
        ] {
            if on {
                f.write_str(prefix)?;
            }
        }
        match self.key {
            Key::Char(c) => write!(f, "{c}"),
            Key::Named(named) => write!(f, "{named}"),
        }
    }
}

/// A non-empty sequence of chords, such as `C-c u`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct KeySeq(Vec<KeyChord>);

impl KeySeq {
    /// Returns `None` for an empty sequence.
    pub fn new(chords: Vec<KeyChord>) -> Option<KeySeq> {
        (!chords.is_empty()).then_some(KeySeq(chords))
    }

    pub fn chords(&self) -> &[KeyChord] {
        &self.0
    }
}

impl From<KeyChord> for KeySeq {
    fn from(chord: KeyChord) -> KeySeq {
        KeySeq(vec![chord])
    }
}

/// The most chords a key sequence that is bound, labelled, unbound or remapped may have
/// (spec/input/keymaps.md#R77).
pub const KEY_SEQ_MAX: usize = 64;

/// R77's message.
pub const KEY_SEQ_TOO_LONG: &str = "a key sequence has at most 64 keys";

impl FromStr for KeySeq {
    type Err = KeyParseError;

    fn from_str(text: &str) -> Result<KeySeq, KeyParseError> {
        if text.is_empty() {
            return Err(KeyParseError("empty key sequence".to_owned()));
        }
        if text.split(' ').nth(KEY_SEQ_MAX).is_some() {
            return Err(KeyParseError(KEY_SEQ_TOO_LONG.to_owned()));
        }
        text.split(' ')
            .map(str::parse)
            .collect::<Result<Vec<_>, _>>()
            .map(KeySeq)
    }
}

impl fmt::Display for KeySeq {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, chord) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str(" ")?;
            }
            write!(f, "{chord}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seq(text: &str) -> KeySeq {
        text.parse().unwrap()
    }

    // spec: input/keymaps#R1, input/keymaps#R2, input/keymaps#R3
    #[test]
    fn parses_documented_examples() {
        assert_eq!(
            seq("C-c u").chords(),
            &[KeyChord::ctrl('c'), KeyChord::char('u')]
        );
        assert_eq!(seq("M-x").chords(), &[KeyChord::meta('x')]);
        assert_eq!(
            seq("C-x C-s").chords(),
            &[KeyChord::ctrl('x'), KeyChord::ctrl('s')]
        );
        assert_eq!(seq("C-/").chords(), &[KeyChord::ctrl('/')]);
        assert_eq!(seq("RET").chords(), &[KeyChord::named(NamedKey::Return)]);
        assert_eq!(
            seq("s-z").chords(),
            &[KeyChord::new(Modifiers::SUPER, Key::Char('z'))]
        );
    }

    // spec: input/keymaps#R5
    #[test]
    fn canonical_strings_roundtrip() {
        for text in [
            "a",
            "A",
            "é",
            "-",
            "C--",
            "C-M-s-S-<left>",
            "S-<f12>",
            "<f1>",
            "DEL",
            "<delete>",
            "C-x 4 C-f",
            "M-<",
            "C-SPC",
            "TAB",
            "ESC",
            "<prior>",
            "<next>",
            "<home>",
            "<end>",
            "<up>",
            "<down>",
            "<right>",
            "S-TAB",
            "C-S-/",
        ] {
            assert_eq!(seq(text).to_string(), text);
        }
    }

    // spec: input/keymaps#R5
    #[test]
    fn modifiers_print_in_canonical_order() {
        assert_eq!(seq("S-s-M-C-<up>").to_string(), "C-M-s-S-<up>");
    }

    // spec: input/keymaps#R4
    #[test]
    fn shift_folds_into_letters() {
        assert_eq!(seq("S-a"), seq("A"));
        assert_eq!(seq("C-S-a").to_string(), "C-A");
        assert_eq!(
            KeyChord::new(Modifiers::SHIFT, Key::Char('A')),
            KeyChord::char('A')
        );
        // No case mapping: shift is kept.
        assert_eq!(
            seq("C-S-/").chords()[0].mods,
            Modifiers {
                ctrl: true,
                shift: true,
                ..Modifiers::NONE
            }
        );
    }

    // spec: input/keymaps#R4
    #[test]
    fn space_normalises_to_spc() {
        assert_eq!(KeyChord::char(' '), KeyChord::named(NamedKey::Space));
        assert_eq!(KeyChord::char(' ').to_string(), "SPC");
    }

    // spec: input/keymaps#R7
    #[test]
    fn text_is_only_for_unmodified_printables() {
        assert_eq!(KeyChord::char('x').text(), Some('x'));
        assert_eq!(KeyChord::named(NamedKey::Space).text(), Some(' '));
        assert_eq!(KeyChord::ctrl('x').text(), None);
        assert_eq!(KeyChord::named(NamedKey::Return).text(), None);
    }

    // spec: input/keymaps#R1, input/keymaps#R2, input/keymaps#R3
    #[test]
    fn rejects_bad_keys() {
        for bad in [
            "", " ", "a  b", "a ", " a", "C-", "C-C-a", "foo", "<f0>", "<f13>", "<f01>", "<nope>",
            "ret", "C-\t",
        ] {
            assert!(bad.parse::<KeySeq>().is_err(), "should reject {bad:?}");
        }
    }
}
