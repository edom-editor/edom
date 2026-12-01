//! Keyboard macros (docs/spec/input/kmacro.md, decision 0173): the keys the owner types,
//! recorded and typed again, as Emacs's kmacro and evil's `q` and `@` do.
//!
//! **Recording** happens where keys come in ([`Editor::handle_key`]): while a macro is
//! being defined, every key the owner types at the top (not one a command types for him:
//! `.`, `:normal`, a macro's own keys) is kept, keys answering prompts among them, as Emacs
//! keeps keys and not commands. The keys of the command that ends the recording are cut
//! off. A key typed into a secret prompt, a page or a terminal's program ends the
//! recording instead of being kept: a password is never part of a macro.
//!
//! **Playing** feeds the keys through [`Editor::handle_key`] again. A playback that a key
//! or a command at the top starts is *scheduled*: it runs after that command, in slices,
//! driven by the session ([`Editor::kmacro_next_key`], [`Editor::kmacro_after_key`]) so
//! that a Lisp command in the macro runs in the Lisp runtime and `C-g` between slices
//! stops it; with no session the core drives it itself. A macro a playing macro's key
//! calls (`@b` inside `@a`) is spliced into the keys still to come, as Vim's typeahead.
//! A macro started by keys a command types synchronously (`:normal @a`, `.`) is played
//! there and then (*inline*), the core alone.
//!
//! **Safety**: a command of class `external` that a macro's step would run is refused once,
//! the keys since the editor was last idle are put back, and the owner is asked; `y`
//! allows external commands for the rest of that playback, `n` stops it. A macro never
//! answers a question only the owner answers or a secret prompt: playback stops there.
//! Only the owner records and plays macros (the commands are owner-only, SEC-0091).
//! Macros are bounded in length, repeats and keys per playback.
//!
//! evil's `q` records into a register as text, Vim's notation of the keys, and `@` plays any
//! register's text as keys ([`crate::evil::registers`]): registers hold text and macros
//! alike, as in Vim. The last macro (`last-kbd-macro`) is what `C-x e` plays and what `@@`
//! plays when no register was played yet.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use edom_protocol::{BufferId, Effect, KeyChord, KeySeq, WireError};

use crate::command::Command;
use crate::editor::{Editor, KeyOutcome};
use crate::evil::{CharRead, CharUse, EvilState, EVIL_NORMAL_LAYER};
use crate::here;
use crate::minibuffer::{AfterPrompt, Candidate, Prompt};
use crate::mode_line::{ModeLineSegment, SegmentPlace, SegmentText};
use crate::txn::TxnKind;

/// The most keys a macro holds (spec/input/kmacro.md#R40).
pub const MACRO_KEYS_MAX: usize = 100_000;

/// The largest repeat count a playback takes (R41).
pub const REPEAT_MAX: u64 = 1_000_000;

/// The most keys one playback types, its repeats and the macros it calls included (R42).
pub const PLAY_KEYS_MAX: u64 = 10_000_000;

/// The most keys waiting to be typed in one playback, spliced macros included (R43).
pub const QUEUE_MAX: usize = 1_000_000;

/// The most keys the owner may type ahead while a macro plays; later ones are dropped (R44).
pub const TYPEAHEAD_MAX: usize = 256;

/// The most keys and the longest time one slice of a scheduled playback takes on the
/// editor's thread before the event loop runs again (R45).
pub const SLICE_KEYS: usize = 4096;
pub const SLICE_TIME: Duration = Duration::from_millis(8);

/// The longest keys typed there and then hold the editor's thread, where `C-g` is read
/// only through [`Editor::interrupt_flag`]: an inline playback (inside `.`, or a macro or
/// `:normal` inside another command), `@:` or `:normal` that cannot be scheduled. Then
/// they stop, saying how far they got (R126). At the top, `:normal`, `@:` and `@` are
/// scheduled playbacks, played in slices, which `C-g` stops.
pub const INLINE_TIME: Duration = Duration::from_secs(5);

/// How deep inline playbacks (`:normal @a` inside a macro inside `:normal` ...) may nest.
pub const INLINE_DEPTH_MAX: usize = 8;

/// Emacs's `kmacro-ring-max`: the macros kept besides the last one.
pub const RING_MAX: usize = 8;

/// The error kind of a refused macro command or a playback that cannot start.
pub const KMACRO_ERROR: &str = "kmacro-error";

/// The error kind of an `external` command a playing macro tried to run before the owner
/// allowed it: the playback asks, or stops.
pub const KMACRO_EXTERNAL: &str = "kmacro-external";

/// The commands of keyboard macros: only the owner runs them, whatever a principal was
/// granted (R70, `crate::principal::owner_only_command`).
pub(crate) const MACRO_COMMANDS: &[&str] = &[
    "evil-record-macro",
    "evil-execute-macro",
    "kmacro-start-macro",
    "kmacro-start-macro-or-insert-counter",
    "kmacro-end-macro",
    "kmacro-end-or-call-macro",
    "kmacro-end-and-call-macro",
    "kmacro-call-macro",
    "call-last-kbd-macro",
    "kmacro-end-or-call-macro-repeat",
    "kmacro-call-ring-2nd-repeat",
    "kmacro-cycle-ring-next",
    "kmacro-cycle-ring-previous",
    "kmacro-delete-ring-head",
    "kmacro-swap-ring",
    "kmacro-view-macro",
    "kmacro-view-macro-repeat",
    "kmacro-insert-counter",
    "kmacro-set-counter",
    "kmacro-add-counter",
    "kmacro-set-format",
    "kmacro-name-last-macro",
    "name-last-kbd-macro",
    "define-kbd-macro",
    "kmacro-bind-to-key",
    "insert-kbd-macro",
    "edit-kbd-macro",
    "kmacro-edit-macro",
    "edmacro-finish-edit",
    "edmacro-abort",
    "apply-macro-to-region-lines",
    "consult-kmacro",
    "start-kbd-macro",
    "end-kbd-macro",
    "execute-kbd-macro",
];

/// Where the macro being recorded goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacroTarget {
    /// `last-kbd-macro` (`C-x (`, F3).
    Last,
    /// An evil register, `a` to `z` or `0` to `9` (`q a`); the macro also becomes the last.
    Register(char),
}

/// A macro: its keys, and Emacs's counter and format that go with it in the ring.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Macro {
    pub keys: Arc<[KeyChord]>,
    pub counter: i64,
    pub format: String,
}

impl Macro {
    fn new(keys: Vec<KeyChord>) -> Macro {
        Macro {
            keys: keys.into(),
            counter: 0,
            format: "%d".to_owned(),
        }
    }
}

/// The macro being recorded.
#[derive(Debug)]
struct Recording {
    /// The keys typed since it started.
    keys: Vec<KeyChord>,
    /// Where the key sequence being typed began: a command that ends the recording cuts
    /// the keys there, and a key sequence that fails is taken out from there.
    seq_start: usize,
    target: MacroTarget,
    /// Keys that come before these: the macro appended to.
    base: Vec<KeyChord>,
    /// The serial of the prompt open when the recording started, if one was.
    prompt: Option<u64>,
    /// The prompt the keys go to now: its serial, where its keys begin, and whether its
    /// input was empty when they began (D13).
    in_prompt: Option<(u64, usize, bool)>,
}

impl Recording {
    fn len(&self) -> usize {
        self.base.len() + self.keys.len()
    }
}

/// What a playback waits for.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PlayState {
    Running,
    /// A Lisp command one of its keys ran went on in the background (the invoke id).
    WaitingLisp(u64),
    /// The owner is asked whether the macro may run the external command `command`.
    Asking {
        serial: u64,
        command: String,
    },
}

/// The editor as it was at a point where it was idle: what an external command refused
/// later goes back to.
#[derive(Debug, Clone)]
struct Stable {
    log: usize,
    buffer: BufferId,
    point: usize,
    /// The keys typed since.
    keys: Vec<KeyChord>,
    step: u64,
    /// What going back cannot undo, as it was (R128): the buffer's evil state, the
    /// buffers, the window layout, the Lisp commands the playback had run.
    state: Option<EvilState>,
    buffers: Vec<BufferId>,
    windows: u64,
    lisp_runs: u64,
}

/// Where a playback was between two rounds: a round that leaves it there changed nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Print {
    buffer: BufferId,
    point: usize,
    log: usize,
    prompt: Option<u64>,
}

#[derive(Debug)]
struct Playback {
    /// What it plays, for messages: `the keyboard macro`, `macro @a`.
    what: String,
    keys: Arc<[KeyChord]>,
    /// The keys still to type in this round, spliced macros' keys first.
    queue: VecDeque<KeyChord>,
    /// Rounds still to start after this one; `None`: until something stops it.
    rounds_left: Option<u64>,
    round: u64,
    /// Keys typed so far.
    step: u64,
    /// The key being typed or last typed, for messages.
    last_key: Option<KeyChord>,
    external_ok: bool,
    inline: bool,
    state: PlayState,
    stable: Option<Stable>,
    print: Option<Print>,
    /// The undo group its edits join, the buffer it is for, and the group held before.
    group: Option<(crate::txn::Group, BufferId, Option<crate::txn::Group>)>,
    /// Keys typed in the current slice, and when it began.
    slice: (usize, Option<Instant>),
    /// `apply-macro-to-region-lines`: the buffer and the marks of the lines still to do.
    lines: Option<(BufferId, VecDeque<crate::buffer::MarkId>)>,
    /// What to say when it has played to its end (`C-x e`'s `(Type e to repeat macro)`).
    done_message: Option<String>,
    /// It types a change `.` repeats (spec/input/evil.md#R131).
    dot: bool,
    /// Its keys came from outside edom (`@+`, `@*`, or `@"` of what another application
    /// copied): a yes lets only the command it names run, once, and each external command
    /// is asked about (D12, decided by the owner).
    outside: bool,
    /// The external command the owner said yes to, for an `outside` playback.
    allowed_once: Option<String>,
    /// It is `:normal`'s: each round is the keys on one line, a failing key ends that
    /// line, not the playback, and a line ends as `:normal` ends one (R126).
    normal: bool,
    /// The current line of a `:normal` playback has been ended.
    line_ended: bool,
    /// Some of its keys are text another program may have written (`@"`, `@+`): they may
    /// not use the expression register (spec/input/evil.md#R145).
    foreign: bool,
    /// Whose keys it types: the principal that played it, read again
    /// (spec/security/principals.md#R76, R81).
    principal: crate::principal::Principal,
}

/// What a key a playback typed came to, as the session saw it.
#[derive(Debug, Clone)]
pub enum KmacroFed {
    /// It ran (or is pending: a prefix, a prompt that reads on).
    Done,
    /// Its command failed.
    Failed(WireError),
    /// It is bound to nothing.
    Unbound(KeySeq),
    /// Its Lisp command went on in the background: the playback waits for invoke `id`.
    Waiting(u64),
}

impl KmacroFed {
    /// What `outcome`, the core's alone, came to. A Lisp command cannot run without the
    /// session: it fails.
    pub fn of_core(outcome: &KeyOutcome) -> KmacroFed {
        match outcome {
            KeyOutcome::Pending | KeyOutcome::Ran { .. } => KmacroFed::Done,
            KeyOutcome::Failed { error, .. } => KmacroFed::Failed(error.clone()),
            KeyOutcome::Unbound(keys) => KmacroFed::Unbound(keys.clone()),
            KeyOutcome::Remote(invocation) => KmacroFed::Failed(WireError::new(
                crate::eval::NO_LISP,
                format!(
                    "{} is a Lisp command, which a macro typed here cannot run",
                    invocation.command
                ),
            )),
        }
    }
}

