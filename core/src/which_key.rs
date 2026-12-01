//! Which-key: what can be typed next in an unfinished key sequence.
//!
//! The core answers one question, [`Editor::which_key`], and only when asked. A front end
//! draws the panel and owns the pause before it: after each key it reads
//! [`Editor::which_key_status`], which is a few loads, and when the generation there has
//! changed it hides the panel and starts (or does not start) a timer as the trigger says.
//! When the timer fires and the generation is still the same, it asks [`Editor::which_key`]
//! once. The core reads no clock. See docs/design/decisions/which-key.md.

use std::sync::atomic::{AtomicU64, Ordering};

use edom_protocol::{Effect, Key, KeyChord, KeySeq, NamedKey, WireError};

use crate::command::Command;
use crate::editor::{Editor, DEFAULT_LAYER};
use crate::evil::{EVIL_LEADER_LAYER, EVIL_MOTION_LAYER, EVIL_OPERATOR_LAYER};
use crate::here;
use crate::keymap::{Lookup, NextTarget};

/// The command that shows the panel at once. It is what `C-h` runs after a prefix that
/// does not bind `C-h` itself.
pub const WHICH_KEY_SHOW: &str = "which-key-show";
/// The command that turns the panel that appears after a pause on and off.
pub const WHICH_KEY_MODE: &str = "which-key-mode";
/// What a prefix nobody named is called, as in which-key.
pub const DEFAULT_PREFIX_LABEL: &str = "+prefix";
/// The pause before the panel appears, in milliseconds (`which-key-idle-delay`).
pub const DEFAULT_IDLE_DELAY_MS: u32 = 300;

/// The key that asks for the panel after a prefix.
fn help_chord() -> KeyChord {
    KeyChord::ctrl('h')
}

fn escape_chord() -> KeyChord {
    KeyChord::named(NamedKey::Escape)
}

/// What the user has set about which-key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WhichKeySettings {
    /// Whether the panel appears by itself after a pause. `which-key-show` works either way.
    pub enabled: bool,
    /// The pause, in milliseconds.
    pub idle_delay_ms: u32,
    /// Whether an operator waiting for its motion (`d`) counts as a sequence in progress.
    pub show_operator_state: bool,
}

impl Default for WhichKeySettings {
    fn default() -> WhichKeySettings {
        WhichKeySettings {
            enabled: true,
            idle_delay_ms: DEFAULT_IDLE_DELAY_MS,
            show_operator_state: true,
        }
    }
}

/// When a front end should show the panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhichKeyTrigger {
    /// Not at all: no sequence is in progress, or which-key is off and nobody asked.
    Never,
    /// If this many milliseconds pass with the generation unchanged.
    AfterMs(u32),
    /// At once: `which-key-show` asked for it.
    Now,
}

/// What a front end reads after each key. Cheap: nothing is computed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WhichKeyStatus {
    /// Changes whenever the key sequence in progress changes (a key was added to it, it
    /// ended, it was shown on request) and whenever the settings change. It never goes
    /// back. While it stays the same, [`Editor::which_key`] answers the same.
    pub generation: u64,
    pub trigger: WhichKeyTrigger,
}

/// The keys that can come next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WhichKey {
    /// The keys typed so far ([`Editor::keys_in_progress`]): `SPC b`, `3 d`, `d i`.
    pub prefix: Vec<KeyChord>,
    /// `prefix` as text, the keys separated by spaces.
    pub prefix_text: String,
    /// The name of the prefix typed so far, if a layer names it (`SPC b` is "Buffer").
    pub label: Option<String>,
    /// The operator that the next keys give a motion or text object to (`"evil-delete"`).
    pub operator: Option<&'static str>,
    /// `describe-key` is reading: the next key is described, not run.
    pub describing: bool,
    /// Every key that can come next, in display order. A front end shows a window of it;
    /// its length is the total.
    pub entries: Vec<WhichKeyEntry>,
}

impl WhichKey {
    /// At most `len` entries starting with entry `start`: one page of the panel.
    pub fn page(&self, start: usize, len: usize) -> &[WhichKeyEntry] {
        let start = start.min(self.entries.len());
        let end = start.saturating_add(len).min(self.entries.len());
        &self.entries[start..end]
    }
}

/// One key that can come next, and what pressing it does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WhichKeyEntry {
    pub key: KeyChord,
    /// `key` as text (`b`, `TAB`, `C-k`).
    pub key_text: String,
    /// The keymap layer whose binding takes effect.
    pub layer: String,
    pub target: WhichKeyTarget,
}

