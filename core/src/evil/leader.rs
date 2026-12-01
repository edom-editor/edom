//! The leader and the localleader keys (decision 0142, EV-0031).
//!
//! The leader map lives in [`EVIL_LEADER_LAYER`], its keys written after `SPC` whatever the
//! leader key is: `SPC` there stands for the leader, so `(leader "f f" ...)` and
//! `(keymap-set leader "SPC f f" ...)` mean the same with any leader key. Four settings say
//! where the maps are reached:
//!
//! - `evil-leader-key` (`"SPC"`): the leader in evil's normal and visual states. Another key
//!   leaves the leader layer off and binds that key, in [`EVIL_LEADER_KEY_LAYER`], to the
//!   leader map.
//! - `evil-leader-alt-key` (`"C-c SPC"`): the leader from anywhere, evil or not: in the
//!   global map (so without evil, and in insert state) and in a terminal's insert state,
//!   whose keys go to the program. `C-c SPC` is neither `C-c` and a letter, which Emacs keeps
//!   for its users, nor a key Emacs binds; `M-SPC`, Doom's, is Emacs's `just-one-space`.
//! - `evil-localleader-key` (`"SPC m"`, Doom's): a mode's own leader map, `NAME/localleader`
//!   (`dired-mode-map/localleader`), in normal and visual state in the mode's buffers.
//! - `evil-localleader-alt-key` (`"C-c SPC m"`): the same from the mode's own keymap, so
//!   without evil.
//!
//! A mode's localleader map is made when something binds in it: a mode without one keeps
//! `SPC m` as the leader map has it.

use std::collections::BTreeSet;

use edom_protocol::{KeyChord, KeySeq, NamedKey, Value, WireError};

use crate::editor::{Editor, GLOBAL_LAYER};
use crate::evil::{EVIL_LEADER_LAYER, EVIL_LEADER_PRECEDENCE};
use crate::package::SettingKind;
use crate::terminal::TERMINAL_INSERT_LAYER;

/// The setting naming the leader key of evil's normal and visual states.
pub const LEADER_KEY: &str = "evil-leader-key";
/// The setting naming the key the leader map is under everywhere, evil or not.
pub const LEADER_ALT_KEY: &str = "evil-leader-alt-key";
/// The setting naming the localleader key of normal and visual states.
pub const LOCALLEADER_KEY: &str = "evil-localleader-key";
/// The setting naming the localleader key in the modes' own keymaps.
pub const LOCALLEADER_ALT_KEY: &str = "evil-localleader-alt-key";

/// The layer that binds a leader key other than `SPC` to the leader map. On where the
/// leader layer would be.
pub const EVIL_LEADER_KEY_LAYER: &str = "evil-leader-key";

/// What a mode's localleader layer is called after the mode's layer: `dired/localleader`.
pub const LOCALLEADER_SUFFIX: &str = "/localleader";

/// What which-key calls the leader and the localleader prefixes.
const LEADER_LABEL: &str = "Leader";
const LOCALLEADER_LABEL: &str = "Local leader";

/// Where the leader is and which localleader maps there are.
#[derive(Debug, Default)]
pub(crate) struct LeaderKeys {
    /// The leader key is not `SPC`: the leader layer stays off and
    /// [`EVIL_LEADER_KEY_LAYER`] reaches the map instead.
    pub(crate) moved: bool,
    /// The localleader layers made so far.
    local: BTreeSet<String>,
}

fn space() -> KeyChord {
    KeyChord::named(NamedKey::Space)
}

/// The keys a leader setting names: `None` for the empty string (no key).
fn keys_of(text: &str) -> Result<Option<KeySeq>, WireError> {
    if text.trim().is_empty() {
        return Ok(None);
    }
    text.parse::<KeySeq>()
        .map(Some)
        .map_err(|e| WireError::new(edom_protocol::error_kind::BAD_KEY, format!("{text}: {e}")))
}

fn apply(ed: &mut Editor, _buffer: Option<edom_protocol::BufferId>) -> Result<(), WireError> {
    ed.leader_sync()
}

impl Editor {
    fn leader_setting(&self, name: &str) -> Result<Option<KeySeq>, WireError> {
        keys_of(&self.setting_str_in(name, None).unwrap_or_default())
    }