/// The keyboard macros' state.
#[derive(Debug, Default)]
pub(crate) struct Kmacro {
    recording: Option<Recording>,
    /// `last-kbd-macro`, with its counter and format.
    last: Option<Macro>,
    /// The older macros, newest first (Emacs's `kmacro-ring`).
    ring: VecDeque<Macro>,
    /// The register `@` played last (`:` for `@:`), which `@@` plays again.
    last_register: Option<char>,
    /// The playbacks: the scheduled one at the bottom, inline ones above it.
    stack: Vec<Playback>,
    /// The keys about to be played are text another program may have written
    /// ([`Playback::foreign`]).
    next_foreign: bool,
    /// The owner's keys typed while a macro played, to read after it.
    typeahead: VecDeque<(KeyChord, crate::principal::Principal)>,
    /// A session drives scheduled playbacks.
    driver: bool,
    /// The core is driving a playback itself now.
    driving: bool,
    /// How deep [`Editor::handle_key`] is.
    key_depth: u32,
    /// While a playback's key is being typed: the key depth it is typed at.
    feeding: Option<u32>,
    /// A command rang the bell while a macro's key was typed (a motion that cannot be
    /// made, the end of the buffer): the playback stops after the key.
    bell: Option<String>,
    /// An external command a playback's key tried to run.
    refused: Option<String>,
    /// For tests: the most keys a slice of a core-driven playback types.
    slice_keys: Option<usize>,
    /// What to say once the key being handled has run (its command would clear it).
    notice: Option<String>,
    /// Emacs's `kmacro-counter`, the value before its last addition, and its format (empty:
    /// `%d`).
    counter: i64,
    last_counter: i64,
    format: String,
    /// The macros made commands: `kmacro-name-last-macro`, `define-kbd-macro`, keys bound.
    named: HashMap<String, Arc<[KeyChord]>>,
    /// The key that repeats the last kmacro command, and that command (R83).
    repeat: Option<(KeyChord, &'static str)>,
    /// `kmacro-view-macro-repeat`: which macro it showed, and whether it was the last
    /// command.
    view: usize,
    viewing: bool,
    /// The macros' edit buffers and what each edits.
    edits: HashMap<BufferId, String>,
    /// The last macro as the setting `last-kbd-macro` was last told it.
    synced_last: Option<Arc<[KeyChord]>>,
    /// How many Lisp commands playbacks' keys have run (R128).
    lisp_runs: u64,
    /// The keys [`Editor::execute_kbd_macro`] plays next came from outside edom (D12).
    next_outside: bool,
    /// Set by the front end, from any thread, when the owner asks to stop (`C-g`) while
    /// the editor's thread is busy: work that cannot be sliced reads it (R126).
    interrupt: Arc<std::sync::atomic::AtomicBool>,
}

/// Whether `c` names a register `q` records into, as Vim's `q{0-9a-zA-Z"}`: the register,
/// and whether it appends.
fn register_name(c: char) -> Option<(char, bool)> {
    match c {
        'a'..='z' | '0'..='9' | '"' => Some((c, false)),
        'A'..='Z' => Some((c.to_ascii_lowercase(), true)),
        _ => None,
    }
}

fn kmacro_error(message: impl Into<String>) -> WireError {
    WireError::new(KMACRO_ERROR, message)
}

/// A macro's keys as text, as Emacs's `format-kbd-macro` writes them: runs of plain
/// characters as one word (`hello`), other keys by name (`C-a`, `RET`, `SPC`). Read back
/// by [`parse_keys`] into the same keys.
pub fn format_keys(keys: &[KeyChord]) -> String {
    let mut words: Vec<String> = Vec::new();
    let mut word = String::new();
    let flush = |word: &mut String, words: &mut Vec<String>| {
        if word.is_empty() {
            return;
        }
        // A word must read back as its characters: `RET` typed as R, E, T, or `C-x` typed
        // as C, -, x, is written a key at a time.
        let chars: Vec<KeyChord> = word.chars().map(KeyChord::char).collect();
        if word.chars().count() > 1 && parse_word(word).as_deref() == Some(&chars[..]) {
            words.push(std::mem::take(word));
        } else {
            words.extend(word.chars().map(|c| KeyChord::char(c).to_string()));
            word.clear();
        }
    };
    for chord in keys {
        match chord.text() {
            Some(c) if c != ' ' && !c.is_whitespace() => word.push(c),
            _ => {
                flush(&mut word, &mut words);
                words.push(chord.to_string());
            }
        }
    }
    flush(&mut word, &mut words);
    words.join(" ")
}

/// One word of [`parse_keys`]: a key by name (`C-x`, `RET`, `<f3>`, `a`), or plain
/// characters typed one by one (`hello`).
fn parse_word(word: &str) -> Option<Vec<KeyChord>> {
    if let Ok(chord) = word.parse::<KeyChord>() {
        return Some(vec![chord]);
    }
    if word.contains('-') && word.len() > 2 && word.as_bytes()[1] == b'-' {
        // A modifier that is not one: `X-y`.
        let first = word.chars().next()?;
        if "CMsS".contains(first) {
            return None;
        }
    }
    if word.starts_with('<') && word.ends_with('>') && word.len() > 2 {
        return None;
    }
    word.chars()
        .all(|c| !c.is_control() && !c.is_whitespace())
        .then(|| word.chars().map(KeyChord::char).collect())
}

/// Read keys as Emacs's `kbd` does: words separated by blanks, each a key by name or plain
/// characters typed one by one (`"C-a hello SPC world RET"`).
pub fn parse_keys(text: &str) -> Result<Vec<KeyChord>, WireError> {
    let mut keys = Vec::new();
    for word in text.split_whitespace() {
        let more =
            parse_word(word).ok_or_else(|| kmacro_error(format!("Not a key: {}", shown(word))))?;
        keys.extend(more);
        if keys.len() > MACRO_KEYS_MAX {
            return Err(too_long());
        }
    }
    Ok(keys)
}

fn too_long() -> WireError {
    kmacro_error(format!(
        "A keyboard macro has at most {MACRO_KEYS_MAX} keys"
    ))
}

fn shown(text: &str) -> String {
    crate::unicode::shown_name(text, 80)
}

/// Emacs's `kmacro-counter-format` applied to `n`: `%d`, `%02d`, `%x`, `%X`, `%o`, `%c`,
/// with text around it; `%%` is a percent sign.
pub fn format_counter(format: &str, n: i64) -> String {
    let mut out = String::new();
    let mut chars = format.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        let mut zero = false;
        let mut width = 0usize;
        if chars.peek() == Some(&'0') {
            zero = true;
            chars.next();
        }
        while let Some(d) = chars.peek().and_then(|c| c.to_digit(10)) {
            width = (width * 10 + d as usize).min(64);
            chars.next();
        }
        let body = match chars.next() {
            Some('d') => n.to_string(),
            Some('x') => format!("{n:x}"),
            Some('X') => format!("{n:X}"),
            Some('o') => format!("{n:o}"),
            Some('c') => u32::try_from(n)
                .ok()
                .and_then(char::from_u32)
                .map(String::from)
                .unwrap_or_default(),
            Some('%') => "%".to_owned(),
            Some(other) => format!("%{other}"),
            None => "%".to_owned(),
        };
        let pad = width.saturating_sub(body.chars().count());
        if zero && body.starts_with('-') {
            out.push('-');
            out.extend(std::iter::repeat_n('0', pad));
            out.push_str(&body[1..]);
        } else {
            out.extend(std::iter::repeat_n(if zero { '0' } else { ' ' }, pad));
            out.push_str(&body);
        }
    }
    out
}

impl Editor {
    // ----- what Lisp and the mode line read ---------------------------------------------

    /// Whether a macro is being recorded (Emacs's `defining-kbd-macro`).
    pub fn defining_kbd_macro(&self) -> bool {
        self.kmacro.recording.is_some()
    }

    /// The register the macro being recorded goes to, if it goes to one.
    pub fn kmacro_recording_register(&self) -> Option<char> {
        match self.kmacro.recording.as_ref()?.target {
            MacroTarget::Register(c) => Some(c),
            MacroTarget::Last => None,
        }
    }

    /// Whether a macro is being played (Emacs's `executing-kbd-macro`).
    pub fn executing_kbd_macro(&self) -> bool {
        !self.kmacro.stack.is_empty()
    }

    /// The last macro recorded (Emacs's `last-kbd-macro`).
    pub fn last_kbd_macro(&self) -> Option<&[KeyChord]> {
        self.kmacro.last.as_ref().map(|m| &m.keys[..])
    }

    /// The keys evil's register `name` holds (`a` to `z`, `0` to `9`, `-`; an upper-case
    /// letter names its lower-case register): its text read as keys. `None` when it was
    /// never set; text that does not read as keys (too long) reads as none.
    pub fn kmacro_register(&self, name: char) -> Option<Vec<KeyChord>> {
        let entry = self.evil_named_register(name)?;
        crate::evil::registers::text_to_keys(&entry.text).ok()
    }

    /// The named and numbered registers, read as keys, in name order.
    pub fn kmacro_registers(&self) -> Vec<(char, Vec<KeyChord>)> {
        ('0'..='9')
            .chain('a'..='z')
            .filter_map(|name| Some((name, self.kmacro_register(name)?)))
            .collect()
    }

    /// Make `keys` the last macro (Emacs's `(setq last-kbd-macro ...)`); the one it
    /// replaces goes to the ring.
    pub fn set_last_kbd_macro(&mut self, keys: Vec<KeyChord>) -> Result<(), WireError> {
        if keys.len() > MACRO_KEYS_MAX {
            return Err(too_long());
        }
        self.kmacro_push_last(Macro::new(keys));
        Ok(())
    }

    fn kmacro_push_last(&mut self, new: Macro) {
        if let Some(old) = self.kmacro.last.replace(new) {
            self.kmacro.ring.push_front(old);
            self.kmacro.ring.truncate(RING_MAX);
        }
    }

    // ----- recording --------------------------------------------------------------------

    /// Start recording a macro into `target`; `append` keeps the keys it holds and adds to
    /// them. Fails while one is being recorded, and for any principal but the owner.
    pub fn start_kbd_macro(&mut self, target: MacroTarget, append: bool) -> Result<(), WireError> {
        self.kmacro_owner_only("start-kbd-macro")?;
        if self.kmacro.recording.is_some() {
            return Err(kmacro_error("Already defining a keyboard macro"));
        }
        let base = match (append, target) {
            (false, _) => Vec::new(),
            (true, MacroTarget::Last) => self
                .kmacro
                .last
                .as_ref()
                .map(|m| m.keys.to_vec())
                .unwrap_or_default(),
            (true, MacroTarget::Register(c)) => self.evil_register_keys(c)?,
        };
        self.kmacro.recording = Some(Recording {
            keys: Vec::new(),
            seq_start: 0,
            target,
            base,
            prompt: self.minibuffer().map(crate::Minibuffer::serial),
            in_prompt: None,
        });
        self.kmacro_sync();
        if let MacroTarget::Register(c) = target {
            self.set_message(format!("Recording @{c}"));
        } else if append {
            self.set_message("Appending to keyboard macro...");
        } else {
            self.set_message("Defining keyboard macro...");
        }
        Ok(())
    }

    /// End the recording: the keys of the key sequence that ended it are left out, and the
    /// macro goes where it was meant to. Returns the macro's keys. An empty macro recorded
    /// for `last-kbd-macro` is dropped (Emacs's "Ignore empty macro"); an empty one for a
    /// register empties the register (`q a q`, Vim's idiom).
    pub fn end_kbd_macro(&mut self) -> Result<Vec<KeyChord>, WireError> {
        self.kmacro_owner_only("end-kbd-macro")?;
        let Some(mut rec) = self.kmacro.recording.take() else {
            return Err(kmacro_error("Not defining a keyboard macro"));
        };
        // Run by a key (`C-x )`, `q`, `M-x ... RET`): its keys are not the macro's. Run
        // otherwise (Lisp, a test), nothing is cut.
        if self.kmacro.key_depth > 0 {
            rec.keys.truncate(rec.seq_start);
        }
        let keys = self.kmacro_store(rec);
        self.kmacro_sync();
        Ok(keys)
    }

    /// Store what was recorded, with the keys it has.
    fn kmacro_store(&mut self, rec: Recording) -> Vec<KeyChord> {
        let added = rec.keys.len();
        let mut keys = rec.base;
        keys.extend(rec.keys);
        match rec.target {
            MacroTarget::Register(c) => {
                self.evil_store_macro(c, &keys);
                self.kmacro.last_register = Some(c);
                if !keys.is_empty() {
                    self.kmacro_push_last(Macro::new(keys.clone()));
                }
                self.set_message(format!("Recorded @{c}: {} keys", keys.len()));
            }
            MacroTarget::Last if keys.is_empty() => {
                self.set_message("Ignore empty macro");
            }
            MacroTarget::Last => {
                let appended = keys.len() > added;
                match self.kmacro.last.as_mut().filter(|_| appended) {
                    // Appending keeps the macro's counter and format.
                    Some(last) => last.keys = keys.clone().into(),
                    None => self.kmacro_push_last(Macro::new(keys.clone())),
                }
                self.kmacro.last_register = None;
                self.set_message("Keyboard macro defined");
            }
        }
        keys
    }

    /// Stop recording and keep what was recorded before the key that stopped it, saying
    /// why.
    fn kmacro_stop_recording(&mut self, why: &str) {
        if let Some(rec) = self.kmacro.recording.take() {
            self.kmacro_store(rec);
            self.kmacro.notice = Some(format!("Recording stopped: {why}"));
        }
    }

    /// `C-g` outside a prompt while recording: Emacs drops the macro being defined
    /// (keyboard-quit's `kmacro-keyboard-quit`), and so does edom; the last macro and the
    /// register stay as they were.
    /// Returns whether it dropped one.
    pub(crate) fn kmacro_keyboard_quit(&mut self) -> bool {
        self.minibuffer().is_none() && self.kmacro.recording.take().is_some()
    }

    /// Before an owner's key at the top: keep it in the macro being recorded. Returns
    /// whether it was kept.
    fn kmacro_record_key(&mut self, chord: KeyChord) -> bool {
        if self.kmacro.recording.is_none()
            || !self.allowed_now(crate::principal::RequestKind::KeepAsOwners)
            || self.running_deferred
        {
            return false;
        }
        // Secrets are never recorded (R50, R51).
        let secret = self.minibuffer().is_some_and(crate::Minibuffer::is_secret)
            || self.kills_refused_in(self.current);
        if secret {
            self.kmacro_stop_recording(
                "keys typed into a password prompt are never recorded; the macro ends before them",
            );
            return false;
        }
        if self.web_has_keys(self.current) || self.terminal_has_keys(self.current) {
            self.kmacro_stop_recording(
                "keys a page or a terminal's program takes are never recorded (a password may be among them); the macro ends before them",
            );
            return false;
        }
        // A question only the owner answers is answered by him, never by a macro (R52).
        if self.minibuffer().is_some_and(crate::Minibuffer::owner_only) {
            return false;
        }
        let prompt = self.minibuffer().map(crate::Minibuffer::serial);
        let empty = self.minibuffer().is_some_and(|m| m.input_text().is_empty());
        let idle = self.kmacro_idle();
        let Some(rec) = self.kmacro.recording.as_mut() else {
            return false;
        };
        if let Some(serial) = prompt {
            if rec.in_prompt.is_none_or(|(seen, _, _)| seen != serial) {
                rec.in_prompt = Some((serial, rec.keys.len(), empty));
            }
        }
        if idle && (prompt.is_none() || prompt == rec.prompt) {
            rec.seq_start = rec.keys.len();
        }
        if rec.len() >= MACRO_KEYS_MAX {
            self.kmacro_stop_recording(&format!(
                "a keyboard macro has at most {MACRO_KEYS_MAX} keys"
            ));
            return false;
        }
        rec.keys.push(chord);
        true
    }

    /// After a key [`Editor::kmacro_record_key`] kept: a key sequence bound to nothing, or
    /// whose command failed, outside a prompt, is taken out again, as Emacs keeps only the
    /// keys of commands that ran.
    /// The prompt `serial` was accepted with `answer`, a candidate other than what was
    /// typed (the first-ranked one, or one moved to): the macro records the candidate's
    /// text typed in full before the key that accepted it, so that playing it takes that
    /// candidate however the candidates rank then (D13). Only for a prompt whose input was
    /// empty when its keys began.
    pub(crate) fn kmacro_note_chosen(&mut self, serial: u64, answer: &str) {
        let Some(rec) = self.kmacro.recording.as_mut() else {
            return;
        };
        let Some((seen, start, true)) = rec.in_prompt else {
            return;
        };
        let typable = !answer.is_empty()
            && answer.chars().count() <= 1000
            && !answer.chars().any(char::is_control);
        if seen != serial || !typable || start >= rec.keys.len() {
            return;
        }
        let Some(accept) = rec.keys.last().copied() else {
            return;
        };
        if rec.base.len() + start + answer.chars().count() + 1 > MACRO_KEYS_MAX {
            return;
        }
        rec.keys.truncate(start);
        rec.keys.extend(answer.chars().map(KeyChord::char));
        rec.keys.push(accept);
        rec.in_prompt = None;
    }

    fn kmacro_recorded(&mut self, outcome: &KeyOutcome, in_prompt: bool) {
        let failed = matches!(outcome, KeyOutcome::Unbound(_) | KeyOutcome::Failed { .. });
        if let Some(rec) = self.kmacro.recording.as_mut() {
            if failed && !in_prompt {
                rec.keys.truncate(rec.seq_start);
            }
        }
    }

    /// Whether the editor is between key sequences: nothing pending, no prefix argument,
    /// no operator, count or character read of evil's.
    fn kmacro_idle(&self) -> bool {
        self.pending.is_empty()
            && self.prefix_arg().is_none()
            && !self.describing
            && self.evil.op.is_none()
            && self.evil.read.is_none()
            && self.evil.registers.pending.is_none()
            && self.keymap_wait.is_none()
    }

