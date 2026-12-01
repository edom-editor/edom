//! From what a key press produced to a key chord (docs/reference/protocol.md §10): the part of key
//! translation that is the same for every front end.
//!
//! A front end reduces its host's key event to [`KeyPart`]s and [`Modifiers`] and calls
//! [`chord_from_parts`]. A host that already names keys in key syntax (`C-x`, `M-<left>`) can
//! parse a [`KeyChord`] from the string instead.

use edom_protocol::{Key, KeyChord, Modifiers, NamedKey};

/// What one key produces: a named key or a single character.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyPart {
    Named(NamedKey),
    Char(char),
}

/// The chord for one key press, or `None` if the key is not one a chord can name (a bare
/// modifier, a dead key, a media key).
///
/// `logical` is what the key produces with the keyboard layout and the held modifiers applied;
/// `unmodified` is what it produces with no modifiers applied, if the host can tell. `None`
/// stands for anything that is neither a named key nor a single character.
///
/// - Shift is folded into printable characters: shift+a is `A`, control+shift+/ is `C-?`.
///   It stays a modifier on named keys (`S-<left>`), except that shift+space is plain `SPC`.
/// - With Meta held, a `logical` character outside ASCII is taken to be a character the system
///   composed (Option-b gives `∫` on macOS), and the unmodified key is used instead.
/// - A space character is the named key `SPC`, and a control character is not printable.
pub fn chord_from_parts(
    logical: Option<KeyPart>,
    unmodified: Option<KeyPart>,
    mut modifiers: Modifiers,
) -> Option<KeyChord> {
    if let Some(named) = named(logical).or_else(|| named(unmodified)) {
        if named == NamedKey::Space && modifiers == Modifiers::SHIFT {
            // Holding shift across a space while typing capitals must still type the space.
            modifiers.shift = false;
        }
        return Some(KeyChord::new(modifiers, Key::Named(named)));
    }

    let with_layout = printable(logical);
    let plain = printable(unmodified);
    let composed_by_option = |c: char| modifiers.meta && !c.is_ascii();
    match (with_layout, plain) {
        // The layout already applied shift, so it is not a modifier of the chord any more.
        (Some(c), plain) if plain.is_none() || !composed_by_option(c) => {
            modifiers.shift = false;
            Some(KeyChord::new(modifiers, Key::Char(c)))
        }
        // `KeyChord::new` folds shift into letters and keeps it on everything else.
        (_, Some(c)) => Some(KeyChord::new(modifiers, Key::Char(c))),
        _ => None,
    }
}

fn named(part: Option<KeyPart>) -> Option<NamedKey> {
    match part? {
        KeyPart::Named(named) => Some(named),
        KeyPart::Char(' ') => Some(NamedKey::Space),
        KeyPart::Char(_) => None,
    }
}

fn printable(part: Option<KeyPart>) -> Option<char> {
    match part? {
        KeyPart::Char(c) if !c.is_control() => Some(c),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Modifiers = Modifiers::NONE;

    fn chord(logical: Option<KeyPart>, unmodified: Option<KeyPart>, mods: Modifiers) -> String {
        match chord_from_parts(logical, unmodified, mods) {
            Some(chord) => chord.to_string(),
            None => "(none)".to_owned(),
        }
    }

    fn ch(c: char) -> Option<KeyPart> {
        Some(KeyPart::Char(c))
    }

    // The winit front end's translation table (shell/src/keys.rs) covers the rules in depth;
    // this checks them without a window system's key types.
    // spec: input/keymaps#R8, input/keymaps#R9, input/keymaps#R10
    #[test]
    fn parts_become_chords() {
        let meta = Modifiers { meta: true, ..NONE };
        let ctrl_shift = Modifiers {
            ctrl: true,
            shift: true,
            ..NONE
        };
        assert_eq!(chord(ch('a'), ch('a'), NONE), "a");
        assert_eq!(chord(ch('A'), ch('a'), Modifiers::SHIFT), "A");
        assert_eq!(chord(ch('?'), ch('/'), ctrl_shift), "C-?");
        assert_eq!(chord(ch(' '), None, Modifiers::SHIFT), "SPC");
        assert_eq!(chord(ch(' '), None, ctrl_shift), "C-S-SPC");
        assert_eq!(chord(ch('∫'), ch('b'), meta), "M-b");
        assert_eq!(chord(ch('∫'), None, meta), "M-∫");
        assert_eq!(chord(ch('\u{3}'), ch('c'), Modifiers::CTRL), "C-c");
        let left = Some(KeyPart::Named(NamedKey::Left));
        assert_eq!(chord(left, None, Modifiers::SHIFT), "S-<left>");
        assert_eq!(chord(None, ch('e'), meta), "M-e");
        assert_eq!(chord(None, None, NONE), "(none)");
        assert_eq!(chord(ch('\u{3}'), None, NONE), "(none)");
    }
}
