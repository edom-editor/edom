//! edom's own repeat for held keys, outside insert state (docs/design/decisions/evil.md EV-0017).
//!
//! macOS repeats a held key at the rate set in System Settings for every application. The
//! owner may want evil's keys (motions, scrolling, `x`, `u` ...) to repeat faster in edom only.
//! The front end asks [`Editor::repeats_held_key`] when a key goes down; if it says yes, the
//! front end ignores the system's repeats of that key and sends the chord again itself, after
//! [`KeyRepeat::delay`] and then every [`KeyRepeat::interval`], until the key comes up.
//! Text typed in insert state, keys a terminal's program or a web page gets, and keys typed
//! into a prompt keep the system's repeat.

use std::time::Duration;

use edom_protocol::{KeyChord, Value, WireError};

use crate::command::Command;
use crate::editor::Editor;
use crate::evil::EvilState;
use crate::here;
use crate::package::SettingKind;
use crate::settings::spec;

/// How a held key repeats in edom.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyRepeat {
    /// From the key going down to its first repeat.
    pub delay: Duration,
    /// Between repeats.
    pub interval: Duration,
}

impl KeyRepeat {
    pub const fn from_millis(delay: u64, interval: u64) -> KeyRepeat {
        KeyRepeat {
            delay: Duration::from_millis(delay),
            interval: Duration::from_millis(interval),
        }
    }
}

/// What the app uses unless an init file or `--key-repeat` says otherwise: faster than
/// macOS's fastest setting in System Settings (225 ms, then every 30 ms).
pub const DEFAULT_KEY_REPEAT: KeyRepeat = KeyRepeat::from_millis(180, 20);

/// The shortest interval accepted: one repeat per frame at 120 Hz.
pub const MIN_KEY_REPEAT_INTERVAL: Duration = Duration::from_millis(8);

/// What a key press must leave as it found for the key to be repeated while it is held:
/// the evil state, whether a prompt is open, and the current buffer. A key that changed
/// any of them (`V`, `C-v`, `:`, `RET` that runs a prompt's command, `ESC`) is not
/// repeated: a repeat would undo or redo what the press did (EV-0023).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RepeatContext {
    state: Option<EvilState>,
    prompt: bool,
    buffer: crate::BufferId,
}

/// The setting: `#f` for the system's repeat, or `(DELAY-MS INTERVAL-MS)`.
pub const KEY_REPEAT: &str = "key-repeat";

/// `repeat` as the setting's value.
fn repeat_value(repeat: Option<KeyRepeat>) -> Value {
    match repeat {
        None => Value::Bool(false),
        Some(r) => Value::List(vec![
            Value::Int(i64::try_from(r.delay.as_millis()).unwrap_or(i64::MAX)),
            Value::Int(i64::try_from(r.interval.as_millis()).unwrap_or(i64::MAX)),
        ]),
    }
}

/// The setting's value as a repeat: `Err` for a value of its type that is not one (`#t`,
/// a list of three).
fn repeat_of(value: &Value) -> Result<Option<KeyRepeat>, WireError> {
    match value {
        Value::Bool(false) => Ok(None),
        Value::List(items) => match items.as_slice() {
            // The delay 1 ms to 10 s, the interval 1 ms to 1 s, as `--key-repeat` takes
            // them (spec/input/keymaps.md#R82, spec/shell/app.md#R98).
            [Value::Int(delay), Value::Int(interval)]
                if (1..=KEY_REPEAT_MAX_MS).contains(delay)
                    && (1..=KEY_REPEAT_MAX_INTERVAL_MS).contains(interval) =>
            {
                let repeat = KeyRepeat::from_millis(*delay as u64, *interval as u64);
                Ok(Some(KeyRepeat {
                    interval: repeat.interval.max(MIN_KEY_REPEAT_INTERVAL),
                    ..repeat
                }))
            }
            _ => Err(bad_repeat()),
        },
        _ => Err(bad_repeat()),
    }
}

/// The longest delay `key-repeat` takes, in milliseconds.
pub const KEY_REPEAT_MAX_MS: i64 = 10_000;

/// The longest interval `key-repeat` takes, in milliseconds.
pub const KEY_REPEAT_MAX_INTERVAL_MS: i64 = 1_000;

fn bad_repeat() -> WireError {
    WireError::new(
        crate::minibuffer::BAD_INPUT,
        "key-repeat takes #f or (DELAY-MS INTERVAL-MS)",
    )
}

impl Editor {
    /// Turn edom's own key repeat on with `repeat`, or off with `None` (the system's repeat
    /// for every key): the setting `key-repeat`.
    pub fn set_key_repeat(&mut self, repeat: Option<KeyRepeat>) {
        let _ = self.set_setting(KEY_REPEAT, repeat_value(repeat));
    }