    // ----- keys coming in -----------------------------------------------------------------

    /// Before a key: the owner's key at the top while a macro plays waits until it has
    /// played, and `C-g` stops it (R30, R31). `Some` when the key was taken here.
    fn kmacro_intercept(&mut self, chord: KeyChord) -> Option<KeyOutcome> {
        let state = self.kmacro.stack.first().map(|p| p.state.clone())?;
        // Only the owner's keys wait for the playback (R30).
        if self.principal().is_guarded() {
            return None;
        }
        if let PlayState::Asking { .. } = state {
            // The keys answer the question.
            return None;
        }
        if chord == KeyChord::ctrl('g') {
            let stopped = self.kmacro_where("stopped by C-g");
            self.kmacro_stop_all();
            self.kmacro.typeahead.clear();
            let outcome = self.handle_key_as(self.acting.clone(), chord);
            self.set_message(stopped);
            return Some(outcome);
        }
        if self.kmacro.typeahead.len() < TYPEAHEAD_MAX {
            self.kmacro
                .typeahead
                .push_back((chord, self.acting.clone()));
        } else {
            self.set_message(format!(
                "A keyboard macro is playing: keys typed past {TYPEAHEAD_MAX} are dropped"
            ));
        }
        Some(KeyOutcome::Pending)
    }

    /// [`Editor::handle_key`]'s part: the key goes through recording and playback around
    /// `dispatch`.
    pub(crate) fn kmacro_key(
        &mut self,
        chord: KeyChord,
        dispatch: impl FnOnce(&mut Editor) -> KeyOutcome,
    ) -> KeyOutcome {
        let top = self.kmacro.key_depth == 0 && self.kmacro.feeding.is_none();
        if top {
            if let Some(outcome) = self.kmacro_intercept(chord) {
                return outcome;
            }
        }
        // `e` after `C-x e` and the like play again (R83); any other key ends that.
        let repeat = if top {
            self.kmacro_repeat_key(chord)
        } else {
            None
        };
        if top && repeat.is_none() {
            self.kmacro.viewing = false;
        }
        let in_prompt = self.minibuffer().is_some();
        let recorded = top && self.kmacro_record_key(chord);
        self.kmacro.key_depth += 1;
        let outcome = match repeat {
            Some(command) => self.run_with(command, None, Some(chord), Vec::new()),
            None => dispatch(self),
        };
        self.kmacro.key_depth -= 1;
        if recorded {
            self.kmacro_recorded(&outcome, in_prompt);
        }
        if let Some(notice) = self.kmacro.notice.take() {
            self.set_message(notice);
        }
        if self.kmacro.key_depth == 0 {
            self.kmacro_sync();
        }
        if self.kmacro.key_depth == 0 && self.kmacro.feeding.is_none() && !self.kmacro.driver {
            self.kmacro_drive();
        }
        outcome
    }

    // ----- playing ------------------------------------------------------------------------

    /// Play `keys` `count` times (`None` and 1: once; 0: until a step fails or a round
    /// changes nothing), for the owner. Where it plays depends on who asks (the module's
    /// comment): after the command at the top, inside the keys of a playing macro, or
    /// there and then inside `:normal` and `.`.
    pub fn execute_kbd_macro(
        &mut self,
        keys: &[KeyChord],
        count: Option<i64>,
        what: &str,
    ) -> Result<(), WireError> {
        self.kmacro_owner_only("execute-kbd-macro")?;
        let outside = std::mem::take(&mut self.kmacro.next_outside);
        if keys.is_empty() {
            return Ok(());
        }
        if keys.len() > MACRO_KEYS_MAX {
            return Err(too_long());
        }
        let rounds = match count {
            None => Some(1),
            Some(n) if n < 0 => {
                return Err(kmacro_error(
                    "A keyboard macro is played a count of 0 or more times",
                ))
            }
            Some(0) => None,
            Some(n) if n as u64 > REPEAT_MAX => {
                return Err(kmacro_error(format!(
                    "A keyboard macro repeats at most {REPEAT_MAX} times"
                )))
            }
            Some(n) => Some(n as u64),
        };
        let depth = self.kmacro.key_depth;
        // Called by a key a playing macro typed: its keys come next (R21).
        if self.kmacro.feeding == Some(depth) {
            self.kmacro_splice(keys, rounds)?;
            self.kmacro_spliced_into_normal();
            self.kmacro_mark_outside(outside);
            return Ok(());
        }
        // Inside keys a command types there and then (`:normal`, `.`): played now (R22).
        if depth >= 2 || self.evil.replaying {
            return self.kmacro_play_inline(keys, rounds, what);
        }
        // A Lisp command a playing macro ran: its keys come next.
        if !self.kmacro.stack.is_empty() {
            self.kmacro_splice(keys, rounds)?;
            self.kmacro_spliced_into_normal();
            self.kmacro_mark_outside(outside);
            return Ok(());
        }
        let mut playback = self.kmacro_playback(keys, rounds, what, false);
        playback.outside = outside;
        self.kmacro.stack.push(playback);
        self.kmacro_sync();
        Ok(())
    }

    fn kmacro_playback(
        &mut self,
        keys: &[KeyChord],
        rounds: Option<u64>,
        what: &str,
        inline: bool,
    ) -> Playback {
        let group = (!inline).then(|| {
            let group = self.fresh_group();
            (group, self.current, self.held_group)
        });
        Playback {
            what: what.to_owned(),
            keys: keys.into(),
            queue: keys.iter().copied().collect(),
            rounds_left: rounds.map(|n| n.saturating_sub(1)),
            round: 1,
            step: 0,
            last_key: None,
            external_ok: false,
            inline,
            state: PlayState::Running,
            stable: None,
            print: None,
            group,
            slice: (0, None),
            lines: None,
            done_message: None,
            dot: false,
            foreign: self.kmacro.next_foreign,
            outside: false,
            allowed_once: None,
            normal: false,
            line_ended: false,
            principal: self.acting.replayed(),
        }
    }

    /// The flag a front end sets (from any thread) when the owner types `C-g` while the
    /// editor's thread is busy with keys it cannot slice (R126).
    pub fn interrupt_flag(&self) -> Arc<std::sync::atomic::AtomicBool> {
        self.kmacro.interrupt.clone()
    }

    /// Whether the owner asked to stop since the last look (the flag is cleared).
    pub(crate) fn kmacro_interrupted(&self) -> bool {
        self.kmacro
            .interrupt
            .swap(false, std::sync::atomic::Ordering::SeqCst)
    }

    /// Whether keys a command asks for now may be played as a scheduled playback, after
    /// the command, in slices: at the top, for the owner, nothing playing or typed there
    /// and then.
    pub(crate) fn kmacro_may_schedule(&mut self) -> bool {
        self.kmacro.stack.is_empty()
            && self.kmacro.feeding.is_none()
            && self.kmacro.key_depth <= 1
            && !self.evil.replaying
            && self.evil.ex.normal_depth == 0
            && self.allowed_now(crate::principal::RequestKind::Macros {
                name: "kmacro-call-macro",
            })
    }

    /// `:normal KEYS` on the lines whose starts `lines` mark in `buffer`, as a scheduled
    /// playback: one round a line, one undo step, in slices, `C-g` stops it (R126). The
    /// keys are the owner's typed line: an external command among them runs without asking
    /// unless a macro is spliced in (R62).
    pub(crate) fn kmacro_play_normal(
        &mut self,
        buffer: BufferId,
        lines: Vec<crate::buffer::MarkId>,
        keys: Vec<KeyChord>,
    ) {
        let rounds = lines.len() as u64;
        let mut playback = self.kmacro_playback(&keys, Some(rounds), ":normal", false);
        playback.queue.clear();
        playback.rounds_left = Some(rounds);
        playback.round = 0;
        playback.lines = Some((buffer, lines.into_iter().collect()));
        playback.normal = true;
        playback.line_ended = true;
        playback.external_ok = true;
        self.kmacro.stack.push(playback);
        self.kmacro_sync();
    }

    /// 1 while a key of a `:normal` playback is typed: `:normal` inside it is one deeper
    /// (spec/input/evil.md#R96).
    pub(crate) fn kmacro_normal_depth(&self) -> usize {
        usize::from(
            self.kmacro.feeding.is_some() && self.kmacro.stack.last().is_some_and(|p| p.normal),
        )
    }

    /// A line of `:normal` ends as Vim's does: what its keys left unfinished is cancelled,
    /// a prompt they opened is aborted, and the state is normal; what they changed is the
    /// last change.
    fn kmacro_normal_line_end(&mut self) {
        self.evil_cancel_pending();
        self.cancel_prefix();
        self.pending.clear();
        if self.minibuffer().is_some() {
            self.abort_prompt();
        }
        if self.evil.state != EvilState::Normal {
            self.evil_set_state(EvilState::Normal);
        }
        self.evil_end_unit_here();
        self.evil.ex.normal_refused = false;
    }

    /// Keys from outside edom were spliced into the playing macro: from now on each external
    /// command it runs is asked about, whatever was said before (D12).
    fn kmacro_mark_outside(&mut self, outside: bool) {
        if !outside {
            return;
        }
        if let Some(top) = self.kmacro.stack.last_mut() {
            top.outside = true;
            top.external_ok = false;
        }
    }

    /// A macro was spliced into a `:normal` playback: its keys are not the owner's typed
    /// line, so external commands are asked about from now on (R62).
    fn kmacro_spliced_into_normal(&mut self) {
        if let Some(top) = self.kmacro.stack.last_mut().filter(|p| p.normal) {
            top.external_ok = false;
        }
    }

    /// `.` of a change that ran a Lisp command: play `keys` as a keyboard macro, so that the
    /// session runs the Lisp command and the keys after it wait for it. Inside a playing
    /// macro the keys come next (spliced); inside keys a command types there and then
    /// (`:normal`) nothing is played and `None` returned. Otherwise the playback is
    /// scheduled after the command that asked (`Some(true)`; spliced: `Some(false)`).
    pub(crate) fn kmacro_play_dot(&mut self, keys: &[KeyChord]) -> Result<Option<bool>, WireError> {
        // A playback types as the owner: `.` for another principal plays none (R123).
        self.kmacro_owner_only("evil-repeat")?;
        let depth = self.kmacro.key_depth;
        if self.kmacro.feeding == Some(depth) || (depth < 2 && !self.kmacro.stack.is_empty()) {
            self.kmacro_splice(keys, Some(1))?;
            return Ok(Some(false));
        }
        if depth >= 2 {
            return Ok(None);
        }
        let mut playback = self.kmacro_playback(keys, Some(1), "the repeat", false);
        playback.dot = true;
        self.kmacro.stack.push(playback);
        self.kmacro_sync();
        Ok(Some(true))
    }

    /// How many playbacks run, one inside another.
    pub(crate) fn kmacro_playbacks(&self) -> usize {
        self.kmacro.stack.len()
    }

    /// Whether the key being typed is one a playback typed.
    pub(crate) fn kmacro_feeding_key(&self) -> bool {
        self.kmacro.feeding.is_some()
    }

    /// Whether the key being typed is one a `.` played as a keyboard macro typed.
    pub(crate) fn kmacro_playing_dot(&self) -> bool {
        self.kmacro.feeding.is_some() && self.kmacro.stack.last().is_some_and(|p| p.dot)
    }

    /// Put `keys`, `rounds` times, before the keys still to come of the playback being
    /// fed (Vim's typeahead): a macro that calls itself goes on until a step fails or a
    /// round changes nothing (R23).
    fn kmacro_splice(&mut self, keys: &[KeyChord], rounds: Option<u64>) -> Result<(), WireError> {
        let Some(rounds) = rounds else {
            return Err(kmacro_error(
                "A macro called by a macro cannot repeat until it fails (count 0)",
            ));
        };
        let print = self.kmacro_print();
        let Some(playback) = self.kmacro.stack.last_mut() else {
            return Ok(());
        };
        if playback.print == Some(print) {
            let message = self.kmacro_where("it called a macro again without changing anything");
            self.kmacro_stop_all();
            self.set_message(message);
            return Ok(());
        }
        playback.print = Some(print);
        playback.foreign |= self.kmacro.next_foreign;
        let total = (keys.len() as u64).saturating_mul(rounds);
        if total.saturating_add(playback.queue.len() as u64) > QUEUE_MAX as u64 {
            let message = self.kmacro_where(&format!(
                "more than {QUEUE_MAX} keys would wait to be typed"
            ));
            self.kmacro_stop_all();
            self.set_message(message);
            return Ok(());
        }
        for _ in 0..rounds {
            for key in keys.iter().rev() {
                playback.queue.push_front(*key);
            }
        }
        Ok(())
    }

    /// Play a macro to its end now, the core alone (R22).
    fn kmacro_play_inline(
        &mut self,
        keys: &[KeyChord],
        rounds: Option<u64>,
        what: &str,
    ) -> Result<(), WireError> {
        let inline_depth = self.kmacro.stack.iter().filter(|p| p.inline).count();
        if inline_depth >= INLINE_DEPTH_MAX {
            return Err(kmacro_error("Keyboard macros nested too deeply"));
        }
        let playback = self.kmacro_playback(keys, rounds, what, true);
        self.kmacro.stack.push(playback);
        let mine = self.kmacro.stack.len();
        let outer_feeding = self.kmacro.feeding.take();
        let began = (self.monotonic)();
        while self.kmacro.stack.len() == mine {
            // Typed there and then, it is not sliced: it stops once it has run that long,
            // or when the owner asked (R126).
            let long = (self.monotonic)().saturating_duration_since(began) > INLINE_TIME;
            if long || self.kmacro_interrupted() {
                let why = match long {
                    true => format!(
                        "it ran {} s inside another command, which cannot be played in slices",
                        INLINE_TIME.as_secs()
                    ),
                    false => "stopped by C-g".to_owned(),
                };
                let message = self.kmacro_where(&why);
                self.kmacro_stop_all();
                self.set_message(message);
                break;
            }
            let Some(chord) = self.kmacro_next_key_of_top() else {
                break;
            };
            let outcome = self.kmacro_type(chord);
            self.kmacro_after_key(KmacroFed::of_core(&outcome));
        }
        // Whatever stopped it, its entry goes (a stop takes them all).
        self.kmacro.stack.truncate(mine - 1);
        self.kmacro.feeding = outer_feeding;
        Ok(())
    }

    /// For the session: say that it drives scheduled playbacks (keys a macro types that run
    /// Lisp commands go to the runtime).
    pub fn set_kmacro_driver(&mut self, on: bool) {
        self.kmacro.driver = on;
    }

    /// For tests: type at most `keys` keys of a core-driven playback per key handled, so
    /// that a key can come in while a macro plays. `None`: no limit (the default).
    pub fn set_kmacro_slice_keys(&mut self, keys: Option<usize>) {
        self.kmacro.slice_keys = keys;
    }