    /// Bind the leader keys the settings name to the leader map, and the localleader keys
    /// to the localleader maps.
    pub(crate) fn leader_sync(&mut self) -> Result<(), WireError> {
        let key = self.leader_setting(LEADER_KEY)?;
        let alt = self.leader_setting(LEADER_ALT_KEY)?;
        let local = self.leader_setting(LOCALLEADER_KEY)?;
        let local_alt = self.leader_setting(LOCALLEADER_ALT_KEY)?;
        let under = [space()];
        for gone in self
            .keymaps
            .unbind_mounts(EVIL_LEADER_KEY_LAYER, EVIL_LEADER_LAYER)
        {
            let _ = self
                .keymaps
                .set_label(EVIL_LEADER_KEY_LAYER, gone.chords(), None);
        }
        let moved = key.as_ref().is_none_or(|k| k.chords() != under);
        self.evil.leader.moved = moved;
        if let (true, Some(key)) = (moved, &key) {
            self.keymaps.bind_under(
                EVIL_LEADER_KEY_LAYER,
                key.chords(),
                EVIL_LEADER_LAYER,
                &under,
            )?;
            self.keymaps
                .set_label(EVIL_LEADER_KEY_LAYER, key.chords(), Some(LEADER_LABEL))?;
        }
        for layer in [GLOBAL_LAYER, TERMINAL_INSERT_LAYER] {
            if !self.keymaps.has(layer) {
                continue;
            }
            for gone in self.keymaps.unbind_mounts(layer, EVIL_LEADER_LAYER) {
                let _ = self.keymaps.set_label(layer, gone.chords(), None);
            }
            if let Some(alt) = &alt {
                self.keymaps
                    .bind_under(layer, alt.chords(), EVIL_LEADER_LAYER, &under)?;
                self.keymaps
                    .set_label(layer, alt.chords(), Some(LEADER_LABEL))?;
            }
        }
        let layers: Vec<String> = self.evil.leader.local.iter().cloned().collect();
        for layer in layers {
            self.localleader_mount(&layer, local.as_ref(), local_alt.as_ref())?;
        }
        self.evil_sync_layers();
        self.which_key_sync();
        Ok(())
    }

    /// The leader key of normal and visual states, as the setting names it.
    pub fn leader_key(&self) -> Option<KeySeq> {
        self.leader_setting(LEADER_KEY).ok().flatten()
    }

    /// If `layer` names a mode's localleader map (`dired-mode-map/localleader`) that does
    /// not exist yet, make it and bind the localleader keys to it in the mode's layers.
    pub(crate) fn localleader_wanted(&mut self, layer: &str) -> Result<(), WireError> {
        let resolved = self.keymaps.resolve(layer);
        let Some(base) = resolved.strip_suffix(LOCALLEADER_SUFFIX) else {
            return Ok(());
        };
        if self.keymaps.has(&resolved) {
            return Ok(());
        }
        if !self.keymaps.has(base) {
            return Err(WireError::new(
                edom_protocol::error_kind::UNKNOWN_LAYER,
                format!("no keymap layer {base:?} for the localleader map {layer:?}"),
            ));
        }
        self.define_layer(&resolved, crate::keymap::BUFFER_PRECEDENCE);
        self.evil.leader.local.insert(resolved.clone());
        let local = self.leader_setting(LOCALLEADER_KEY)?;
        let local_alt = self.leader_setting(LOCALLEADER_ALT_KEY)?;
        self.localleader_mount(&resolved, local.as_ref(), local_alt.as_ref())
    }

    /// The localleader maps made so far, by layer.
    pub fn localleader_layers(&self) -> Vec<String> {
        self.evil.leader.local.iter().cloned().collect()
    }

    /// Bind `key` in the evil state layers of `layer`'s mode, and `alt` in its own layer, to
    /// the localleader map `layer`.
    fn localleader_mount(
        &mut self,
        layer: &str,
        key: Option<&KeySeq>,
        alt: Option<&KeySeq>,
    ) -> Result<(), WireError> {
        let Some(base) = layer.strip_suffix(LOCALLEADER_SUFFIX) else {
            return Ok(());
        };
        let states = [format!("{base}/normal"), format!("{base}/visual")];
        let places = states
            .iter()
            .map(|state| (state.as_str(), key))
            .chain(std::iter::once((base, alt)));
        let places: Vec<(String, Option<KeySeq>)> = places
            .map(|(place, key)| (place.to_owned(), key.cloned()))
            .collect();
        for (place, key) in places {
            if !self.keymaps.has(&place) {
                continue;
            }
            for gone in self.keymaps.unbind_mounts(&place, layer) {
                let _ = self.keymaps.set_label(&place, gone.chords(), None);
            }
            if let Some(key) = key {
                self.keymaps.bind_keymap(&place, key.chords(), layer)?;
                self.keymaps
                    .set_label(&place, key.chords(), Some(LOCALLEADER_LABEL))?;
            }
        }
        Ok(())
    }
}

pub(crate) fn install(ed: &mut Editor) {
    ed.define_layer(EVIL_LEADER_KEY_LAYER, EVIL_LEADER_PRECEDENCE);
    for (name, default, doc) in [
        (
            LEADER_KEY,
            "SPC",
            "The leader key of evil's normal and visual states: the key the leader map is \
             under (SPC f f). The leader map's keys are written after SPC whatever this is \
             ((leader \"f f\" ...)).",
        ),
        (
            LEADER_ALT_KEY,
            "C-c SPC",
            "The key the leader map is under everywhere, with evil or without it, and in a \
             terminal's insert state: C-c SPC f f is SPC f f. The empty string for none.",
        ),
        (
            LOCALLEADER_KEY,
            "SPC m",
            "The localleader key of evil's normal and visual states: the key a mode's own \
             leader map (NAME-mode-map/localleader, bound with localleader) is under in the \
             mode's buffers, as Doom's SPC m.",
        ),
        (
            LOCALLEADER_ALT_KEY,
            "C-c SPC m",
            "The key a mode's localleader map is under in the mode's own keymap, with evil or \
             without it. The empty string for none.",
        ),
    ] {
        ed.define_core_setting(
            crate::settings::spec(name, SettingKind::Str, Value::Str(default.into()), doc),
            Some(apply),
        );
    }
    ed.leader_sync().expect("the default leader keys are keys");
}
