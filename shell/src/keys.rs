//! Translation from winit key events to key chords (docs/reference/protocol.md §10).
//!
//! Every key goes through here and then through the core's keymap, including plain typing:
//! the shell never inserts text itself. What the system's input methods compose (the accent
//! menu, Dictation, Kotoeri) does not come through here but as `WindowEvent::Ime`, to the
//! editor's system text (spec/input/keymaps.md#R106 to #R110).
//!
//! This file only says what winit's key types mean. The rules for combining a key with its
//! modifiers are the engine's ([`chord_from_parts`]), shared with other front ends.

use petra::keys::{chord_from_parts, KeyPart};
use petra::{KeyChord, Modifiers, NamedKey};
use winit::keyboard::{Key as WinitKey, ModifiersState, NamedKey as WinitNamed};

/// The chord for one key press, or `None` if the key is not one a chord can name (a bare
/// modifier, a dead key, a media key).
///
/// `logical` is the key with the keyboard layout and the held modifiers applied (winit's
/// `KeyEvent::logical_key`); `unmodified` is the same key with no modifiers applied
/// (`key_without_modifiers`), if the platform can tell.
///
/// Control is `C-`, Option/Alt is `M-`, Command is `s-`. See [`chord_from_parts`] for how
/// shift is folded and for characters macOS composes with Option; the window also asks macOS
/// not to compose with Option at all, so the latter is a second line of defence.
pub fn chord_from_key(
    logical: &WinitKey,
    unmodified: Option<&WinitKey>,
    mods: ModifiersState,
) -> Option<KeyChord> {
    let modifiers = Modifiers {
        ctrl: mods.control_key(),
        meta: mods.alt_key(),
        super_: mods.super_key(),
        shift: mods.shift_key(),
    };
    chord_from_parts(key_part(logical), unmodified.and_then(key_part), modifiers)
}

/// What a key produces: a named key or a single character.
fn key_part(key: &WinitKey) -> Option<KeyPart> {
    match key {
        WinitKey::Named(named) => named_key(*named).map(KeyPart::Named),
        WinitKey::Character(text) => {
            let mut chars = text.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => Some(KeyPart::Char(c)),
                _ => None,
            }
        }
        _ => None,
    }
}

fn named_key(named: WinitNamed) -> Option<NamedKey> {
    Some(match named {
        WinitNamed::Enter => NamedKey::Return,
        WinitNamed::Tab => NamedKey::Tab,
        WinitNamed::Space => NamedKey::Space,
        WinitNamed::Escape => NamedKey::Escape,
        WinitNamed::Backspace => NamedKey::Backspace,
        WinitNamed::Delete => NamedKey::Delete,
        WinitNamed::ArrowLeft => NamedKey::Left,
        WinitNamed::ArrowRight => NamedKey::Right,
        WinitNamed::ArrowUp => NamedKey::Up,
        WinitNamed::ArrowDown => NamedKey::Down,
        WinitNamed::Home => NamedKey::Home,
        WinitNamed::End => NamedKey::End,
        WinitNamed::PageUp => NamedKey::PageUp,
        WinitNamed::PageDown => NamedKey::PageDown,
        WinitNamed::F1 => NamedKey::F(1),
        WinitNamed::F2 => NamedKey::F(2),
        WinitNamed::F3 => NamedKey::F(3),
        WinitNamed::F4 => NamedKey::F(4),
        WinitNamed::F5 => NamedKey::F(5),
        WinitNamed::F6 => NamedKey::F(6),
        WinitNamed::F7 => NamedKey::F(7),
        WinitNamed::F8 => NamedKey::F(8),
        WinitNamed::F9 => NamedKey::F(9),
        WinitNamed::F10 => NamedKey::F(10),
        WinitNamed::F11 => NamedKey::F(11),
        WinitNamed::F12 => NamedKey::F(12),
        _ => return None,
    })
}