    /// Whether a scheduled playback has keys to type now: the front end calls the
    /// session's pump soon (`Engine::next_deadline`).
    pub fn kmacro_due(&self) -> bool {
        self.kmacro
            .stack
            .first()
            .is_some_and(|p| p.state == PlayState::Running)
            || (self.kmacro.stack.is_empty() && !self.kmacro.typeahead.is_empty())
    }

    /// Without a session: type the keys of the scheduled playback, a slice of them, and
    /// then the owner's keys that waited for it.
    fn kmacro_drive(&mut self) {
        if self.kmacro.driving {
            return;
        }
        self.kmacro.driving = true;
        while let Some((chord, principal, from_macro)) = self.kmacro_next_key_of() {
            let outcome = self.handle_key_as(principal, chord);
            if from_macro {
                self.kmacro_after_key(KmacroFed::of_core(&outcome));
            }
        }
        self.kmacro_settle();
        self.kmacro.driving = false;
    }

    /// Play more of the scheduled playback without a session, to its end: for headless
    /// callers that limited the slices.
    pub fn kmacro_finish(&mut self) {
        let limit = self.kmacro.slice_keys.take();
        self.kmacro_drive();
        self.kmacro.slice_keys = limit;
    }

    /// The next key to type for the scheduled playback, and whether it is the macro's (else
    /// a key the owner typed while it played). `None`: nothing now (it ended, it waits, the
    /// slice is used up). A macro's key is typed through [`Editor::handle_key`] and its
    /// outcome told with [`Editor::kmacro_after_key`].
    pub fn kmacro_next_key(&mut self) -> Option<(KeyChord, bool)> {
        self.kmacro_next_key_of()
            .map(|(chord, _, from_macro)| (chord, from_macro))
    }

    /// [`Editor::kmacro_next_key`] with whose key it is: the playback's principal, read
    /// again, for its keys; the principal that typed it for a key held while it played
    /// (spec/security/principals.md#R76, R81). The session types it as that principal's.
    pub fn kmacro_next_key_of(&mut self) -> Option<(KeyChord, crate::principal::Principal, bool)> {
        if self.kmacro.stack.is_empty() {
            self.kmacro_drop_typeahead_at_secret();
            return self
                .kmacro
                .typeahead
                .pop_front()
                .map(|(k, p)| (k, p, false));
        }
        if self.kmacro.stack.len() > 1 {
            // An inline playback runs; nothing for the driver.
            return None;
        }
        let principal = self.kmacro.stack.last().map(|p| p.principal.clone());
        if let Some(chord) = self.kmacro_next_key_of_top() {
            return principal.map(|p| (chord, p, true));
        }
        if self.kmacro.stack.is_empty() {
            self.kmacro_drop_typeahead_at_secret();
            return self
                .kmacro
                .typeahead
                .pop_front()
                .map(|(k, p)| (k, p, false));
        }
        None
    }

    /// Type `chord` of the top playback as its principal's.
    fn kmacro_type(&mut self, chord: KeyChord) -> KeyOutcome {
        let principal = self
            .kmacro
            .stack
            .last()
            .map_or_else(|| self.acting.replayed(), |p| p.principal.clone());
        self.handle_key_as(principal, chord)
    }

    /// The playback ended with a password prompt open: the keys the owner typed while it
    /// played were meant as commands, not as a password, and are dropped, saying how many
    /// (R125).
    fn kmacro_drop_typeahead_at_secret(&mut self) {
        let n = self.kmacro.typeahead.len();
        // A password prompt, or a terminal whose program reads a password (R137).
        let prompt = self.minibuffer().is_some_and(|m| m.is_secret());
        let terminal = !prompt
            && self
                .terminal_keys_owner()
                .is_some_and(|terminal| self.terminal_reads_secret(terminal));
        if n == 0 || !(prompt || terminal) {
            return;
        }
        self.kmacro.typeahead.clear();
        let keys = if n == 1 { "key" } else { "keys" };
        let what = match prompt {
            true => "a password prompt is open",
            false => "the terminal's program reads a password",
        };
        let dropped = format!("{n} {keys} typed while the macro played were dropped: {what}");
        let message = match self.message() {
            Some(before) if !before.is_empty() => format!("{before}; {dropped}"),
            _ => dropped,
        };
        self.set_message(message);
    }

    /// The next key of the top playback, after its checks.
    fn kmacro_next_key_of_top(&mut self) -> Option<KeyChord> {
        self.kmacro_check_question();
        // A `:normal` line whose keys are all typed ends before the next begins (R126).
        let line_over = self.kmacro.stack.last().is_some_and(|p| {
            p.normal && !p.line_ended && p.queue.is_empty() && p.state == PlayState::Running
        });
        if line_over {
            self.kmacro_normal_line_end();
            if let Some(top) = self.kmacro.stack.last_mut() {
                top.line_ended = true;
            }
        }
        let between = self.kmacro_idle();
        let idle = between && self.minibuffer().is_none();
        let print = self.kmacro_print();
        let now = (self.monotonic)();
        let driver = self.kmacro.driver;
        let slice_keys = self.kmacro.slice_keys;
        let playback = self.kmacro.stack.last_mut()?;
        if playback.state != PlayState::Running {
            return None;
        }
        // A slice ends after so many keys or so long (R45); inline playbacks run to
        // their end.
        if !playback.inline {
            let (typed, started) = &mut playback.slice;
            let started = *started.get_or_insert(now);
            let (keys, time) = match driver {
                true => (SLICE_KEYS, Some(SLICE_TIME)),
                false => (slice_keys.unwrap_or(usize::MAX), None),
            };
            let past = |times: u32| {
                *typed >= keys.saturating_mul(times as usize)
                    || time.is_some_and(|t| now.saturating_duration_since(started) >= t * times)
            };
            // Only between key sequences, so that a key served between slices never lands
            // inside one of the macro's (R127); past twice the bound, wherever it is.
            if (past(1) && between) || past(2) {
                playback.slice = (0, None);
                return None;
            }
        }
        // The round is over: another, or the end.
        if playback.queue.is_empty() {
            let again = match &mut playback.rounds_left {
                Some(0) => false,
                Some(n) => {
                    *n -= 1;
                    true
                }
                None => true,
            };
            if !again {
                self.kmacro_finish_top();
                return None;
            }
            // A round that changed nothing stops a playback until it fails (R24).
            if playback.rounds_left.is_none() && playback.print == Some(print) {
                self.kmacro_finish_top();
                return None;
            }
            // A `:normal` line starts afresh: a macro it calls is compared with itself
            // from there (R23), not with where the line before ended.
            playback.print = (!playback.normal).then_some(print);
            playback.round += 1;
            playback.line_ended = false;
            playback.queue.extend(playback.keys.iter().copied());
            // `apply-macro-to-region-lines`: each round starts at its line (R93).
            let line = playback
                .lines
                .as_mut()
                .and_then(|(buffer, marks)| Some((*buffer, marks.pop_front()?)));
            if let Some((buffer, mark)) = line {
                if !self.kmacro_go_to_line(buffer, mark) {
                    self.kmacro_finish_top();
                    return None;
                }
            }
        }
        // Where the editor is idle, an external command refused later goes back to (R61).
        let stable = idle.then(|| Stable {
            log: self.log.len(),
            buffer: self.current,
            point: self.point(),
            keys: Vec::new(),
            step: 0,
            state: self.evil_state_of(self.current),
            buffers: self.kmacro_buffers(),
            windows: self.window_layout_revision(),
            lisp_runs: self.kmacro.lisp_runs,
        });
        let playback = self.kmacro.stack.last_mut()?;
        if let Some(mut stable) = stable {
            stable.step = playback.step;
            playback.stable = Some(stable);
        }
        if playback.step >= PLAY_KEYS_MAX {
            let message =
                self.kmacro_where(&format!("a playback types at most {PLAY_KEYS_MAX} keys"));
            self.kmacro_stop_all();
            self.set_message(message);
            return None;
        }
        // The prompt the next key would go to: never one only the owner answers, a secret,
        // or one that opened by itself (R52, R53).
        if let Some(why) = self.kmacro_prompt_refusal() {
            let message = self.kmacro_where(&why);
            self.kmacro_stop_all();
            self.set_message(message);
            return None;
        }
        let depth = self.kmacro.key_depth;
        let playback = self.kmacro.stack.last_mut()?;
        let chord = playback.queue.pop_front()?;
        playback.step += 1;
        playback.slice.0 += 1;
        playback.last_key = Some(chord);
        if let Some(stable) = playback.stable.as_mut() {
            stable.keys.push(chord);
        }
        // Its edits join the playback's undo step while it stays in its buffer.
        if let Some((group, buffer, _)) = playback.group {
            if self.current == buffer && self.evil.state != EvilState::Insert {
                self.held_group = Some(group);
            }
        }
        self.kmacro.feeding = Some(depth + 1);
        self.kmacro.bell = None;
        self.kmacro.refused = None;
        Some(chord)
    }

    /// Why the next key must not be typed into the open prompt, if it must not.
    fn kmacro_prompt_refusal(&self) -> Option<String> {
        let prompt = self.minibuffer()?;
        let text = crate::unicode::shown_name(prompt.prompt().trim(), 60);
        if prompt.is_secret() {
            return Some(format!(
                "it reached a password prompt ({text}), which only you type into"
            ));
        }
        if prompt.owner_only() {
            return Some(format!("it reached a question only you answer ({text})"));
        }
        if prompt.guards_typed_ahead() {
            return Some(format!("a prompt it did not open appeared ({text})"));
        }
        None
    }

    /// Where the editor is, to tell whether a round changed anything.
    fn kmacro_print(&self) -> Print {
        Print {
            buffer: self.current,
            point: self.point(),
            log: self.log.len(),
            prompt: self.minibuffer().map(crate::Minibuffer::serial),
        }
    }

    /// After a key [`Editor::kmacro_next_key`] gave: stop at a failure (R25), wait for a
    /// Lisp command, ask about an external command (R60).
    pub fn kmacro_after_key(&mut self, fed: KmacroFed) {
        self.kmacro.feeding = None;
        let bell = self.kmacro.bell.take();
        let refused = self.kmacro.refused.take();
        if self.kmacro.stack.is_empty() {
            return;
        }
        if let Some(command) = refused {
            self.kmacro_ask_external(command);
            return;
        }
        // `:normal`: a key that fails, is bound to nothing or rings the bell ends its line's
        // keys, as Vim's does, and the next line begins (R126); so does a `:normal` inside
        // it refused for its depth (spec/input/evil.md#R96).
        let line_fails = matches!(fed, KmacroFed::Failed(_) | KmacroFed::Unbound(_))
            || bell.is_some()
            || self.evil.ex.normal_refused;
        if let Some(top) = self.kmacro.stack.last_mut().filter(|p| p.normal) {
            if line_fails && !matches!(fed, KmacroFed::Waiting(_)) {
                top.queue.clear();
                return;
            }
        }
        match fed {
            KmacroFed::Done => {}
            KmacroFed::Waiting(id) => {
                self.kmacro.lisp_runs += 1;
                if let Some(top) = self.kmacro.stack.last_mut() {
                    if top.inline {
                        let message = self.kmacro_where("a Lisp command went on in the background");
                        self.kmacro_stop_all();
                        self.set_message(message);
                    } else {
                        top.state = PlayState::WaitingLisp(id);
                    }
                }
                return;
            }
            KmacroFed::Failed(error) => {
                let message = self.kmacro_where(&error.message);
                self.kmacro_stop_all();
                self.set_message(message);
                return;
            }
            KmacroFed::Unbound(keys) => {
                let message = self.kmacro_where(&format!("{keys} is undefined"));
                self.kmacro_stop_all();
                self.set_message(message);
                return;
            }
        }
        if let Some(why) = bell {
            let message = self.kmacro_where(&why);
            self.kmacro_stop_all();
            self.set_message(message);
        }
    }

    /// The Lisp command the scheduled playback waited for has finished (`Ok`) or failed.
    pub fn kmacro_lisp_done(&mut self, id: u64, result: Result<(), WireError>) {
        let waiting = self
            .kmacro
            .stack
            .first()
            .is_some_and(|p| p.state == PlayState::WaitingLisp(id));
        if !waiting {
            return;
        }
        match result {
            Ok(()) => {
                if let Some(p) = self.kmacro.stack.first_mut() {
                    p.state = PlayState::Running;
                }
            }
            Err(error) => {
                let message = self.kmacro_where(&error.message);
                self.kmacro_stop_all();
                self.set_message(message);
            }
        }
    }

    /// The Lisp runtimes were dropped (`reload-init`, `restart-lisp`): a playback waiting
    /// for one of their commands stops, saying so, and the keys typed meanwhile are typed
    /// after it (R130).
    pub fn kmacro_lisp_gone(&mut self) {
        let waiting = self
            .kmacro
            .stack
            .first()
            .is_some_and(|p| matches!(p.state, PlayState::WaitingLisp(_)));
        if !waiting {
            return;
        }
        let message =
            self.kmacro_where("the Lisp runtime was restarted while it waited for a Lisp command");
        self.kmacro_stop_all();
        self.set_message(message);
    }

    /// A command a macro's key runs rang the bell (a motion that cannot be made, the end
    /// of the buffer): the playback stops after that key, as Emacs's and Vim's do.
    pub(crate) fn kmacro_bell(&mut self, why: &str) {
        if self.kmacro.feeding.is_some() {
            self.kmacro.bell = Some(why.to_owned());
        }
    }

    /// Whether command `name` (of `effect`) may run now; an external command a playing
    /// macro's step would run is refused until the owner said yes (R60).
    pub(crate) fn kmacro_may_run(&mut self, name: &str, effect: Effect) -> Result<(), WireError> {
        if effect != Effect::External {
            return Ok(());
        }
        let invoke = self.invoke_now();
        let feeding = self.kmacro.feeding.is_some();
        let Some(top) = self.kmacro.stack.last_mut() else {
            return Ok(());
        };
        // While it waits for a Lisp command, only what that invoke runs is the playback's:
        // a timer's, a hook's or another command's code is not (R129).
        let ours = feeding || matches!(top.state, PlayState::WaitingLisp(id) if invoke == Some(id));
        if !ours || top.external_ok {
            return Ok(());
        }
        // Keys from outside edom: the yes was for this command, once (D12).
        if top.allowed_once.as_deref() == Some(name) {
            top.allowed_once = None;
            return Ok(());
        }
        self.kmacro.refused = Some(name.to_owned());
        Err(WireError::new(
            KMACRO_EXTERNAL,
            format!("This macro runs {name}, which acts outside this buffer: not run yet"),
        ))
    }