impl WhichKeyEntry {
    /// One line to show beside the key: the first line of the command's docstring, the
    /// command's name if it has none, or the prefix's label.
    pub fn description(&self) -> &str {
        match &self.target {
            WhichKeyTarget::Command { name, doc, .. } if doc.is_empty() => name,
            WhichKeyTarget::Command { doc, .. } => doc,
            WhichKeyTarget::Prefix { label, .. } => label,
        }
    }

    /// Whether more keys follow this one.
    pub fn is_prefix(&self) -> bool {
        matches!(self.target, WhichKeyTarget::Prefix { .. })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WhichKeyTarget {
    /// The key completes the sequence and runs a command.
    Command {
        name: String,
        /// The first line of the docstring. Empty if there is none.
        doc: String,
        /// `None` when the key is bound to a command that has not been defined.
        effect: Option<Effect>,
    },
    /// The key is the start of longer bindings.
    Prefix {
        /// The name given to the prefix, or [`DEFAULT_PREFIX_LABEL`].
        label: String,
        /// Whether a layer named it.
        named: bool,
        /// How many commands can be reached through it.
        bindings: usize,
    },
}

/// Which-key's part of the editor state.
#[derive(Debug, Default)]
pub(crate) struct WhichKeyState {
    settings: WhichKeySettings,
    generation: u64,
    /// Whether a sequence was in progress when the generation was last looked after.
    active: bool,
    /// `which-key-show` ran during the key or command being handled.
    show_requested: bool,
    /// The panel was asked for and the sequence has not changed since.
    show_now: bool,
    /// How many times the list of next keys has been computed.
    computations: AtomicU64,
}

/// Where a chord sorts among its siblings: which-key's `which-key-key-order`. Named keys
/// that have a short name come first (`DEL`, `ESC`, `RET`, `SPC`, `TAB`), then single
/// characters in code point order (digits and most punctuation, capitals, small letters),
/// then function keys by number, then chords with modifiers (by modifiers, then by the key
/// under them in this same order), then the other named keys.
fn order(chord: &KeyChord) -> (u8, String, u8, u32, String) {
    let bare = KeyChord {
        mods: Default::default(),
        key: chord.key,
    };
    let text = bare.to_string();
    let (class, number) = match chord.key {
        Key::Named(
            NamedKey::Return
            | NamedKey::Tab
            | NamedKey::Space
            | NamedKey::Escape
            | NamedKey::Backspace,
        ) => (0, 0),
        Key::Char(c) => (1, u32::from(c)),
        Key::Named(NamedKey::F(n)) => (2, u32::from(n)),
        Key::Named(_) => (4, 0),
    };
    if chord.mods.is_empty() {
        (class, String::new(), class, number, text)
    } else {
        let whole = chord.to_string();
        let mods = whole[..whole.len() - text.len()].to_owned();
        (3, mods, class, number, text)
    }
}

/// The first line of a docstring.
fn first_line(doc: &str) -> &str {
    doc.lines().next().unwrap_or("").trim()
}

impl Editor {
    // ----- the query -----------------------------------------------------------------------

    /// The keys that can come next in the key sequence in progress, each resolved as
    /// [`Editor::handle_key`] would resolve it: the same layers, precedence and shadowing.
    /// `None` when no sequence is in progress.
    ///
    /// A sequence is in progress after a prefix key (`SPC`, `C-x`, `g`, `d i`), and, unless
    /// [`WhichKeySettings::show_operator_state`] is off, while an evil operator waits for
    /// its motion (`d`): then the entries are the keys of the motion and operator-pending
    /// layers. A count alone, `C-u` alone and a key that waits for a character (`f`, `r`)
    /// are not: any key may follow.
    ///
    /// This is the only place the list is computed, and nothing calls it but a front end
    /// that is about to show it. The answer is the same until
    /// [`WhichKeyStatus::generation`] changes.
    pub fn which_key(&self) -> Option<WhichKey> {
        if !self.which_key_active() {
            return None;
        }
        self.which_key.computations.fetch_add(1, Ordering::Relaxed);
        let buffer = self.current_buffer();
        let keys = self.pending_keys();
        // `describe-key` reading on after an operator key: what follows is resolved by
        // evil, not by the sequence's own bindings.
        if self.describing && !matches!(self.lookup(buffer, keys), Lookup::Prefix) {
            return None;
        }
        let root = keys.is_empty();
        // With evil on, ESC abandons the sequence, so nothing bound after a prefix to ESC
        // can be reached.
        let skip = self.evil_enabled().then(escape_chord);
        let focus = self.focus_in(buffer);
        // An open menu has the keyboard: what can follow is its own keys (`-` then `a`).
        let menu = self.transient_has_keys(buffer);
        let rank = |layer: &str, active: bool| {
            if menu {
                (layer == crate::transient::TRANSIENT_LAYER).then_some(0)
            } else {
                self.layer_rank(buffer, focus, layer, active)
            }
        };
        let mut entries: Vec<WhichKeyEntry> = self
            .keymaps
            .next_keys(buffer, keys, skip, rank)
            .into_iter()
            // After an operator every key is live, as in normal state. The ones that mean
            // something to the operator are those of evil's own layers.
            .filter(|next| !root || matches!(next.layer, EVIL_OPERATOR_LAYER | EVIL_MOTION_LAYER))
            .map(|next| WhichKeyEntry {
                key: next.chord,
                key_text: next.chord.to_string(),
                layer: next.layer.to_owned(),
                target: match next.target {
                    NextTarget::Command(name) => {
                        let spec = self.command(name);
                        // A label the binding's own layer gives the whole sequence (an
                        // init file's which-key name) stands in for the docstring.
                        let mut seq = keys.to_vec();
                        seq.push(next.chord);
                        let label = self.keymaps.label(next.layer, &seq).ok().flatten();
                        WhichKeyTarget::Command {
                            name: name.to_string(),
                            doc: label
                                .unwrap_or_else(|| spec.map_or("", |s| first_line(&s.doc)))
                                .to_owned(),
                            effect: spec.map(|s| s.effect),
                        }
                    }
                    NextTarget::Prefix { label, below } => WhichKeyTarget::Prefix {
                        label: label.unwrap_or(DEFAULT_PREFIX_LABEL).to_owned(),
                        named: label.is_some(),
                        bindings: below,
                    },
                },
            })
            .collect();
        if entries.is_empty() {
            return None;
        }
        entries.sort_by_cached_key(|entry| order(&entry.key));
        let prefix = self.keys_in_progress().to_vec();
        let prefix_text = prefix
            .iter()
            .map(KeyChord::to_string)
            .collect::<Vec<_>>()
            .join(" ");
        let label = (!root)
            .then(|| self.keymaps.label_among(buffer, keys, rank))
            .flatten()
            .map(str::to_owned);
        Some(WhichKey {
            prefix,
            prefix_text,
            label,
            operator: self.evil_pending_operator(),
            describing: self.describing,
            entries,
        })
    }

    /// How many times [`Editor::which_key`] has computed its list. For tests and benches
    /// that check the typing path computes nothing.
    pub fn which_key_computations(&self) -> u64 {
        self.which_key.computations.load(Ordering::Relaxed)
    }

    // ----- what a front end reads after each key ---------------------------------------------

    /// Whether to show the panel, and the generation of the key sequence in progress.
    pub fn which_key_status(&self) -> WhichKeyStatus {
        let state = &self.which_key;
        let trigger = if !state.active {
            WhichKeyTrigger::Never
        } else if state.show_now {
            WhichKeyTrigger::Now
        } else if state.settings.enabled {
            WhichKeyTrigger::AfterMs(state.settings.idle_delay_ms)
        } else {
            WhichKeyTrigger::Never
        };
        WhichKeyStatus {
            generation: state.generation,
            trigger,
        }
    }

    /// Whether a key sequence that [`Editor::which_key`] lists is in progress.
    fn which_key_active(&self) -> bool {
        !self.pending.is_empty()
            || (self.evil_awaits_motion()
                && !self.describing
                && self.which_key.settings.show_operator_state)
    }

    /// Bring the generation up to date. Called after every key and after every command a
    /// host runs. When no sequence is in progress and none was, this is two tests.
    #[inline]
    pub(crate) fn which_key_sync(&mut self) {
        let active = self.which_key_active();
        if active || self.which_key.active {
            let state = &mut self.which_key;
            state.active = active;
            state.generation += 1;
            state.show_now = active && std::mem::take(&mut state.show_requested);
        }
    }

    // ----- settings ------------------------------------------------------------------------

    pub fn which_key_settings(&self) -> WhichKeySettings {
        self.which_key.settings
    }

    /// Change the settings. The generation changes, so a front end looks again.
    pub fn set_which_key_settings(&mut self, settings: WhichKeySettings) {
        self.which_key.settings = settings;
        self.which_key.generation += 1;
        self.which_key.active = self.which_key_active();
        self.which_key.show_now &= self.which_key.active;
    }

    // ----- prefix labels -------------------------------------------------------------------

    /// Name the prefix `key` of `layer` (`SPC b` in the leader layer is "Buffer"), or take
    /// the name away with `None`. The prefix need not have bindings yet. A prefix that
    /// several active layers name has the name of the layer lookup prefers.
    pub fn set_prefix_label(
        &mut self,
        layer: &str,
        key: &KeySeq,
        label: Option<&str>,
    ) -> Result<(), WireError> {
        self.localleader_wanted(layer)?;
        self.keymaps.set_label(layer, key.chords(), label)
    }

    /// [`Editor::set_prefix_label`] with the key in protocol syntax (`"SPC b"`).
    pub fn set_prefix_label_str(
        &mut self,
        layer: &str,
        key: &str,
        label: &str,
    ) -> Result<(), WireError> {
        let seq: KeySeq = key
            .parse()
            .map_err(|e| WireError::new(edom_protocol::error_kind::BAD_KEY, format!("{e}")))?;
        self.set_prefix_label(layer, &seq, Some(label))
    }

    /// The name `layer` gives the prefix `key`, if it gives one.
    pub fn prefix_label(&self, layer: &str, key: &KeySeq) -> Option<&str> {
        self.keymaps.label(layer, key.chords()).ok().flatten()
    }

    // ----- the help key --------------------------------------------------------------------

    /// Whether the unbound sequence `keys` is a prefix followed by `C-h`, which shows the
    /// panel (as `prefix-help-command` does under which-key).
    pub(crate) fn which_key_help(
        &self,
        buffer: edom_protocol::BufferId,
        keys: &[KeyChord],
    ) -> bool {
        match keys {
            [prefix @ .., last] if !prefix.is_empty() && *last == help_chord() => {
                matches!(self.lookup(buffer, prefix), Lookup::Prefix)
            }
            _ => false,
        }
    }

    /// Whether the pending keys, which are bound to nothing, end in the help key after a
    /// prefix. Key dispatch asks this only for a sequence that would otherwise be reported
    /// as undefined.
    pub(crate) fn which_key_help_pending(&self) -> bool {
        self.pending.len() >= 2 && self.pending.last() == Some(&help_chord())
    }
}

/// The layer `which-key-show` is reported in for `<prefix> C-h`: no layer binds it.
pub(crate) const HELP_LAYER: &str = DEFAULT_LAYER;

/// Define the which-key commands.
pub(crate) fn install(ed: &mut Editor) {
    ed.define_command(
        Command::new(
            WHICH_KEY_SHOW,
            Effect::Pure,
            "Show the keys that can come next in the key sequence in progress, without waiting. \
             C-h runs this after any prefix that does not bind C-h.",
            here!(),
        )
        .run(|ed, _| {
            if !ed.which_key_active() {
                ed.set_message("No key sequence in progress");
                return Ok(());
            }
            ed.which_key.show_requested = true;
            // The sequence goes on: its count and its operator stay.
            ed.keep.prefix = true;
            ed.evil.keep_op = true;
            Ok(())
        }),
    );
    ed.define_mode(
        crate::mode::Mode::new(
            WHICH_KEY_MODE,
            "Turn the panel of next keys that appears after a pause on or off.",
            here!(),
        )
        .global_state(
            |ed| ed.which_key_settings().enabled,
            |ed, on| {
                let mut settings = ed.which_key_settings();
                settings.enabled = on;
                ed.set_which_key_settings(settings);
                Ok(())
            },
        )
        .message(|_, _, on| if on { "Which-key on" } else { "Which-key off" }.to_owned()),
    )
    .expect("which-key-mode is a mode");
}

/// Name the groups of edom's own leader map (decision 0035). An init file renames them
/// and names its own (`leader-group`). Called when evil defines its layers.
pub(crate) fn label_leader(ed: &mut Editor) {
    for (key, label) in DEFAULT_LEADER_LABELS {
        ed.set_prefix_label_str(EVIL_LEADER_LAYER, key, label)
            .expect("leader label is valid");
    }
}

/// The groups of edom's own leader map and their names.
pub const DEFAULT_LEADER_LABELS: [(&str, &str); 9] = [
    ("SPC b", "buffer"),
    ("SPC f", "file"),
    ("SPC g", "git"),
    ("SPC h", "help"),
    ("SPC p", "project"),
    ("SPC q", "quit"),
    ("SPC s", "search"),
    ("SPC w", "window"),
    ("SPC TAB", "workspace"),
];