/// Virtual key codes of the named keys (`kVK_*`), with the character AppKit reports for
/// each.
#[cfg(target_os = "macos")]
const APPKIT_NAMED: [(NamedKey, u16, char); 14] = [
    (NamedKey::Return, 36, '\r'),
    (NamedKey::Tab, 48, '\t'),
    (NamedKey::Space, 49, ' '),
    (NamedKey::Escape, 53, '\u{1b}'),
    (NamedKey::Backspace, 51, '\u{7f}'),
    (NamedKey::Delete, 117, '\u{f728}'),
    (NamedKey::Left, 123, '\u{f702}'),
    (NamedKey::Right, 124, '\u{f703}'),
    (NamedKey::Down, 125, '\u{f701}'),
    (NamedKey::Up, 126, '\u{f700}'),
    (NamedKey::Home, 115, '\u{f729}'),
    (NamedKey::End, 119, '\u{f72b}'),
    (NamedKey::PageUp, 116, '\u{f72c}'),
    (NamedKey::PageDown, 121, '\u{f72d}'),
];

/// Virtual key codes of the character keys of a US keyboard, by what each types without
/// and with Shift.
#[cfg(target_os = "macos")]
const APPKIT_CHARS: &[(u16, char, char)] = &[
    (0, 'a', 'A'),
    (1, 's', 'S'),
    (2, 'd', 'D'),
    (3, 'f', 'F'),
    (4, 'h', 'H'),
    (5, 'g', 'G'),
    (6, 'z', 'Z'),
    (7, 'x', 'X'),
    (8, 'c', 'C'),
    (9, 'v', 'V'),
    (11, 'b', 'B'),
    (12, 'q', 'Q'),
    (13, 'w', 'W'),
    (14, 'e', 'E'),
    (15, 'r', 'R'),
    (16, 'y', 'Y'),
    (17, 't', 'T'),
    (18, '1', '!'),
    (19, '2', '@'),
    (20, '3', '#'),
    (21, '4', '$'),
    (22, '6', '^'),
    (23, '5', '%'),
    (24, '=', '+'),
    (25, '9', '('),
    (26, '7', '&'),
    (27, '-', '_'),
    (28, '8', '*'),
    (29, '0', ')'),
    (30, ']', '}'),
    (31, 'o', 'O'),
    (32, 'u', 'U'),
    (33, '[', '{'),
    (34, 'i', 'I'),
    (35, 'p', 'P'),
    (37, 'l', 'L'),
    (38, 'j', 'J'),
    (39, '\'', '"'),
    (40, 'k', 'K'),
    (41, ';', ':'),
    (42, '\\', '|'),
    (43, ',', '<'),
    (44, '/', '?'),
    (45, 'n', 'N'),
    (46, 'm', 'M'),
    (47, '.', '>'),
    (50, '`', '~'),
];

/// The chord for a key press as AppKit's key monitor reports it, before winit has seen it
/// (the web host decides from this who gets the key). Named keys are told by their key
/// code; everything else by the character the key produces with Shift applied.
#[cfg(target_os = "macos")]
pub fn chord_from_appkit(key: &edom_webview::Key) -> Option<KeyChord> {
    let modifiers = Modifiers {
        ctrl: key.control,
        meta: key.option,
        super_: key.command,
        shift: key.shift,
    };
    if let Some((named, _, _)) = APPKIT_NAMED
        .iter()
        .find(|(_, code, _)| *code == key.key_code)
    {
        return chord_from_parts(Some(KeyPart::Named(*named)), None, modifiers);
    }
    let mut chars = key.characters.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        return None;
    };
    chord_from_parts(Some(KeyPart::Char(c)), None, modifiers)
}