    /// A step was refused an external command: go back to where the editor was last idle
    /// and ask; when it cannot go back (the buffer was edited since), stop (R61).
    fn kmacro_ask_external(&mut self, command: String) {
        let Some(top) = self.kmacro.stack.last() else {
            return;
        };
        if top.inline {
            let message = self.kmacro_where(&format!(
                "it runs {command}, which acts outside this buffer; a macro played inside \
                 :normal or . does not ask, so it stopped"
            ));
            self.kmacro_stop_all();
            self.set_message(message);
            return;
        }
        let back = top
            .stable
            .clone()
            .filter(|stable| self.kmacro_can_go_back(stable));
        let Some(stable) = back else {
            let message = self.kmacro_where(&format!(
                "it runs {command}, which acts outside this buffer, after changing more than \
                 point since it was last idle, so it cannot ask first"
            ));
            self.kmacro_stop_all();
            self.set_message(message);
            return;
        };
        // Back to where the editor was idle: the keys since are typed again after the yes.
        self.evil_cancel_pending();
        self.cancel_prefix();
        self.pending.clear();
        if self.minibuffer().is_some() {
            self.abort_prompt();
        }
        if self.current == stable.buffer {
            let _ = self.set_point(stable.buffer, stable.point);
        }
        let question =
            format!("This macro runs {command}, which acts outside this buffer. Run it? (y or n) ");
        let prompt = Prompt::call(question, |ed, typed| {
            ed.kmacro_answer(typed.trim() == "y");
            Ok(AfterPrompt::Done)
        })
        .candidates(vec![Candidate::new("n"), Candidate::new("y")])
        .require_match(true)
        .layer(crate::lisp_read::Y_OR_N_P_MAP)
        .owner_only();
        let Some(top) = self.kmacro.stack.last_mut() else {
            return;
        };
        for key in stable.keys.iter().rev() {
            top.queue.push_front(*key);
        }
        top.step = stable.step;
        top.stable = None;
        if self.prompt(prompt).is_err() {
            let message = self.kmacro_where(&format!("it runs {command} and could not ask"));
            self.kmacro_stop_all();
            self.set_message(message);
            return;
        }
        let serial = self.minibuffer().map_or(0, crate::Minibuffer::serial);
        if let Some(top) = self.kmacro.stack.last_mut() {
            top.state = PlayState::Asking { serial, command };
        }
    }

    /// Whether nothing but point, pending keys and prompts changed since `stable`, so that
    /// its keys can be typed again (R128): no edit, no buffer made or killed, no window
    /// split or switched, no evil state entered, no Lisp command run.
    fn kmacro_can_go_back(&self, stable: &Stable) -> bool {
        let minibuffer = self.minibuffer_buffer();
        let Some(since) = self.log.get(stable.log..) else {
            return false;
        };
        since
            .iter()
            .all(|txn| txn.kind != TxnKind::Edit || Some(txn.buffer) == minibuffer)
            && self.main_buffer() == stable.buffer
            && self.evil_state_of(stable.buffer) == stable.state
            && self.kmacro_buffers() == stable.buffers
            && self.window_layout_revision() == stable.windows
            && self.kmacro.lisp_runs == stable.lisp_runs
    }

    /// The buffers but an open prompt's, for [`Stable`].
    fn kmacro_buffers(&self) -> Vec<BufferId> {
        let minibuffer = self.minibuffer_buffer();
        self.buffers()
            .into_iter()
            .filter(|b| Some(*b) != minibuffer)
            .collect()
    }

    /// The owner answered the question about an external command.
    fn kmacro_answer(&mut self, yes: bool) {
        let Some(top) = self.kmacro.stack.first_mut() else {
            return;
        };
        let PlayState::Asking { command, .. } = top.state.clone() else {
            return;
        };
        if yes {
            if top.outside {
                top.allowed_once = Some(command);
            } else {
                top.external_ok = true;
            }
            top.state = PlayState::Running;
            top.slice = (0, None);
        } else {
            let message = self.kmacro_where(&format!("you did not let it run {command}"));
            self.kmacro_stop_all();
            self.set_message(message);
        }
    }

    /// The question about an external command closed without an answer (`C-g`): stop.
    fn kmacro_check_question(&mut self) {
        let Some(top) = self.kmacro.stack.first() else {
            return;
        };
        let PlayState::Asking { serial, command } = top.state.clone() else {
            return;
        };
        if self.minibuffer().map(crate::Minibuffer::serial) != Some(serial) {
            let message = self.kmacro_where(&format!("you did not let it run {command}"));
            self.kmacro_stop_all();
            self.set_message(message);
        }
    }

    /// After a key or a pump: let the question's end be noticed even when no key of the
    /// macro is typed next.
    pub fn kmacro_settle(&mut self) {
        self.kmacro_check_question();
        if let Some(notice) = self.kmacro.notice.take() {
            self.set_message(notice);
        }
    }

    /// "MACRO stopped at key N (KEY), round R: WHY": where the top playback is.
    fn kmacro_where(&self, why: &str) -> String {
        let Some(top) = self.kmacro.stack.last() else {
            return format!("Keyboard macro stopped: {why}");
        };
        let key = top.last_key.map(|k| format!(" ({k})")).unwrap_or_default();
        let round = match (top.rounds_left, top.round) {
            (Some(0), 1) => String::new(),
            _ => format!(", round {}", top.round),
        };
        let mut chars = top.what.chars();
        let what: String = chars
            .next()
            .map(|c| c.to_uppercase().chain(chars).collect())
            .unwrap_or_default();
        format!("{what} stopped at key {}{key}{round}: {why}", top.step)
    }

    /// The top playback ran out of keys and rounds.
    fn kmacro_finish_top(&mut self) {
        if let Some(mut playback) = self.kmacro.stack.pop() {
            if let Some(message) = playback.done_message.take() {
                self.kmacro.notice = Some(message);
            }
            self.kmacro_end_playback(playback);
        }
        self.kmacro_sync();
    }

    /// Stop every playback.
    pub(crate) fn kmacro_stop_all(&mut self) {
        while let Some(playback) = self.kmacro.stack.pop() {
            self.kmacro_end_playback(playback);
        }
        self.kmacro.feeding = None;
        self.kmacro_sync();
    }

    fn kmacro_end_playback(&mut self, playback: Playback) {
        let dot = playback.dot;
        if playback.normal && !playback.line_ended {
            self.kmacro_normal_line_end();
        }
        if playback.normal {
            self.evil_fix_cursor();
        }
        if let Some((buffer, marks)) = playback.lines {
            if let Some(leaf) = self.tree.buffer_mut(buffer) {
                for mark in marks {
                    leaf.remove_mark(mark);
                }
            }
        }
        if let Some((group, buffer, outer)) = playback.group {
            if self.held_group == Some(group) && self.evil.state != EvilState::Insert {
                self.held_group = outer.filter(|_| self.current == buffer);
            }
        }
        if let PlayState::Asking { serial, .. } = playback.state {
            if self.minibuffer().is_some_and(|m| m.serial() == serial) {
                self.abort_prompt();
            }
        }
        if dot {
            self.evil_dot_played();
        }
    }

    // ----- principals ---------------------------------------------------------------------

    /// Macros are the owner's alone (R70).
    /// Whether a playing macro types keys another program may have written
    /// ([`Playback::foreign`]).
    pub(crate) fn kmacro_plays_foreign_keys(&self) -> bool {
        self.kmacro.stack.iter().any(|playback| playback.foreign)
    }

    fn kmacro_owner_only(&mut self, name: &str) -> Result<(), WireError> {
        match self.decide_now(crate::principal::RequestKind::Macros { name }) {
            Ok(()) => Ok(()),
            Err(refusal) => Err(WireError::new(
                edom_protocol::error_kind::EFFECT_DENIED,
                refusal.error.message,
            )),
        }
    }

    // ----- evil ---------------------------------------------------------------------------

    /// `@:`: run the last ex line the owner typed again, `count` times (Vim's `@:`).
    fn evil_repeat_ex(&mut self, count: Option<i64>) -> Result<(), WireError> {
        let Some(line) = self.evil.registers.last_ex.clone() else {
            return Err(crate::evil::registers::register_error(
                "No previous command line",
            ));
        };
        let times = count.unwrap_or(1).max(1);
        if times as u64 > REPEAT_MAX {
            return Err(kmacro_error(format!(
                "A keyboard macro repeats at most {REPEAT_MAX} times"
            )));
        }
        // At the top, the repeats are a playback of the line typed at `:`, in slices, which
        // `C-g` stops (R126).
        if times > 1 && self.kmacro_may_schedule() {
            let mut keys = vec![KeyChord::char(':')];
            keys.extend(line.chars().map(KeyChord::char));
            keys.push(KeyChord::named(edom_protocol::NamedKey::Return));
            return self.execute_kbd_macro(&keys, Some(times), "@:");
        }
        let began = (self.monotonic)();
        for done in 0..times {
            // Inside another command it is not sliced: it stops once it has run that long,
            // or when the owner asked (R126).
            let long = (self.monotonic)().saturating_duration_since(began) > INLINE_TIME;
            if done > 0 && (long || self.kmacro_interrupted()) {
                let why = match long {
                    true => format!("it ran {} s inside another command", INLINE_TIME.as_secs()),
                    false => "stopped by C-g".to_owned(),
                };
                return Err(kmacro_error(format!(
                    "@: stopped after {done} of {times} times: {why}"
                )));
            }
            self.evil_ex_execute(&line)?;
        }
        Ok(())
    }

    /// `q` then a register's name: record into it (upper case appends).
    pub(crate) fn evil_record_macro_into(&mut self, c: char) -> Result<(), WireError> {
        let Some((name, append)) = register_name(c) else {
            return Err(kmacro_error(format!("Invalid register name: {c}")));
        };
        self.start_kbd_macro(MacroTarget::Register(name), append)
    }

    /// `@` then a register's name, `count` times: its text typed as keys (`@a`, `@0`, `@+`,
    /// `@"`); `@:` runs the last ex line again; `@@` the register played last, else the last
    /// macro.
    pub(crate) fn evil_execute_macro(
        &mut self,
        c: char,
        count: Option<usize>,
    ) -> Result<(), WireError> {
        let count = count.map(|n| i64::try_from(n).unwrap_or(i64::MAX));
        let name = match c {
            '@' => self.kmacro.last_register,
            c => Some(c),
        };
        if name == Some(':') {
            self.kmacro.last_register = Some(':');
            return self.evil_repeat_ex(count);
        }
        // `@=`: read an expression; its value is typed when it comes (R144).
        if name == Some('=') {
            return self.expression_read(crate::evil::expression::ExprUse::Keys {
                count: count.and_then(|n| usize::try_from(n).ok()),
            });
        }
        let (keys, what): (Option<Arc<[KeyChord]>>, String) = match name {
            None => (
                self.kmacro.last.as_ref().map(|m| m.keys.clone()),
                "the keyboard macro".to_owned(),
            ),
            Some(name) => {
                let valid = crate::evil::registers::is_register(name) && name != '=';
                if !valid {
                    return Err(kmacro_error(format!("Invalid register name: {name}")));
                }
                let name = name.to_ascii_lowercase();
                self.kmacro.last_register = Some(name);
                let keys = self.evil_register_keys(name)?;
                // Text another application put on the pasteboard: each external command it
                // runs is asked about (D12).
                self.kmacro.next_outside = matches!(name, '+' | '*')
                    || (name == '"' && self.newest_kill_from_pasteboard());
                // Text another program may have written: the kill ring's newest entry
                // (a guarded package's kill), the pasteboard (spec/input/evil.md#R145).
                self.kmacro.next_foreign = matches!(name, '"' | '+' | '*');
                (Some(keys.into()), format!("macro @{name}"))
            }
        };
        let Some(keys) = keys.filter(|k| !k.is_empty()) else {
            if c == '@' {
                return Err(kmacro_error("No previously used register"));
            }
            // An empty register plays nothing, as Vim's: `qaq` empties `a` so that a macro
            // recorded into it can call `@a` on itself (R23).
            self.set_message(format!("Register {c} is empty"));
            return Ok(());
        };
        // A count of 1 at most: `@a` with no count plays once.
        let played = self.execute_kbd_macro(&keys, Some(count.unwrap_or(1).max(1)), &what);
        self.kmacro.next_foreign = false;
        played
    }
}

/// The mode line says `Def` while a macro is recorded, as Emacs's does, and which register
/// it goes to (R12).
fn define_segment(ed: &mut Editor) {
    ed.define_mode_line_segment(ModeLineSegment::new(
        "kmacro",
        SegmentPlace::Right,
        1,
        10,
        Arc::new(|ed: &Editor, _buffer| {
            if !ed.defining_kbd_macro() {
                return Vec::new();
            }
            let text = match ed.kmacro_recording_register() {
                Some(c) => format!("Def @{c}"),
                None => "Def".to_owned(),
            };
            vec![SegmentText::new(text)]
        }),
    ));
}

/// Define evil's `q` and `@`, Emacs's keys and the mode line's segment.
pub(crate) fn install(ed: &mut Editor) {
    define_segment(ed);
    install_emacs(ed);
    ed.define_command(
        Command::new(
            "evil-record-macro",
            Effect::Local,
            "Read a register's name and record the keys typed next into it as a keyboard \
             macro, until q again: a to z and 0 to 9; an upper-case letter appends to its \
             register. While a macro is recorded (by q or C-x (), q ends it. The macro is \
             also the last keyboard macro, which C-x e plays. Keys typed into a password \
             prompt, a page or a terminal's program are never recorded: the recording ends \
             there.",
            here!(),
        )
        .keys(&[(EVIL_NORMAL_LAYER, "q")])
        .run(|ed, inv| {
            ed.kmacro_owner_only("evil-record-macro")?;
            if ed.defining_kbd_macro() {
                ed.end_kbd_macro()?;
                return Ok(());
            }
            ed.evil.read = Some(CharRead {
                what: CharUse::RecordMacro,
                count: crate::evil::commands::count_of(inv),
            });
            ed.evil.keep_op = true;
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "evil-execute-macro",
            Effect::Reversible,
            "Read a register's name and play the keyboard macro in it, with a count that \
             many times: @a, 3@a; @@ plays again the register played last (else the last \
             keyboard macro). The whole playback is one undo step. A step that fails or a \
             motion that cannot be made stops it; a step that would run a command acting \
             outside the buffer asks first; C-g stops it.",
            here!(),
        )
        .keys(&[(EVIL_NORMAL_LAYER, "@")])
        .run(|ed, inv| {
            ed.kmacro_owner_only("evil-execute-macro")?;
            ed.evil.read = Some(CharRead {
                what: CharUse::ExecuteMacro,
                count: crate::evil::commands::count_of(inv),
            });
            ed.evil.keep_op = true;
            Ok(())
        }),
    );
}

// ----- Emacs's keys: kmacro.el, edmacro.el and macros.c ------------------------------------

/// The layer of a macro's edit buffer (`*Edit Macro*`), and its normal-state part.
pub const EDMACRO_LAYER: &str = "edmacro-mode";
pub const EDMACRO_NORMAL_LAYER: &str = "edmacro-mode/normal";

/// The settings Lisp reads Emacs's variables through: `(symbol-value 'last-kbd-macro)`.
pub const LAST_KBD_MACRO: &str = "last-kbd-macro";
pub const DEFINING_KBD_MACRO: &str = "defining-kbd-macro";
pub const EXECUTING_KBD_MACRO: &str = "executing-kbd-macro";

/// The first line of an edit buffer.
const EDIT_HEADER: &str =
    ";; Keyboard Macro Editor.  Press C-c C-c to finish; press C-c C-k to cancel.";

/// Whether `name` may name a macro's command: a command's name as Lisp writes it.
fn macro_name_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 100
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_+*/!?<>=.".contains(c))
        && !name.starts_with('-')
        && name != "."
        && !reads_as_number(name)
}