    /// A front end's default: the setting's default, so it applies unless the repeat was
    /// set (by an init file), and is what `reload-init` goes back to.
    pub fn set_default_key_repeat(&mut self, repeat: Option<KeyRepeat>) {
        let _ = self.set_setting_default(KEY_REPEAT, repeat_value(repeat));
    }

    /// edom's own repeat, if it is on.
    pub fn key_repeat(&self) -> Option<KeyRepeat> {
        self.setting_value(KEY_REPEAT)
            .and_then(|value| repeat_of(&value).ok())
            .flatten()
    }

    /// The context a held key's repeat depends on; see [`RepeatContext`].
    pub fn repeat_context(&self) -> RepeatContext {
        RepeatContext {
            state: self.evil_state(),
            prompt: self.minibuffer().is_some(),
            buffer: self.current_buffer(),
        }
    }

    /// How to repeat `chord`, held down, which was pressed in context `before`: `None` if
    /// edom does not repeat it ([`Editor::repeats_held_key`]) or the press changed the
    /// context. A front end asks after handling the press, and again before each repeat
    /// with the context of the first press.
    pub fn held_key_repeat(&self, chord: KeyChord, before: RepeatContext) -> Option<KeyRepeat> {
        if self.repeat_context() != before || !self.repeats_held_key(chord) {
            return None;
        }
        self.key_repeat()
    }

    /// Whether the front end is to repeat `chord` itself while it is held, rather than pass
    /// on the system's repeats: edom's repeat is on, evil is on and not in insert state, no
    /// prompt is open, and neither a terminal's program nor a web page takes the key.
    pub fn repeats_held_key(&self, _chord: KeyChord) -> bool {
        if self.key_repeat().is_none() || self.minibuffer().is_some() {
            return false;
        }
        match self.evil_state() {
            Some(EvilState::Insert) | None => return false,
            Some(_) => {}
        }
        let buffer = self.current_buffer();
        // A page scrolls natively while its key is held (WV-0017), and its keys may be the
        // page's own; a terminal with the keyboard gets its keys as typed.
        !(self.is_web_page(buffer) || self.terminal_keys_owner().is_some())
    }
}

fn millis(value: Option<&Value>) -> Option<u64> {
    match value {
        Some(Value::Int(n)) if *n >= 0 => Some(*n as u64),
        Some(Value::Str(s)) => s.trim().parse().ok(),
        _ => None,
    }
}

/// The value is one of the setting's type that is not a repeat.
fn check_repeat(ed: &mut Editor, _: Option<crate::BufferId>) -> Result<(), WireError> {
    let value = ed.setting_value(KEY_REPEAT).unwrap_or(Value::Bool(false));
    repeat_of(&value).map(|_| ())
}

pub(crate) fn install(ed: &mut Editor) {
    ed.define_core_setting(
        spec(
            KEY_REPEAT,
            SettingKind::Or(&[SettingKind::Bool, SettingKind::ListOf(&SettingKind::Int)]),
            Value::Bool(false),
            "How held keys repeat outside insert state: (DELAY-MS INTERVAL-MS), or #f for \
             the system's repeat everywhere. Typing in insert state, terminals and web pages \
             always use the system's repeat. The app's default is (180 20).",
        ),
        Some(check_repeat),
    );
    ed.define_command(
        Command::new(
            "set-key-repeat",
            edom_protocol::Effect::Local,
            "Set how held keys repeat outside insert state: M-x set-key-repeat with DELAY-MS \
             INTERVAL-MS, or \"off\" for the system's repeat everywhere; the setting \
             key-repeat. Typing in insert state, terminals and web pages always use the system's \
             repeat. Without arguments, say the current setting. From an init file: (setopt \
             key-repeat '(180 20)).",
            here!(),
        )
        .run(|ed, inv| {
            let first = inv.args.first();
            if matches!(first, Some(Value::Str(s)) if s.trim() == "off")
                || matches!(first, Some(Value::Bool(false)))
            {
                ed.set_setting(KEY_REPEAT, Value::Bool(false))?;
                ed.set_message("Key repeat: the system's");
                return Ok(());
            }
            match (millis(first), millis(inv.args.get(1))) {
                (None, None) if inv.args.is_empty() => {
                    let text = match ed.key_repeat() {
                        Some(r) => format!(
                            "Key repeat: after {} ms, every {} ms (outside insert state)",
                            r.delay.as_millis(),
                            r.interval.as_millis()
                        ),
                        None => "Key repeat: the system's".to_owned(),
                    };
                    ed.set_message(text);
                    Ok(())
                }
                (Some(delay), Some(interval)) => ed.set_setting(
                    KEY_REPEAT,
                    repeat_value(Some(KeyRepeat::from_millis(delay, interval))),
                ),
                _ => Err(WireError::new(
                    crate::minibuffer::BAD_INPUT,
                    "set-key-repeat takes DELAY-MS and INTERVAL-MS, or \"off\"",
                )),
            }
        }),
    );
}