/// The key press that types `chord` on a US keyboard, for posting a real key event from a
/// test. `None` for a chord with no key there.
#[cfg(target_os = "macos")]
pub fn appkit_key(chord: KeyChord) -> Option<edom_webview::Key> {
    use petra::Key;
    let (key_code, character, shift) = match chord.key {
        Key::Named(named) => {
            let (_, code, c) = APPKIT_NAMED.iter().find(|(n, _, _)| *n == named)?;
            (*code, *c, chord.mods.shift)
        }
        Key::Char(c) => {
            let (code, plain, _) = APPKIT_CHARS
                .iter()
                .find(|(_, plain, shifted)| *plain == c || *shifted == c)?;
            (*code, c, chord.mods.shift || *plain != c)
        }
    };
    Some(edom_webview::Key {
        characters: character.to_string(),
        key_code,
        control: chord.mods.ctrl,
        option: chord.mods.meta,
        command: chord.mods.super_,
        shift,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: shell/app#R40, shell/app#R42
    #[cfg(target_os = "macos")]
    #[test]
    fn appkit_keys_and_chords_agree() {
        for text in [
            "a", "A", "/", "?", "ESC", "RET", "TAB", "SPC", "DEL", "C-x", "M-x", "s-h", "C-?",
            "<left>", "S-<left>", "s-L", "1", "!",
        ] {
            let chord: KeyChord = text.parse().unwrap();
            let key = appkit_key(chord).unwrap_or_else(|| panic!("{text} has a key"));
            let back = chord_from_appkit(&key).unwrap_or_else(|| panic!("{text} is a chord"));
            assert_eq!(back.to_string(), text);
        }
        assert!(appkit_key("é".parse().unwrap()).is_none());
    }

    const NONE: ModifiersState = ModifiersState::empty();
    const SHIFT: ModifiersState = ModifiersState::SHIFT;
    const CTRL: ModifiersState = ModifiersState::CONTROL;
    const ALT: ModifiersState = ModifiersState::ALT;
    const CMD: ModifiersState = ModifiersState::SUPER;

    fn ch(text: &str) -> WinitKey {
        WinitKey::Character(text.into())
    }

    fn named(key: WinitNamed) -> WinitKey {
        WinitKey::Named(key)
    }

    /// Translate and print in protocol key syntax.
    fn chord(logical: &WinitKey, unmodified: Option<&WinitKey>, mods: ModifiersState) -> String {
        match chord_from_key(logical, unmodified, mods) {
            Some(chord) => chord.to_string(),
            None => "(none)".to_owned(),
        }
    }

    // spec: input/keymaps#R8, input/keymaps#R9, input/keymaps#R10, shell/app#R40, shell/app#R42
    #[test]
    fn translation_table() {
        let space = || named(WinitNamed::Space);
        let table: Vec<(WinitKey, Option<WinitKey>, ModifiersState, &str)> = vec![
            // Plain typing.
            (ch("a"), Some(ch("a")), NONE, "a"),
            (ch("A"), Some(ch("a")), SHIFT, "A"),
            (ch("1"), Some(ch("1")), NONE, "1"),
            (ch("!"), Some(ch("1")), SHIFT, "!"),
            (ch("/"), Some(ch("/")), NONE, "/"),
            (ch("?"), Some(ch("/")), SHIFT, "?"),
            (ch("-"), Some(ch("-")), NONE, "-"),
            (ch("é"), Some(ch("é")), NONE, "é"),
            (ch("É"), Some(ch("é")), SHIFT, "É"),
            // Caps lock: an upper-case letter with no shift held.
            (ch("A"), Some(ch("a")), NONE, "A"),
            // Space, by name or as a character.
            (space(), Some(space()), NONE, "SPC"),
            (ch(" "), Some(ch(" ")), NONE, "SPC"),
            (space(), None, SHIFT, "SPC"),
            (space(), None, CTRL, "C-SPC"),
            (space(), None, CTRL | SHIFT, "C-S-SPC"),
            // Control.
            (ch("c"), Some(ch("c")), CTRL, "C-c"),
            (ch("/"), Some(ch("/")), CTRL, "C-/"),
            (ch("?"), Some(ch("/")), CTRL | SHIFT, "C-?"),
            (ch("A"), Some(ch("a")), CTRL | SHIFT, "C-A"),
            // Platforms that report control characters for control+letter.
            (ch("\u{3}"), Some(ch("c")), CTRL, "C-c"),
            (ch("\u{3}"), Some(ch("c")), CTRL | SHIFT, "C-C"),
            // Option is Meta. With composition disabled the layout key is used as is.
            (ch("x"), Some(ch("x")), ALT, "M-x"),
            (ch("X"), Some(ch("x")), ALT | SHIFT, "M-X"),
            (ch("<"), Some(ch(",")), ALT | SHIFT, "M-<"),
            // With composition on, macOS reports a symbol; fall back to the unmodified key.
            (ch("≈"), Some(ch("x")), ALT, "M-x"),
            (ch("∫"), Some(ch("b")), ALT, "M-b"),
            (ch("ı"), Some(ch("b")), ALT | SHIFT, "M-B"),
            (ch("¯"), Some(ch(",")), ALT | SHIFT, "M-S-,"),
            (ch("∫"), Some(ch("b")), CTRL | ALT, "C-M-b"),
            // A layout whose plain key is not ASCII keeps it.
            (ch("é"), Some(ch("é")), ALT, "M-é"),
            (ch("É"), Some(ch("é")), ALT | SHIFT, "M-É"),
            // Command is super.
            (ch("z"), Some(ch("z")), CMD, "s-z"),
            (ch("Z"), Some(ch("z")), CMD | SHIFT, "s-Z"),
            (ch("s"), Some(ch("s")), CTRL | ALT | CMD, "C-M-s-s"),
            // The workspace keys and quit. The window has no menu to take them first.
            (ch("h"), Some(ch("h")), CMD, "s-h"),
            (ch("j"), Some(ch("j")), CMD, "s-j"),
            (ch("k"), Some(ch("k")), CMD, "s-k"),
            (ch("l"), Some(ch("l")), CMD, "s-l"),
            (ch("q"), Some(ch("q")), CMD, "s-q"),
            (ch("H"), Some(ch("h")), CMD | SHIFT, "s-H"),
            // Named keys keep shift as a modifier.
            (named(WinitNamed::Enter), None, NONE, "RET"),
            (named(WinitNamed::Tab), None, NONE, "TAB"),
            (named(WinitNamed::Tab), None, SHIFT, "S-TAB"),
            (named(WinitNamed::Escape), None, NONE, "ESC"),
            (named(WinitNamed::Backspace), None, NONE, "DEL"),
            (named(WinitNamed::Backspace), None, ALT, "M-DEL"),
            (named(WinitNamed::Delete), None, NONE, "<delete>"),
            (named(WinitNamed::ArrowLeft), None, NONE, "<left>"),
            (named(WinitNamed::ArrowLeft), None, SHIFT, "S-<left>"),
            (named(WinitNamed::ArrowRight), None, ALT, "M-<right>"),
            (named(WinitNamed::ArrowUp), None, CTRL, "C-<up>"),
            (named(WinitNamed::ArrowDown), None, CMD, "s-<down>"),
            (named(WinitNamed::Home), None, NONE, "<home>"),
            (named(WinitNamed::End), None, NONE, "<end>"),
            (named(WinitNamed::PageUp), None, NONE, "<prior>"),
            (named(WinitNamed::PageDown), None, NONE, "<next>"),
            (named(WinitNamed::F1), None, NONE, "<f1>"),
            (named(WinitNamed::F12), None, CTRL, "C-<f12>"),
            // No unmodified key available: trust the layout key.
            (ch("a"), None, NONE, "a"),
            (ch("A"), None, SHIFT, "A"),
            (ch("∫"), None, ALT, "M-∫"),
            // A dead key with Option held still names its unmodified key.
            (WinitKey::Dead(Some('´')), Some(ch("e")), ALT, "M-e"),
            // Keys that are not chords.
            (named(WinitNamed::Shift), None, SHIFT, "(none)"),
            (named(WinitNamed::Control), None, CTRL, "(none)"),
            (named(WinitNamed::Alt), None, ALT, "(none)"),
            (named(WinitNamed::Super), None, CMD, "(none)"),
            (named(WinitNamed::CapsLock), None, NONE, "(none)"),
            (named(WinitNamed::F13), None, NONE, "(none)"),
            (WinitKey::Dead(Some('´')), None, NONE, "(none)"),
            (ch("ab"), None, NONE, "(none)"),
            (ch(""), None, NONE, "(none)"),
        ];
        for (logical, unmodified, mods, expected) in table {
            assert_eq!(
                chord(&logical, unmodified.as_ref(), mods),
                expected,
                "logical {logical:?}, unmodified {unmodified:?}, mods {mods:?}"
            );
        }
    }

    // spec: input/keymaps#R8, input/keymaps#R9, input/keymaps#R10, shell/app#R40, shell/app#R42
    #[test]
    fn chords_round_trip_through_the_key_syntax() {
        let cases = [
            (ch("A"), SHIFT),
            (ch("?"), CTRL | SHIFT),
            (named(WinitNamed::ArrowLeft), SHIFT | ALT),
            (named(WinitNamed::Space), CTRL),
            (ch("-"), CTRL),
        ];
        for (key, mods) in cases {
            let chord = chord_from_key(&key, None, mods).expect("a chord");
            assert_eq!(chord.to_string().parse::<KeyChord>(), Ok(chord));
        }
    }

    /// Command with h, j, k and l, as winit reports them, run the workspace and buffer
    /// commands an init file binds them to, Command with Shift and l makes a workspace,
    /// and Command with q reaches the core (where an init file may make it do nothing).
    // spec: shell/app#R43
    #[test]
    fn command_chords_reach_the_workspace_commands() {
        use petra::KeyOutcome;

        let mut editor = petra::Editor::new();
        for (key, command) in [
            ("s-L", "workspace-new"),
            ("s-h", "workspace-left"),
            ("s-l", "workspace-right"),
            ("s-j", "next-buffer"),
            ("s-k", "previous-buffer"),
            ("s-q", "ignore"),
        ] {
            editor
                .bind_key_from_lisp("global", key, command, None)
                .unwrap();
        }
        let mut press = |letter: &str, mods: ModifiersState| {
            let (key, plain) = (ch(letter), ch(&letter.to_lowercase()));
            let chord = chord_from_key(&key, Some(&plain), mods).expect("a chord");
            match editor.handle_key(chord) {
                KeyOutcome::Ran { command } => {
                    let workspace = editor.current_workspace();
                    (command, editor.workspace_index(workspace).unwrap())
                }
                other => panic!("s-{letter}: {other:?}"),
            }
        };
        assert_eq!(press("L", CMD | SHIFT), ("workspace-new".to_owned(), 1));
        assert_eq!(press("h", CMD), ("workspace-left".to_owned(), 0));
        assert_eq!(press("l", CMD), ("workspace-right".to_owned(), 1));
        assert_eq!(press("j", CMD), ("next-buffer".to_owned(), 1));
        assert_eq!(press("k", CMD), ("previous-buffer".to_owned(), 1));
        // s-q does nothing, as in the owner's ui.el (decisions 0027, 0035).
        assert_eq!(press("q", CMD).0, "ignore");
        assert!(!editor.take_requests().quit);
    }

    // spec: shell/app#R41
    #[test]
    fn typing_and_default_bindings_reach_the_core() {
        let mut editor = petra::Editor::new();
        let typed = [
            (ch("h"), Some(ch("h")), NONE),
            (ch("I"), Some(ch("i")), SHIFT),
            (named(WinitNamed::Space), None, SHIFT),
            (named(WinitNamed::Enter), None, NONE),
            (ch("x"), Some(ch("x")), NONE),
            (named(WinitNamed::Backspace), None, NONE),
        ];
        for (logical, unmodified, mods) in typed {
            let chord = chord_from_key(&logical, unmodified.as_ref(), mods).expect("a chord");
            editor.handle_key(chord);
        }
        assert_eq!(editor.text(), "hI \n");

        // C-/ and C-? are the default undo and redo bindings.
        let undo = chord_from_key(&ch("/"), Some(&ch("/")), CTRL).unwrap();
        editor.handle_key(undo);
        assert_ne!(editor.text(), "hI \n");
        let redo = chord_from_key(&ch("?"), Some(&ch("/")), CTRL | SHIFT).unwrap();
        editor.handle_key(redo);
        assert_eq!(editor.text(), "hI \n");
    }

    /// A block or linewise insert typed as the app gets it: keys as winit reports them, and
    /// in insert state (where the system's input methods are on) text the system commits,
    /// typed through the app's own loop, then `ESC` and `DEL`. Everything reaches every
    /// line, deletions before the column included, as one undo step (evil.md R44, R157).
    // spec: input/evil#R44, input/evil#R157, input/evil#R159
    #[test]
    fn block_and_linewise_inserts_typed_as_the_app_gets_them() {
        use petra::edom_core::{Editor, Op, TxnSource};
        fn editor(text: &str, point: usize) -> Editor {
            let mut ed = Editor::new();
            let insert = Op::Insert {
                pos: 0,
                text: text.to_owned(),
            };
            let buffer = ed.current_buffer();
            ed.apply_ops(buffer, &[insert], TxnSource::Native, None)
                .unwrap();
            ed.set_point(buffer, point).unwrap();
            ed.set_evil(true);
            ed
        }
        enum Input {
            Key(WinitKey, Option<WinitKey>, ModifiersState),
            Commit(&'static str),
        }
        use Input::{Commit, Key};
        fn feed(ed: &mut Editor, inputs: Vec<Input>) {
            for input in inputs {
                match input {
                    Key(logical, unmodified, mods) => {
                        let chord =
                            chord_from_key(&logical, unmodified.as_ref(), mods).expect("a chord");
                        ed.handle_key(chord);
                    }
                    Commit(text) => {
                        assert!(ed.system_text_taken(), "the input methods are on");
                        crate::app::type_system_text(
                            ed,
                            text,
                            |ed| ed,
                            |ed, chord| {
                                ed.handle_key(chord);
                            },
                        );
                    }
                }
            }
        }
        let key = |c: &str| Key(ch(c), Some(ch(&c.to_lowercase())), NONE);
        let shifted = |c: &str| Key(ch(c), Some(ch(&c.to_lowercase())), SHIFT);
        let ctrl_v = || Key(ch("\u{16}"), Some(ch("v")), CTRL);
        let esc = || Key(named(WinitNamed::Escape), None, NONE);
        let del = || Key(named(WinitNamed::Backspace), None, NONE);

        // (1) C-v j j I, typed keys and committed text, ESC.
        let mut ed = editor("abcd\nabcd\nabcd", 1);
        feed(
            &mut ed,
            vec![
                ctrl_v(),
                key("j"),
                key("j"),
                shifted("I"),
                key("x"),
                Commit("yz"),
                esc(),
            ],
        );
        assert_eq!(ed.text(), "axyzbcd\naxyzbcd\naxyzbcd");
        feed(&mut ed, vec![key("u")]);
        assert_eq!(ed.text(), "abcd\nabcd\nabcd", "one undo step");

        // (2) V j A, then I.
        let mut ed = editor("a\nbc\nd", 0);
        feed(
            &mut ed,
            vec![shifted("V"), key("j"), shifted("A"), Commit(";"), esc()],
        );
        assert_eq!(ed.text(), "a;\nbc;\nd");
        let mut ed = editor("  a\n  b", 0);
        feed(
            &mut ed,
            vec![shifted("V"), key("j"), shifted("I"), key("-"), esc()],
        );
        assert_eq!(ed.text(), "  -a\n  -b");

        // (3) C-v down a column of indentation, I, DEL DEL, ESC.
        let mut ed = editor("    a\n    b\n    c", 4);
        feed(
            &mut ed,
            vec![
                ctrl_v(),
                key("j"),
                key("j"),
                shifted("I"),
                del(),
                del(),
                esc(),
            ],
        );
        assert_eq!(ed.text(), "  a\n  b\n  c");
        // `.` does it again from point.
        feed(&mut ed, vec![key("0"), key("l"), key("l"), key(".")]);
        assert_eq!(ed.text(), "a\nb\nc");
    }

    /// The system's input methods are never simply turned on: each window follows the
    /// editor's answer (`system_text_taken`, through `sync_ime`), and what they give comes
    /// in as `WindowEvent::Ime` to the editor's system text, not as keys.
    // spec: input/keymaps#R74, input/keymaps#R106
    #[test]
    fn the_system_input_methods_follow_the_editor() {
        let app = include_str!("app.rs");
        assert!(!app.contains(concat!("set_ime_", "allowed(true)")));
        assert!(app.contains(concat!("system_text_", "taken()")));
        assert!(app.contains(concat!(
            "WindowEvent::",
            "Ime(Ime::Commit(text)) => self.system_text("
        )));
    }
}