/// Whether the control Lisp's reader (Racket's) would take `name` as a number rather than
/// an identifier: `1`, `+1`, `1e3`, `1/2`, `.5`, `+inf.0` (R131). Names R110's characters
/// allow that begin with a digit, or with `+` or `.` then a digit, end with a digit or `.`
/// and hold only a number's characters are taken as numbers (`1+` is an identifier).
fn reads_as_number(name: &str) -> bool {
    let rest = name.strip_prefix('+').unwrap_or(name);
    if ["inf.0", "nan.0", "inf.f", "nan.f", "inf.t", "nan.t"].contains(&rest) {
        return true;
    }
    let starts = rest.strip_prefix('.').unwrap_or(rest);
    starts.starts_with(|c: char| c.is_ascii_digit())
        && rest.ends_with(|c: char| c.is_ascii_digit() || c == '.')
        && rest
            .chars()
            .all(|c| c.is_ascii_digit() || ".e/+-".contains(c))
}

/// A Racket string literal of `text`.
fn lisp_string(text: &str) -> String {
    let mut out = String::from('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn arg_str(inv: &crate::Invocation, i: usize) -> Option<&str> {
    match inv.args.get(i) {
        Some(edom_protocol::Value::Str(s)) => Some(s.as_str()),
        _ => None,
    }
}

fn arg_int(inv: &crate::Invocation, i: usize) -> Option<i64> {
    match inv.args.get(i) {
        Some(edom_protocol::Value::Int(n)) => Some(*n),
        Some(edom_protocol::Value::Str(s)) => s.trim().parse().ok(),
        _ => None,
    }
}

impl Editor {
    /// The macro counter (Emacs's `kmacro-counter`).
    pub fn kmacro_counter(&self) -> i64 {
        self.kmacro.counter
    }

    /// The counter's format (Emacs's `kmacro-counter-format`), `%d` unless set.
    pub fn kmacro_counter_format(&self) -> &str {
        if self.kmacro.format.is_empty() {
            "%d"
        } else {
            &self.kmacro.format
        }
    }

    /// The macros of the ring after the last one, newest first.
    pub fn kmacro_ring(&self) -> Vec<Vec<KeyChord>> {
        self.kmacro.ring.iter().map(|m| m.keys.to_vec()).collect()
    }

    /// A macro named with `kmacro-name-last-macro` or `define-kbd-macro`.
    pub fn kmacro_named(&self, name: &str) -> Option<&[KeyChord]> {
        self.kmacro.named.get(name).map(|keys| &keys[..])
    }

    /// Keep the settings Lisp reads in step (R120); the last macro's text only when it
    /// changed.
    pub(crate) fn kmacro_sync(&mut self) {
        let defining = edom_protocol::Value::Bool(self.kmacro.recording.is_some());
        let executing = edom_protocol::Value::Bool(!self.kmacro.stack.is_empty());
        self.settings.values.insert(DEFINING_KBD_MACRO, defining);
        self.settings.values.insert(EXECUTING_KBD_MACRO, executing);
        let last = self.kmacro.last.as_ref().map(|m| m.keys.clone());
        let same = match (&last, &self.kmacro.synced_last) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if !same {
            let text = last.as_deref().map(format_keys).unwrap_or_default();
            self.settings
                .values
                .insert(LAST_KBD_MACRO, edom_protocol::Value::Str(text));
            self.kmacro.synced_last = last;
        }
    }

    /// `kmacro-start-macro` (R80): with `C-u`, append to the last macro after playing it
    /// once; with a number, set the counter to it; else start afresh, the counter at 0 and
    /// its format `%d`.
    fn kmacro_start_macro(&mut self, inv: &crate::Invocation) -> Result<(), WireError> {
        self.kmacro_owner_only(&inv.command)?;
        if self.kmacro.feeding.is_some() {
            return Err(kmacro_error(
                "A keyboard macro cannot start recording another while it plays",
            ));
        }
        if self.defining_kbd_macro() {
            return Err(kmacro_error("Already defining a keyboard macro"));
        }
        if self.prefix_is_universal_alone() {
            let last = self.kmacro.last.as_ref().map(|m| m.keys.clone());
            self.start_kbd_macro(MacroTarget::Last, true)?;
            if let Some(keys) = last {
                self.execute_kbd_macro(&keys, None, "the keyboard macro")?;
            }
            return Ok(());
        }
        self.kmacro.counter = inv.prefix_arg.unwrap_or(0);
        self.kmacro.last_counter = self.kmacro.counter;
        self.kmacro.format.clear();
        self.start_kbd_macro(MacroTarget::Last, false)
    }

    /// `kmacro-end-macro` (R81): end the recording; a count N plays the new macro N - 1
    /// times more (0: until it stops).
    fn kmacro_end_macro(&mut self, prefix: Option<i64>) -> Result<(), WireError> {
        if !self.defining_kbd_macro() {
            return Err(kmacro_error("Not defining a keyboard macro"));
        }
        let keys = self.end_kbd_macro()?;
        match prefix {
            Some(n) if n != 1 && !keys.is_empty() => {
                let count = if n <= 0 { 0 } else { n - 1 };
                self.execute_kbd_macro(&keys, Some(count), "the keyboard macro")
            }
            _ => Ok(()),
        }
    }

    /// `kmacro-call-macro` (R82): play the last macro, a count times (0: until it stops).
    fn kmacro_call_macro(&mut self, prefix: Option<i64>) -> Result<(), WireError> {
        self.kmacro_owner_only("kmacro-call-macro")?;
        let Some(keys) = self.kmacro.last.as_ref().map(|m| m.keys.clone()) else {
            return Err(kmacro_error("No keyboard macro has been defined"));
        };
        self.kmacro.last_register = None;
        self.execute_kbd_macro(&keys, Some(prefix.unwrap_or(1)), "the keyboard macro")
    }

    /// The last key of the command running now repeats it until another key comes (R83):
    /// `e` after `C-x e`, `C-k` after `C-x C-k C-k`, `C-n` after `C-x C-k C-n`.
    fn kmacro_repeat_on(&mut self, inv: &crate::Invocation, command: &'static str) {
        if let Some(key) = inv.last_key {
            self.kmacro.repeat = Some((key, command));
        }
    }

    /// Whether `chord`, a key at the top, repeats the last kmacro command (R83): that
    /// command. Any key ends the repeating.
    fn kmacro_repeat_key(&mut self, chord: KeyChord) -> Option<&'static str> {
        let (key, command) = self.kmacro.repeat.take()?;
        (key == chord && self.kmacro_idle() && self.minibuffer().is_none()).then_some(command)
    }

    /// Say a macro in the echo area: `WHAT [COUNTER]: KEYS`, cut to 120 characters.
    fn kmacro_display(&mut self, what: &str, keys: Option<&[KeyChord]>) {
        let Some(keys) = keys else {
            self.set_message("No keyboard macro defined");
            return;
        };
        let text = format_keys(keys);
        let shown: String = text.chars().take(120).collect();
        let more = if shown.len() < text.len() { "..." } else { "" };
        let format = self.kmacro_counter_format().to_owned();
        let counter = if self.kmacro.counter != 0 || format != "%d" {
            format!(" [{}]", format_counter(&format, self.kmacro.counter))
        } else {
            String::new()
        };
        self.set_message(format!("{what}{counter}: {shown}{more}"));
    }

    /// The ring turns (R90): `next` makes the newest macro of the ring the last one and puts
    /// the last one at the ring's end; `previous` the other way. The counter and its format
    /// go with their macro.
    fn kmacro_cycle(&mut self, next: bool) {
        let new = if next {
            self.kmacro.ring.pop_front()
        } else {
            self.kmacro.ring.pop_back()
        };
        let Some(new) = new else {
            let keys = self.kmacro.last.as_ref().map(|m| m.keys.clone());
            self.kmacro_display("Macro", keys.as_deref());
            if keys.is_some() {
                self.set_message("Only one keyboard macro is defined");
            }
            return;
        };
        if let Some(old) = self.kmacro_take_last() {
            if next {
                self.kmacro.ring.push_back(old);
            } else {
                self.kmacro.ring.push_front(old);
            }
        }
        self.kmacro_put_last(new);
        let keys = self.kmacro.last.as_ref().map(|m| m.keys.clone());
        self.kmacro_display("Macro", keys.as_deref());
    }

    /// The last macro with the counter's state, taken out.
    fn kmacro_take_last(&mut self) -> Option<Macro> {
        let format = self.kmacro_counter_format().to_owned();
        let mut last = self.kmacro.last.take()?;
        last.counter = self.kmacro.counter;
        last.format = format;
        Some(last)
    }

    /// Make `new` the last macro, its counter the counter.
    fn kmacro_put_last(&mut self, new: Macro) {
        self.kmacro.counter = new.counter;
        self.kmacro.format = new.format.clone();
        self.kmacro.last = Some(new);
    }

    /// `kmacro-insert-counter` (R100): insert the counter in its format and add the count
    /// (1 by default) to it; with `C-u` insert the value before the last addition and add
    /// nothing.
    fn kmacro_insert_counter(&mut self, inv: &crate::Invocation) -> Result<(), WireError> {
        let (value, add) = if self.prefix_is_universal_alone() {
            (self.kmacro.last_counter, 0)
        } else {
            (self.kmacro.counter, inv.prefix_arg.unwrap_or(1))
        };
        let text = format_counter(self.kmacro_counter_format(), value);
        self.kmacro.last_counter = value;
        self.kmacro.counter = self.kmacro.counter.saturating_add(add);
        self.edit(inv.buffer, edom_protocol::TxnSource::User, None, |rec| {
            rec.insert(rec.buffer().point(), &text)
        })?;
        Ok(())
    }

    /// The value `inv` was given, or `None` after opening a prompt that runs the command
    /// again with what is typed.
    fn kmacro_read(
        &mut self,
        inv: &crate::Invocation,
        prompt: &str,
        initial: &str,
    ) -> Result<Option<String>, WireError> {
        if let Some(text) = arg_str(inv, 0) {
            return Ok(Some(text.to_owned()));
        }
        if let Some(n) = arg_int(inv, 0) {
            return Ok(Some(n.to_string()));
        }
        self.prompt(
            Prompt::new(
                prompt,
                crate::minibuffer::PromptAction::Command(inv.command.clone()),
            )
            .initial_input(initial),
        )?;
        Ok(None)
    }

    /// Define (or define again) a command `name` that plays `keys` (R110). The name of a
    /// command that is not a macro is refused.
    pub fn define_kbd_macro(&mut self, name: &str, keys: Vec<KeyChord>) -> Result<(), WireError> {
        self.kmacro_owner_only("define-kbd-macro")?;
        if !macro_name_ok(name) {
            return Err(kmacro_error(format!(
                "Not a name for a macro: {}",
                shown(name)
            )));
        }
        if keys.len() > MACRO_KEYS_MAX {
            return Err(too_long());
        }
        if self.command(name).is_some() && !self.kmacro.named.contains_key(name) {
            return Err(kmacro_error(format!(
                "{name} is a command already, not a keyboard macro"
            )));
        }
        let keys: Arc<[KeyChord]> = keys.into();
        self.kmacro.named.insert(name.to_owned(), keys.clone());
        let what = format!("macro {name}");
        let text = format_keys(&keys);
        let text = if text.chars().count() > 200 {
            text.chars().take(200).collect::<String>() + "..."
        } else {
            text
        };
        let doc = format!(
            "Keyboard macro: {text}. With a count, play it that many times (0: until it stops)."
        );
        self.define_command(
            Command::new(name, Effect::Reversible, doc, here!())
                .run(move |ed, inv| ed.execute_kbd_macro(&keys, inv.prefix_arg, &what)),
        );
        Ok(())
    }

    /// `kmacro-bind-to-key` (R111): bind the last macro to `key` in the global keymap, as a
    /// command `kmacro-key-KEY`; `0` to `9` and `A` to `Z` alone mean `C-x C-k` and that
    /// key, as Emacs reserves them. A key bound to a command that is not a macro is
    /// refused.
    fn kmacro_bind_to_key(&mut self, key: &str) -> Result<(), WireError> {
        let Some(keys) = self.kmacro.last.as_ref().map(|m| m.keys.to_vec()) else {
            return Err(kmacro_error("No keyboard macro defined"));
        };
        let key = key.trim();
        let mut chars = key.chars();
        let key = match (chars.next(), chars.next()) {
            (Some(c), None) if c.is_ascii_digit() || c.is_ascii_uppercase() => {
                format!("C-x C-k {c}")
            }
            _ => key.to_owned(),
        };
        let seq: KeySeq = key
            .parse()
            .map_err(|e: edom_protocol::KeyParseError| kmacro_error(e.to_string()))?;
        // A name R110 accepts for any key: other characters as `=` and their code (R132).
        let mut name = String::from("kmacro-key-");
        for c in seq.to_string().chars() {
            match c {
                ' ' => name.push('_'),
                '=' => name.push_str("=3d"),
                c if c.is_ascii_alphanumeric() || "-_+*/!?<>.".contains(c) => name.push(c),
                c => name.push_str(&format!("={:x}", u32::from(c))),
            }
        }
        // A prefix is refused as a key bound to a command is: bound, it would take
        // `C-x C-s` and the rest with it (R132).
        if matches!(
            self.resolve(self.current, seq.chords()),
            crate::editor::Resolved::Prefix
        ) {
            return Err(kmacro_error(format!(
                "{seq} is a prefix key; bind the macro to a key that is not one"
            )));
        }
        if let Some(found) = self.describe_key(&seq) {
            if !self.kmacro.named.contains_key(&found.command) {
                return Err(kmacro_error(format!(
                    "{seq} runs {}; unbind it first (keymap-unset)",
                    found.command
                )));
            }
        }
        self.define_kbd_macro(&name, keys)?;
        self.bind_key_str(crate::editor::GLOBAL_LAYER, &seq.to_string(), &name)?;
        self.set_message(format!("Keyboard macro bound to {seq}"));
        Ok(())
    }

    /// The text `insert-kbd-macro` inserts for `name` (`""`: the last macro): a control
    /// Lisp form that defines it again when an init file loads (R112).
    pub fn kbd_macro_form(&self, name: &str) -> Result<String, WireError> {
        if name.is_empty() || name == LAST_KBD_MACRO {
            let Some(last) = self.kmacro.last.as_ref() else {
                return Err(kmacro_error("No keyboard macro defined"));
            };
            return Ok(format!(
                "(setopt last-kbd-macro {})\n",
                lisp_string(&format_keys(&last.keys))
            ));
        }
        let Some(keys) = self.kmacro.named.get(name) else {
            return Err(kmacro_error(format!(
                "{} is not a named keyboard macro",
                shown(name)
            )));
        };
        Ok(format!(
            "(define-kbd-macro {name}\n  {})\n",
            lisp_string(&format_keys(keys))
        ))
    }

    /// `edit-kbd-macro` (R113): the macro `which` names (`""` or `last-kbd-macro`: the last
    /// one; `@a`: register a; else a named macro) in a buffer `*Edit Macro*`, one key or run
    /// of characters a line; `C-c C-c` stores it back, `C-c C-k` gives up.
    fn kmacro_edit(&mut self, which: &str) -> Result<(), WireError> {
        let which = which.trim();
        let (target, keys) = if which.is_empty() || which == LAST_KBD_MACRO {
            let keys = self.kmacro.last.as_ref().map(|m| m.keys.to_vec());
            (LAST_KBD_MACRO.to_owned(), keys)
        } else if let Some(rest) = which.strip_prefix('@') {
            let mut chars = rest.chars();
            let name = match (chars.next().and_then(register_name), chars.next()) {
                (Some((c, _)), None) if c != '"' => c,
                _ => return Err(kmacro_error(format!("Invalid register name: {rest}"))),
            };
            let keys = self.evil_register_keys(name)?;
            (format!("@{name}"), Some(keys))
        } else {
            let keys = self.kmacro.named.get(which).map(|k| k.to_vec());
            (which.to_owned(), keys)
        };
        let Some(keys) = keys else {
            return Err(kmacro_error(if target == LAST_KBD_MACRO {
                "No keyboard macro defined".to_owned()
            } else {
                format!("{} is not a keyboard macro", shown(&target))
            }));
        };
        let words = format_keys(&keys);
        let original = if words.is_empty() { "none" } else { &words };
        let mut text = format!(
            "{EDIT_HEADER}\n;; Original keys: {original}\n\nCommand: {target}\n\nMacro:\n\n"
        );
        for word in words.split(' ').filter(|w| !w.is_empty()) {
            text.push_str(word);
            text.push('\n');
        }
        let workspace = self.current_workspace();
        let name = self.unique_buffer_name("*Edit Macro*");
        let buffer = self.create_text_node(workspace, &name, &text)?;
        for layer in [EDMACRO_LAYER, EDMACRO_NORMAL_LAYER] {
            let _ = self.keymaps.set_in_buffer(layer, buffer, true);
        }
        self.kmacro.edits.insert(buffer, target);
        self.switch_to_buffer(buffer)?;
        if self.evil_enabled() {
            self.evil_set_state_of(buffer, EvilState::Normal);
        }
        let end = self.buffer(buffer).map_or(0, crate::Buffer::len_chars);
        let _ = self.set_point(buffer, end);
        self.set_message("Edit the keys: C-c C-c stores them, C-c C-k gives up");
        Ok(())
    }

    /// `edmacro-finish-edit` (R113): read the keys after the line `Macro:`, `;;` starting a
    /// comment, and store them where they came from.
    fn kmacro_finish_edit(&mut self, buffer: BufferId) -> Result<(), WireError> {
        let Some(target) = self.kmacro.edits.get(&buffer).cloned() else {
            return Err(kmacro_error(
                "This buffer is not a keyboard macro's edit buffer",
            ));
        };
        let text = self.buf(buffer)?.text();
        let mut lines = text.lines();
        if !lines.any(|line| line.trim() == "Macro:") {
            return Err(kmacro_error("The line Macro: is gone"));
        }
        let body: Vec<&str> = lines
            .map(|line| line.split(";;").next().unwrap_or(""))
            .collect();
        let keys = parse_keys(&body.join(" "))?;
        if target == LAST_KBD_MACRO {
            if keys.is_empty() {
                self.kmacro.last = None;
            } else {
                match self.kmacro.last.as_mut() {
                    Some(last) => last.keys = keys.into(),
                    None => self.kmacro.last = Some(Macro::new(keys)),
                }
            }
        } else if let Some(c) = target.strip_prefix('@').and_then(|c| c.chars().next()) {
            self.evil_store_macro(c, &keys);
        } else {
            self.define_kbd_macro(&target, keys)?;
        }
        self.kmacro.edits.remove(&buffer);
        let _ = self.remove_buffer(buffer);
        self.kmacro_sync();
        self.set_message(format!("Keyboard macro {target} stored"));
        Ok(())
    }

    /// `apply-macro-to-region-lines` (R93): play the last macro once at the start of each
    /// line the region touches (not a last line the region ends at the start of), as one
    /// playback whose rounds each begin on their line.
    fn kmacro_apply_to_region_lines(&mut self, buffer: BufferId) -> Result<(), WireError> {
        self.kmacro_owner_only("apply-macro-to-region-lines")?;
        if !self.kmacro.stack.is_empty() {
            return Err(kmacro_error(
                "apply-macro-to-region-lines cannot run while a keyboard macro plays",
            ));
        }
        let Some(keys) = self.kmacro.last.as_ref().map(|m| m.keys.clone()) else {
            return Err(kmacro_error("No keyboard macro defined"));
        };
        let (start, end) = self.region_bounds(buffer)?;
        let buf = self.buf(buffer)?;
        let first = buf.line_of(start);
        let mut last = buf.line_of(end);
        if last > first && buf.line_start(last) == end {
            last -= 1;
        }
        let starts: Vec<usize> = (first..=last).map(|line| buf.line_start(line)).collect();
        if starts.len() as u64 > REPEAT_MAX {
            return Err(kmacro_error(format!(
                "A keyboard macro repeats at most {REPEAT_MAX} times"
            )));
        }
        let Some(leaf) = self.tree.buffer_mut(buffer) else {
            return Ok(());
        };
        let marks: VecDeque<_> = starts.iter().map(|pos| leaf.add_mark(*pos)).collect();
        let rounds = marks.len() as u64;
        self.deactivate_mark(buffer);
        let mut playback = self.kmacro_playback(&keys, Some(rounds), "the keyboard macro", false);
        playback.queue.clear();
        playback.rounds_left = Some(rounds);
        playback.round = 0;
        playback.lines = Some((buffer, marks));
        self.kmacro.stack.push(playback);
        self.kmacro_sync();
        Ok(())
    }

    /// Go to the start of the line of `mark` in `buffer`; the mark goes. `false` when the
    /// buffer or the mark is gone.
    fn kmacro_go_to_line(&mut self, buffer: BufferId, mark: crate::buffer::MarkId) -> bool {
        let Some(leaf) = self.tree.buffer_mut(buffer) else {
            return false;
        };
        let Some(pos) = leaf.mark(mark) else {
            return false;
        };
        leaf.remove_mark(mark);
        let start = leaf.line_start(leaf.line_of(pos));
        if self.current != buffer && self.switch_to_buffer(buffer).is_err() {
            return false;
        }
        self.set_point(buffer, start).is_ok()
    }

    /// `consult-kmacro`: pick one of the last macro and the ring's, and play it.
    fn kmacro_pick(&mut self) -> Result<(), WireError> {
        let mut macros: Vec<Arc<[KeyChord]>> = Vec::new();
        macros.extend(self.kmacro.last.as_ref().map(|m| m.keys.clone()));
        macros.extend(self.kmacro.ring.iter().map(|m| m.keys.clone()));
        if macros.is_empty() {
            return Err(kmacro_error("No keyboard macro defined"));
        }
        let candidates = macros
            .iter()
            .enumerate()
            .map(|(i, keys)| {
                let text: String = format_keys(keys).chars().take(200).collect();
                Candidate::new(format!("{}: {text}", i + 1))
            })
            .collect();
        self.prompt(
            Prompt::call("Keyboard macro: ", move |ed, picked| {
                let index = picked
                    .split(':')
                    .next()
                    .and_then(|n| n.trim().parse::<usize>().ok())
                    .and_then(|n| n.checked_sub(1));
                let Some(keys) = index.and_then(|i| macros.get(i)).cloned() else {
                    return Err(kmacro_error("No such keyboard macro"));
                };
                ed.execute_kbd_macro(&keys, None, "the keyboard macro")?;
                Ok(AfterPrompt::Done)
            })
            .candidates(candidates)
            .require_match(true)
            .keep_order(),
        )
    }
}

/// The settings Emacs's variables are read through (R120). `last-kbd-macro` takes keys as
/// `kbd` reads them; the other two are only read.
fn define_settings(ed: &mut Editor) {
    use crate::package::SettingKind;
    use edom_protocol::Value;
    fn set_last(ed: &mut Editor, _: Option<BufferId>) -> Result<(), WireError> {
        let text = match ed.setting_value(LAST_KBD_MACRO) {
            Some(Value::Str(text)) => text,
            _ => String::new(),
        };
        let keys = parse_keys(&text)?;
        if keys.is_empty() {
            ed.kmacro.last = None;
        } else if ed.last_kbd_macro() != Some(&keys[..]) {
            ed.kmacro_push_last(Macro::new(keys));
        }
        ed.kmacro.synced_last = None;
        ed.kmacro_sync();
        Ok(())
    }
    fn read_only(_: &mut Editor, _: Option<BufferId>) -> Result<(), WireError> {
        Err(kmacro_error(
            "This variable is read-only: the core keeps it",
        ))
    }
    ed.define_core_setting(
        crate::settings::spec(
            LAST_KBD_MACRO,
            SettingKind::Str,
            Value::Str(String::new()),
            "The last keyboard macro, as kbd writes keys (\"C-a hello SPC RET\"); \"\" for \
             none. Setting it makes that the last macro.",
        ),
        Some(set_last),
    );
    for (name, doc) in [
        (
            DEFINING_KBD_MACRO,
            "Whether a keyboard macro is being recorded (read only).",
        ),
        (
            EXECUTING_KBD_MACRO,
            "Whether a keyboard macro is being played (read only).",
        ),
    ] {
        ed.define_core_setting(
            crate::settings::spec(name, SettingKind::Bool, Value::Bool(false), doc),
            Some(read_only),
        );
    }
}

/// Emacs's keys and commands for keyboard macros (decision 0173, R80 to R120).
pub(crate) fn install_emacs(ed: &mut Editor) {
    use crate::editor::GLOBAL_LAYER as G;
    use Effect::{Local, Reversible};
    define_settings(ed);
    ed.define_layer(EDMACRO_LAYER, crate::focus::NODE_PRECEDENCE);
    ed.define_layer(EDMACRO_NORMAL_LAYER, crate::focus::NODE_PRECEDENCE);
    let commands: Vec<Command> = vec![
        Command::new(
            "kmacro-start-macro",
            Local,
            "Record a keyboard macro: the keys typed until C-x ) or F4. With C-u, play the last \
             macro and append to it; with a number, start the macro counter there (else at 0, \
             in the format %d).",
            here!(),
        )
        .keys(&[(G, "C-x ("), (G, "C-x C-k s")])
        .run(|ed, inv| ed.kmacro_start_macro(inv)),
        Command::new(
            "kmacro-start-macro-or-insert-counter",
            Local,
            "Record a keyboard macro as C-x ( does; while one is recorded or played, insert the \
             macro counter and add the count (1) to it.",
            here!(),
        )
        .keys(&[(G, "<f3>")])
        .run(|ed, inv| {
            if ed.defining_kbd_macro() || ed.executing_kbd_macro() {
                ed.kmacro_insert_counter(inv)
            } else {
                ed.kmacro_start_macro(inv)
            }
        }),
        Command::new(
            "kmacro-end-macro",
            Local,
            "End the keyboard macro being recorded; with a count N, play it N - 1 times more \
             (0: until it stops).",
            here!(),
        )
        .keys(&[(G, "C-x )")])
        .run(|ed, inv| ed.kmacro_end_macro(inv.prefix_arg)),
        Command::new(
            "kmacro-end-or-call-macro",
            Reversible,
            "End the keyboard macro being recorded, or play the last macro, a count times \
             (0: until it stops).",
            here!(),
        )
        .keys(&[(G, "<f4>")])
        .run(|ed, inv| {
            if ed.defining_kbd_macro() {
                ed.kmacro_end_macro(inv.prefix_arg)
            } else {
                ed.kmacro_call_macro(inv.prefix_arg)
            }
        }),
        Command::new(
            "kmacro-end-and-call-macro",
            Reversible,
            "End the keyboard macro being recorded, then play the last macro, a count times \
             (0: until it stops). e right after plays it again.",
            here!(),
        )
        .keys(&[(G, "C-x e")])
        .run(|ed, inv| {
            if ed.defining_kbd_macro() {
                ed.kmacro_end_macro(None)?;
            }
            ed.kmacro_call_macro(inv.prefix_arg)?;
            ed.kmacro_repeat_on(inv, "kmacro-end-and-call-macro");
            let said = "(Type e to repeat macro)";
            ed.set_message(said);
            // Said again once it has played: its keys' commands say their own.
            if let Some(top) = ed.kmacro.stack.last_mut() {
                top.done_message = Some(said.to_owned());
            }
            Ok(())
        }),
        Command::new(
            "kmacro-call-macro",
            Reversible,
            "Play the last keyboard macro, a count times (0: until a step fails or a round \
             changes nothing).",
            here!(),
        )
        .run(|ed, inv| ed.kmacro_call_macro(inv.prefix_arg)),
        Command::new(
            "call-last-kbd-macro",
            Reversible,
            "Play the last keyboard macro, a count times (Emacs's older name).",
            here!(),
        )
        .run(|ed, inv| ed.kmacro_call_macro(inv.prefix_arg)),
        Command::new(
            "kmacro-end-or-call-macro-repeat",
            Reversible,
            "End the keyboard macro being recorded, or play the last one; C-k right after \
             plays it again.",
            here!(),
        )
        .keys(&[(G, "C-x C-k C-k")])
        .run(|ed, inv| {
            if ed.defining_kbd_macro() {
                ed.kmacro_end_macro(inv.prefix_arg)
            } else {
                ed.kmacro_call_macro(inv.prefix_arg)?;
                ed.kmacro_repeat_on(inv, "kmacro-end-or-call-macro-repeat");
                Ok(())
            }
        }),
        Command::new(
            "kmacro-call-ring-2nd-repeat",
            Reversible,
            "Play the second macro of the ring (the one before the last); C-l right after \
             plays it again.",
            here!(),
        )
        .keys(&[(G, "C-x C-k C-l")])
        .run(|ed, inv| {
            let Some(keys) = ed.kmacro.ring.front().map(|m| m.keys.clone()) else {
                return Err(kmacro_error("Only one keyboard macro is defined"));
            };
            let count = Some(inv.prefix_arg.unwrap_or(1));
            ed.execute_kbd_macro(&keys, count, "the keyboard macro")?;
            ed.kmacro_repeat_on(inv, "kmacro-call-ring-2nd-repeat");
            Ok(())
        }),
        Command::new(
            "kmacro-cycle-ring-next",
            Local,
            "Make the next macro of the ring the last keyboard macro; C-n right after goes on.",
            here!(),
        )
        .keys(&[(G, "C-x C-k C-n")])
        .run(|ed, inv| {
            ed.kmacro_cycle(true);
            ed.kmacro_sync();
            ed.kmacro_repeat_on(inv, "kmacro-cycle-ring-next");
            Ok(())
        }),
        Command::new(
            "kmacro-cycle-ring-previous",
            Local,
            "Make the previous macro of the ring the last keyboard macro; C-p right after goes \
             on.",
            here!(),
        )
        .keys(&[(G, "C-x C-k C-p")])
        .run(|ed, inv| {
            ed.kmacro_cycle(false);
            ed.kmacro_sync();
            ed.kmacro_repeat_on(inv, "kmacro-cycle-ring-previous");
            Ok(())
        }),
        Command::new(
            "kmacro-delete-ring-head",
            Local,
            "Forget the last keyboard macro: the next of the ring becomes the last.",
            here!(),
        )
        .keys(&[(G, "C-x C-k C-d")])
        .run(|ed, _| {
            if ed.kmacro.last.take().is_none() {
                return Err(kmacro_error("No keyboard macro defined"));
            }
            if let Some(next) = ed.kmacro.ring.pop_front() {
                ed.kmacro_put_last(next);
            }
            ed.kmacro_sync();
            let keys = ed.kmacro.last.as_ref().map(|m| m.keys.clone());
            match keys {
                Some(keys) => ed.kmacro_display("Macro", Some(&keys[..])),
                None => ed.set_message("No keyboard macros are left"),
            }
            Ok(())
        }),
        Command::new(
            "kmacro-swap-ring",
            Local,
            "Swap the last keyboard macro and the one before it.",
            here!(),
        )
        .keys(&[(G, "C-x C-k C-t")])
        .run(|ed, _| {
            let Some(second) = ed.kmacro.ring.pop_front() else {
                return Err(kmacro_error("Only one keyboard macro is defined"));
            };
            if let Some(old) = ed.kmacro_take_last() {
                ed.kmacro.ring.push_front(old);
            }
            ed.kmacro_put_last(second);
            ed.kmacro_sync();
            let keys = ed.kmacro.last.as_ref().map(|m| m.keys.clone());
            ed.kmacro_display("Macro", keys.as_deref());
            Ok(())
        }),
        Command::new(
            "kmacro-view-macro",
            Local,
            "Show the last keyboard macro in the echo area.",
            here!(),
        )
        .run(|ed, _| {
            let keys = ed.kmacro.last.as_ref().map(|m| m.keys.clone());
            ed.kmacro_display("Last macro", keys.as_deref());
            Ok(())
        }),
        Command::new(
            "kmacro-view-macro-repeat",
            Local,
            "Show the last keyboard macro; C-v right after shows the ones before it in turn.",
            here!(),
        )
        .keys(&[(G, "C-x C-k C-v")])
        .run(|ed, inv| {
            let again = std::mem::take(&mut ed.kmacro.viewing);
            ed.kmacro.view = if again { ed.kmacro.view + 1 } else { 0 };
            let (what, keys) = match ed.kmacro.view {
                0 => (
                    "Last macro".to_owned(),
                    ed.kmacro.last.as_ref().map(|m| m.keys.clone()),
                ),
                n => (
                    format!("Macro {}", n + 1),
                    ed.kmacro.ring.get(n - 1).map(|m| m.keys.clone()),
                ),
            };
            ed.kmacro_display(&what, keys.as_deref());
            ed.kmacro_repeat_on(inv, "kmacro-view-macro-repeat");
            ed.kmacro.viewing = true;
            Ok(())
        }),
        Command::new(
            "kmacro-insert-counter",
            Reversible,
            "Insert the keyboard macro counter in its format, then add the count (1) to it; \
             with C-u insert the value before the last addition and add nothing.",
            here!(),
        )
        .keys(&[(G, "C-x C-k C-i"), (G, "C-x C-k TAB")])
        .run(|ed, inv| ed.kmacro_insert_counter(inv)),
        Command::new(
            "kmacro-set-counter",
            Local,
            "Set the keyboard macro counter to the count, or to a number read.",
            here!(),
        )
        .keys(&[(G, "C-x C-k C-c")])
        .run(|ed, inv| {
            let value = match inv.prefix_arg {
                Some(n) if inv.args.is_empty() => Some(n.to_string()),
                _ => ed.kmacro_read(inv, "Macro counter value: ", "")?,
            };
            let Some(value) = value else { return Ok(()) };
            let n: i64 = value
                .trim()
                .parse()
                .map_err(|_| kmacro_error(format!("Not a number: {}", shown(&value))))?;
            ed.kmacro.counter = n;
            ed.kmacro.last_counter = n;
            ed.set_message(format!("Macro counter: {n}"));
            Ok(())
        }),
        Command::new(
            "kmacro-add-counter",
            Local,
            "Add the count, or a number read, to the keyboard macro counter.",
            here!(),
        )
        .keys(&[(G, "C-x C-k C-a")])
        .run(|ed, inv| {
            let value = match inv.prefix_arg {
                Some(n) if inv.args.is_empty() => Some(n.to_string()),
                _ => ed.kmacro_read(inv, "Add to macro counter: ", "")?,
            };
            let Some(value) = value else { return Ok(()) };
            let n: i64 = value
                .trim()
                .parse()
                .map_err(|_| kmacro_error(format!("Not a number: {}", shown(&value))))?;
            ed.kmacro.last_counter = ed.kmacro.counter;
            ed.kmacro.counter = ed.kmacro.counter.saturating_add(n);
            ed.set_message(format!("Macro counter: {}", ed.kmacro.counter));
            Ok(())
        }),
        Command::new(
            "kmacro-set-format",
            Local,
            "Read the keyboard macro counter's format (%d, %02d, %x, %c, with text around it).",
            here!(),
        )
        .keys(&[(G, "C-x C-k C-f")])
        .run(|ed, inv| {
            let current = ed.kmacro_counter_format().to_owned();
            let Some(format) = ed.kmacro_read(inv, "Macro counter format: ", &current)? else {
                return Ok(());
            };
            if format.chars().count() > 200 {
                return Err(kmacro_error("A counter format has at most 200 characters"));
            }
            ed.kmacro.format = if format.is_empty() {
                "%d".to_owned()
            } else {
                format
            };
            Ok(())
        }),
        Command::new(
            "kmacro-name-last-macro",
            Local,
            "Read a name and make the last keyboard macro a command of that name, which M-x \
             runs and keys can be bound to; insert-kbd-macro writes it for an init file.",
            here!(),
        )
        .keys(&[(G, "C-x C-k n")])
        .run(|ed, inv| {
            let Some(keys) = ed.kmacro.last.as_ref().map(|m| m.keys.to_vec()) else {
                return Err(kmacro_error("No keyboard macro defined"));
            };
            let Some(name) = ed.kmacro_read(inv, "Name for last kbd macro: ", "")? else {
                return Ok(());
            };
            let name = name.trim().to_owned();
            ed.define_kbd_macro(&name, keys)?;
            ed.set_message(format!("Keyboard macro named {name}"));
            Ok(())
        }),
        Command::new(
            "name-last-kbd-macro",
            Local,
            "Make the last keyboard macro a command of the name given (Emacs's older name of \
             kmacro-name-last-macro).",
            here!(),
        )
        .run(|ed, inv| {
            let Some(keys) = ed.kmacro.last.as_ref().map(|m| m.keys.to_vec()) else {
                return Err(kmacro_error("No keyboard macro defined"));
            };
            let Some(name) = ed.kmacro_read(inv, "Name for last kbd macro: ", "")? else {
                return Ok(());
            };
            ed.define_kbd_macro(name.trim(), keys)
        }),
        Command::new(
            "define-kbd-macro",
            Local,
            "Define a command NAME that plays KEYS (as kbd reads them): what insert-kbd-macro \
             writes for an init file.",
            here!(),
        )
        .run(|ed, inv| {
            let (Some(name), Some(keys)) = (arg_str(inv, 0), arg_str(inv, 1)) else {
                return Err(kmacro_error("define-kbd-macro takes a name and keys"));
            };
            let name = name.to_owned();
            let keys = parse_keys(keys)?;
            ed.define_kbd_macro(&name, keys)
        }),
        Command::new(
            "kmacro-bind-to-key",
            Local,
            "Read a key (as C-c m; 0 to 9 or A to Z alone mean C-x C-k and that key) and bind \
             the last keyboard macro to it for this session.",
            here!(),
        )
        .keys(&[(G, "C-x C-k b")])
        .run(|ed, inv| {
            let Some(key) = ed.kmacro_read(
                inv,
                "Bind last macro to key (C-c and a letter, or 0 to 9 or A to Z): ",
                "",
            )?
            else {
                return Ok(());
            };
            ed.kmacro_bind_to_key(&key)
        }),
        Command::new(
            "insert-kbd-macro",
            Reversible,
            "Insert at point a control Lisp form that defines again the keyboard macro named \
             (define-kbd-macro), or with an empty name the last one (setopt last-kbd-macro): \
             to keep it, in an init file.",
            here!(),
        )
        .run(|ed, inv| {
            let asked = ed.kmacro_read(inv, "Insert kbd macro (name, empty for the last): ", "")?;
            let Some(name) = asked else {
                return Ok(());
            };
            let form = ed.kbd_macro_form(name.trim())?;
            ed.edit(inv.buffer, edom_protocol::TxnSource::User, None, |rec| {
                rec.insert(rec.buffer().point(), &form)
            })?;
            Ok(())
        }),
        Command::new(
            "edit-kbd-macro",
            Local,
            "Edit a keyboard macro in a buffer, one key a line: RET (empty) for the last one, \
             @a for register a, or a macro's name. C-c C-c there stores it, C-c C-k gives up.",
            here!(),
        )
        .keys(&[(G, "C-x C-k e")])
        .run(|ed, inv| {
            let Some(which) = ed.kmacro_read(
                inv,
                "Keyboard macro to edit (RET for the last, @a, or a name): ",
                "",
            )?
            else {
                return Ok(());
            };
            ed.kmacro_edit(&which)
        }),
        Command::new(
            "kmacro-edit-macro",
            Local,
            "Edit the last keyboard macro in a buffer, one key a line.",
            here!(),
        )
        .keys(&[(G, "C-x C-k RET"), (G, "C-x C-k C-e")])
        .run(|ed, _| ed.kmacro_edit("")),
        Command::new(
            "edmacro-finish-edit",
            Local,
            "Store the keys of this edit buffer as the keyboard macro it edits, and close it.",
            here!(),
        )
        .keys(&[(EDMACRO_LAYER, "C-c C-c"), (EDMACRO_NORMAL_LAYER, "Z Z")])
        .run(|ed, inv| ed.kmacro_finish_edit(inv.buffer)),
        Command::new(
            "edmacro-abort",
            Local,
            "Close this edit buffer and leave the keyboard macro as it was.",
            here!(),
        )
        .keys(&[(EDMACRO_LAYER, "C-c C-k"), (EDMACRO_NORMAL_LAYER, "Z Q")])
        .run(|ed, inv| {
            if ed.kmacro.edits.remove(&inv.buffer).is_none() {
                return Err(kmacro_error(
                    "This buffer is not a keyboard macro's edit buffer",
                ));
            }
            let _ = ed.remove_buffer(inv.buffer);
            ed.set_message("Keyboard macro left as it was");
            Ok(())
        }),
        Command::new(
            "apply-macro-to-region-lines",
            Reversible,
            "Play the last keyboard macro at the start of each line of the region, as one undo \
             step.",
            here!(),
        )
        .keys(&[(G, "C-x C-k r")])
        .run(|ed, inv| ed.kmacro_apply_to_region_lines(inv.buffer)),
        Command::new(
            "consult-kmacro",
            Reversible,
            "Pick one of the keyboard macros (the last and the ring's) and play it.",
            here!(),
        )
        .run(|ed, _| ed.kmacro_pick()),
        Command::new(
            "start-kbd-macro",
            Local,
            "Start recording a keyboard macro; with an argument true (or a prefix argument), \
             append to the last one without playing it first.",
            here!(),
        )
        .run(|ed, inv| {
            let append = matches!(inv.args.first(), Some(edom_protocol::Value::Bool(true)))
                || inv.prefix_arg.is_some();
            ed.start_kbd_macro(MacroTarget::Last, append)
        }),
        Command::new(
            "end-kbd-macro",
            Local,
            "End the keyboard macro being recorded; with a count N, play it N - 1 times more.",
            here!(),
        )
        .run(|ed, inv| ed.kmacro_end_macro(inv.prefix_arg.or_else(|| arg_int(inv, 0)))),
        Command::new(
            "execute-kbd-macro",
            Reversible,
            "Play KEYS (as kbd reads them; with NAMED true, the name of a keyboard macro) \
             COUNT times (0: until it stops), after the command that runs this.",
            here!(),
        )
        .run(|ed, inv| {
            let Some(text) = arg_str(inv, 0) else {
                return Err(kmacro_error("execute-kbd-macro takes keys"));
            };
            // A string is keys, as Emacs's; a name only when the Lisp said it is one (a
            // symbol), so `"dd"` types `d d` even when a macro is named `dd` (D14).
            let named = matches!(inv.args.get(2), Some(edom_protocol::Value::Bool(true)));
            let keys = match named {
                true => match ed.kmacro.named.get(text) {
                    Some(keys) => keys.to_vec(),
                    None => {
                        return Err(kmacro_error(format!(
                            "{} is not a named keyboard macro",
                            shown(text)
                        )))
                    }
                },
                false => parse_keys(text)?,
            };
            let count = arg_int(inv, 1).or(inv.prefix_arg);
            ed.execute_kbd_macro(&keys, count, "the keyboard macro")
        }),
    ];
    for command in commands {
        ed.define_command(command);
    }
}
