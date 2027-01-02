//! Layered keymaps (docs/architecture.md's invariant "One keymap").
//!
//! A layer is a named trie from key sequences to command names, with an explicit precedence.
//! A layer is consulted when it is enabled everywhere or enabled in the buffer in question.
//! Lookup asks the active layers from highest precedence down and takes the first that says
//! anything about the sequence, so a binding in a higher layer shadows the layers below it.
//!
//! Two of Emacs's keymap features are general here (decision 0100):
//!
//! - **Prefix keymaps.** A key may be bound to another layer ([`Keymaps::bind_keymap`]),
//!   as Emacs binds a key to a keymap (`C-x 4`, projectile's `C-c p`): the keys after it are
//!   looked up in that layer's bindings, whether or not the layer itself is enabled. A key
//!   bound to a layer that does not exist (yet) is an empty prefix.
//! - **Command remapping.** A layer may remap a command to another (`[remap kill-line]`,
//!   written `"<remap> <kill-line>"` as Emacs's `keymap-set` does): wherever the layer
//!   applies, a key that would run the first command runs the second. The remapping is
//!   chosen among the layers as a key's binding is (precedence, then the innermost node,
//!   then the newest layer), and applies once, as in Emacs: a command remapped to one that
//!   is remapped again runs the second.

use std::collections::HashMap;
use std::sync::Arc;

use edom_protocol::{error_kind, BufferId, KeyChord, KeySeq, WireError};

/// What the key of a binding names (decision 0100): a key sequence, or the command a
/// remapping replaces, written as Emacs's `keymap-set` takes it (`"<remap> <kill-line>"`)
/// or as its vector is printed (`"[remap kill-line]"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyTarget {
    Keys(KeySeq),
    Remap(String),
}

impl KeyTarget {
    /// `key` as a binding's key: `"C-c u"`, `"<remap> <kill-line>"`, `"[remap kill-line]"`.
    pub fn parse(key: &str) -> Result<KeyTarget, WireError> {
        let key = key.trim();
        let bad = |why: String| WireError::new(error_kind::BAD_KEY, why);
        let command = if let Some(inner) = key.strip_prefix('[').and_then(|k| k.strip_suffix(']')) {
            match inner.split_whitespace().collect::<Vec<_>>().as_slice() {
                ["remap", command] => Some(*command),
                _ => return Err(bad(format!("{key:?}: a vector key is [remap COMMAND]"))),
            }
        } else if let Some(rest) = key.strip_prefix("<remap>") {
            let rest = rest.trim();
            match rest.strip_prefix('<').and_then(|r| r.strip_suffix('>')) {
                Some(command) if !command.is_empty() && !command.contains(char::is_whitespace) => {
                    Some(command)
                }
                _ => return Err(bad(format!("{key:?}: a remapping is <remap> <COMMAND>"))),
            }
        } else {
            None
        };
        match command {
            Some(command) => Ok(KeyTarget::Remap(command.to_owned())),
            None => key
                .parse()
                .map(KeyTarget::Keys)
                .map_err(|e| bad(format!("{e}"))),
        }
    }
}

/// Precedence of the predefined `global` layer.
pub const GLOBAL_PRECEDENCE: i32 = 0;
/// Precedence of the per-buffer layers.
pub const BUFFER_PRECEDENCE: i32 = 100;
/// Precedence of transient layers that must win over everything (the prefix-argument keys).
pub const OVERRIDE_PRECEDENCE: i32 = 1000;

/// The depth [`Keymaps::lookup_ranked`] takes for a layer that is enabled rather than
/// brought by a node: further out than any node.
pub(crate) const ENABLED_DEPTH: usize = usize::MAX;

#[derive(Debug, Clone)]
enum Binding {
    Command(Arc<str>),
    Prefix(HashMap<KeyChord, Binding>),
    /// A prefix whose continuations are the bindings of the layer named (Emacs's key bound
    /// to a keymap).
    Keymap(Arc<str>),
    /// A prefix whose continuations are the bindings below a prefix of the layer named: the
    /// leader map, kept under `SPC` in evil's leader layer, reached by another key (`C-c
    /// SPC`, or the leader key an init file chose; decision 0142).
    Under(Arc<str>, Arc<[KeyChord]>),
}

/// How many prefix keymaps a key sequence may pass through: a layer that reaches itself
/// through its own keys ends there.
const MOUNT_DEPTH: usize = 8;

/// R79's error for a binding whose keys pass through more than [`MOUNT_DEPTH`] layers.
fn reaches_itself() -> WireError {
    WireError::new(error_kind::BAD_KEY, "a keymap reaches itself")
}

/// The most characters a label keeps (spec/input/keymaps.md#R80).
pub(crate) const LABEL_MAX: usize = 200;

/// A label as it is stored (R80): without control characters and bidirectional overrides,
/// which could make which-key's line say something else, and at most [`LABEL_MAX`]
/// characters.
fn clean_label(label: &str) -> String {
    label
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
        })
        .take(LABEL_MAX)
        .collect()
}

/// R77: refuse a sequence of more than [`edom_protocol::KEY_SEQ_MAX`] chords.
fn check_length(keys: &[KeyChord]) -> Result<(), WireError> {
    if keys.len() > edom_protocol::KEY_SEQ_MAX {
        return Err(WireError::new(
            error_kind::BAD_KEY,
            edom_protocol::KEY_SEQ_TOO_LONG,
        ));
    }
    Ok(())
}

#[derive(Debug)]
struct Layer {
    name: String,
    precedence: i32,
    /// Definition order; breaks precedence ties in favour of the newer layer.
    order: u64,
    everywhere: bool,
    buffers: Vec<BufferId>,
    root: HashMap<KeyChord, Binding>,
    /// Names given to prefixes of this layer (`SPC b` is "Buffer"), by key sequence.
    labels: HashMap<Vec<KeyChord>, String>,
    /// Commands this layer runs others in place of (`[remap kill-line]`), by the command
    /// remapped.
    remaps: HashMap<Arc<str>, Arc<str>>,
}

impl Layer {
    fn is_active(&self, buffer: BufferId) -> bool {
        self.everywhere || self.buffers.contains(&buffer)
    }
}

/// A layer as reported by [`crate::Editor::layers`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayerInfo {
    pub name: String,
    pub precedence: i32,
    /// Enabled in every buffer.
    pub everywhere: bool,
    /// The buffers it is enabled in individually.
    pub buffers: Vec<BufferId>,
}

/// What one layer binds a key sequence to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BindingTarget {
    Command(String),
    /// The sequence is the start of longer bindings in this layer.
    Prefix,
}

/// One layer's answer for a key sequence, as reported by [`crate::Editor::key_bindings`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyBinding {
    pub layer: String,
    pub precedence: i32,
    pub target: BindingTarget,
}

pub(crate) enum Lookup<'a> {
    Command {
        /// What runs: the command bound, or what a layer remaps it to.
        command: &'a Arc<str>,
        /// The layer that binds the key.
        layer: &'a str,
        /// The command bound and the layer that remaps it, when it is remapped.
        remapped_from: Option<(&'a Arc<str>, &'a str)>,
    },
    Prefix,
    Unbound,
}

/// A key that can come next, as found by [`Keymaps::next_keys`].
#[derive(Debug)]
pub(crate) struct NextKey<'a> {
    pub(crate) chord: KeyChord,
    /// The layer whose binding takes effect.
    pub(crate) layer: &'a str,
    pub(crate) target: NextTarget<'a>,
}

#[derive(Debug)]
pub(crate) enum NextTarget<'a> {
    Command(&'a Arc<str>),
    Prefix {
        /// The name a layer gives the prefix, if one does.
        label: Option<&'a str>,
        /// How many commands can be reached through it.
        below: usize,
    },
}

#[derive(Debug, Default)]
pub(crate) struct Keymaps {
    /// Sorted by precedence, highest first.
    layers: Vec<Layer>,
    next_order: u64,
    /// What each layer the Lisp runtime has changed held before its first change: its
    /// bindings and labels, put back by [`Keymaps::revert_lisp`] (decision 0035).
    before_lisp: HashMap<String, LayerContent>,
    /// Other names of layers (decision 0125): Emacs's name of a mode's keymap
    /// (`dired-mode-map`) for the layer edom calls it (`dired`). `NAME/STATE` of an alias is
    /// `LAYER/STATE`. A layer of the alias's own name wins over it.
    aliases: HashMap<String, String>,
}

/// The bindings, labels and remappings of a layer, as [`Keymaps::before_lisp`] keeps them.
#[derive(Debug, Clone)]
struct LayerContent {
    root: HashMap<KeyChord, Binding>,
    labels: HashMap<Vec<KeyChord>, String>,
    remaps: HashMap<Arc<str>, Arc<str>>,
}

fn unknown_layer(name: &str) -> WireError {
    WireError::new(
        error_kind::UNKNOWN_LAYER,
        format!("no keymap layer {name:?}"),
    )
}

/// Remove the binding for `keys` below `map`, pruning prefixes left empty.
fn remove(map: &mut HashMap<KeyChord, Binding>, keys: &[KeyChord]) -> bool {
    let Some((first, rest)) = keys.split_first() else {
        return false;
    };
    if rest.is_empty() {
        return matches!(
            map.get(first),
            Some(Binding::Command(_) | Binding::Keymap(_) | Binding::Under(..))
        ) && map.remove(first).is_some();
    }
    let Some(Binding::Prefix(inner)) = map.get_mut(first) else {
        return false;
    };
    let removed = remove(inner, rest);
    if inner.is_empty() {
        map.remove(first);
    }
    removed
}

/// The commands bound below `map` (`commands`) and the keys bound to layers (`keymaps`),
/// each with its whole key sequence.
fn collect(
    map: &HashMap<KeyChord, Binding>,
    prefix: &mut Vec<KeyChord>,
    commands: &mut Vec<(KeySeq, String)>,
    keymaps: &mut Vec<(KeySeq, String)>,
) {
    for (chord, binding) in map {
        prefix.push(*chord);
        let seq = || KeySeq::new(prefix.clone()).expect("non-empty");
        match binding {
            Binding::Command(command) => commands.push((seq(), command.to_string())),
            Binding::Keymap(layer) | Binding::Under(layer, _) => {
                keymaps.push((seq(), layer.to_string()))
            }
            Binding::Prefix(inner) => collect(inner, prefix, commands, keymaps),
        }
        prefix.pop();
    }
}

impl Keymaps {
    /// The layer `name` names: itself, or what it is another name for
    /// ([`Keymaps::alias`]), with its input state after a `/` kept.
    pub(crate) fn resolve(&self, name: &str) -> String {
        if self.aliases.is_empty() || self.layers.iter().any(|l| l.name == name) {
            return name.to_owned();
        }
        if let Some(layer) = self.aliases.get(name) {
            return layer.clone();
        }
        if let Some((base, state)) = name.rsplit_once('/') {
            if let Some(layer) = self.aliases.get(base) {
                return format!("{layer}/{state}");
            }
        }
        name.to_owned()
    }

    /// Make `alias` another name for `layer` (decision 0125). An alias of an alias names
    /// the layer the other one names.
    pub(crate) fn alias(&mut self, alias: &str, layer: &str) {
        if alias == layer {
            return;
        }
        let layer = self.resolve(layer);
        self.aliases.insert(alias.to_owned(), layer);
    }

    /// How layer `layer` is named to the user (decision 0136): Emacs's name of its keymap,
    /// the `-map` alias that names it (`dired` is `dired-mode-map`), with a layer of one
    /// input state as the keymap's in that state (`terminal/insert` is `vterm-mode-map,
    /// insert state`); the layer's own name when it has no such alias.
    pub(crate) fn display_name(&self, layer: &str) -> String {
        let emacs = |l: &str| {
            let mut names: Vec<&String> = self
                .aliases
                .iter()
                .filter(|(alias, target)| target.as_str() == l && alias.ends_with("-map"))
                .map(|(alias, _)| alias)
                .collect();
            // The shortest, so that `global-map` wins over another name of the global layer.
            names.sort_by_key(|n| (n.len(), n.as_str().to_owned()));
            names.first().map(|n| n.to_string())
        };
        if let Some(name) = emacs(layer) {
            return name;
        }
        if let Some((base, state)) = layer.rsplit_once('/') {
            if let Some(name) = emacs(base) {
                return format!("{name}, {state} state");
            }
        }
        layer.to_owned()
    }

    /// The other names of layers, `(alias, layer)`, sorted.
    pub(crate) fn aliases(&self) -> Vec<(String, String)> {
        let mut all: Vec<(String, String)> = self
            .aliases
            .iter()
            .map(|(a, l)| (a.clone(), l.clone()))
            .collect();
        all.sort();
        all
    }

    fn layer(&self, name: &str) -> Result<&Layer, WireError> {
        let resolved = self.resolve(name);
        self.layers
            .iter()
            .find(|l| l.name == resolved)
            .ok_or_else(|| unknown_layer(name))
    }

    fn layer_mut(&mut self, name: &str) -> Result<&mut Layer, WireError> {
        let resolved = self.resolve(name);
        self.layers
            .iter_mut()
            .find(|l| l.name == resolved)
            .ok_or_else(|| unknown_layer(name))
    }

    pub(crate) fn has(&self, name: &str) -> bool {
        let resolved = self.resolve(name);
        self.layers.iter().any(|l| l.name == resolved)
    }

    /// Create a layer, enabled nowhere. If it exists, only its precedence changes.
    pub(crate) fn define(&mut self, name: &str, precedence: i32) {
        match self.layers.iter_mut().find(|l| l.name == name) {
            Some(layer) => layer.precedence = precedence,
            None => {
                self.layers.push(Layer {
                    name: name.to_owned(),
                    precedence,
                    order: self.next_order,
                    everywhere: false,
                    buffers: Vec::new(),
                    root: HashMap::new(),
                    labels: HashMap::new(),
                    remaps: HashMap::new(),
                });
                self.next_order += 1;
            }
        }
        self.layers
            .sort_by_key(|l| std::cmp::Reverse((l.precedence, l.order)));
    }

    /// Remove a layer and its bindings. Returns whether it existed.
    pub(crate) fn remove_layer(&mut self, name: &str) -> bool {
        let before = self.layers.len();
        self.layers.retain(|l| l.name != name);
        self.layers.len() != before
    }

    /// Drop a buffer that no longer exists from every layer's list of buffers.
    pub(crate) fn forget_buffer(&mut self, buffer: BufferId) {
        for layer in &mut self.layers {
            layer.buffers.retain(|b| *b != buffer);
        }
    }

    pub(crate) fn set_everywhere(&mut self, name: &str, on: bool) -> Result<(), WireError> {
        self.layer_mut(name)?.everywhere = on;
        Ok(())
    }

    pub(crate) fn set_in_buffer(
        &mut self,
        name: &str,
        buffer: BufferId,
        on: bool,
    ) -> Result<(), WireError> {
        let layer = self.layer_mut(name)?;
        layer.buffers.retain(|b| *b != buffer);
        if on {
            layer.buffers.push(buffer);
        }
        Ok(())
    }

    pub(crate) fn is_active(&self, name: &str, buffer: BufferId) -> bool {
        self.layer(name).is_ok_and(|l| l.is_active(buffer))
    }

    /// Bind `keys` to `command`. The newest binding wins over what it conflicts with: binding
    /// through a key that ran a command turns that key into a prefix, and binding a command to
    /// a prefix drops the bindings below it.
    pub(crate) fn bind(
        &mut self,
        layer: &str,
        keys: &[KeyChord],
        command: &str,
    ) -> Result<(), WireError> {
        self.bind_as(layer, keys, Binding::Command(Arc::from(command)))
    }

    /// Bind `keys` to the layer `keymap`, as a prefix: the keys after them are looked up
    /// in its bindings (Emacs's `(keymap-set MAP KEY KEYMAP)`). `keymap` need not exist yet;
    /// until it does, the keys are an empty prefix.
    pub(crate) fn bind_keymap(
        &mut self,
        layer: &str,
        keys: &[KeyChord],
        keymap: &str,
    ) -> Result<(), WireError> {
        let keymap = self.resolve(keymap);
        self.bind_as(layer, keys, Binding::Keymap(Arc::from(keymap.as_str())))
    }

    /// Bind `keys` in `layer` to what is below `under` in the layer `target`, as a prefix:
    /// the keys after them are looked up there (decision 0142). `target` need not exist yet.
    pub(crate) fn bind_under(
        &mut self,
        layer: &str,
        keys: &[KeyChord],
        target: &str,
        under: &[KeyChord],
    ) -> Result<(), WireError> {
        let target = self.resolve(target);
        let binding = Binding::Under(Arc::from(target.as_str()), Arc::from(under));
        let layer = self.resolve(layer);
        // Bound in `layer` itself, not through a key of it bound to a layer.
        let found = self.layer_mut(&layer)?;
        let Some((last, init)) = keys.split_last() else {
            return Err(WireError::new(error_kind::BAD_KEY, "empty key sequence"));
        };
        let mut map = &mut found.root;
        for chord in init {
            let entry = map
                .entry(*chord)
                .or_insert_with(|| Binding::Prefix(HashMap::new()));
            if !matches!(entry, Binding::Prefix(_)) {
                *entry = Binding::Prefix(HashMap::new());
            }
            let Binding::Prefix(next) = entry else {
                unreachable!("just made a prefix");
            };
            map = next;
        }
        map.insert(*last, binding);
        Ok(())
    }

    /// Remove every key of `layer` bound to the layer `target` (whole or below a prefix),
    /// pruning prefixes left empty. Returns the keys that were bound.
    pub(crate) fn unbind_mounts(&mut self, layer: &str, target: &str) -> Vec<KeySeq> {
        let target = self.resolve(target);
        let Ok(found) = self.layer_mut(layer) else {
            return Vec::new();
        };
        fn sweep(
            map: &mut HashMap<KeyChord, Binding>,
            target: &str,
            prefix: &mut Vec<KeyChord>,
            out: &mut Vec<KeySeq>,
        ) {
            let mut gone = Vec::new();
            for (chord, binding) in map.iter_mut() {
                prefix.push(*chord);
                match binding {
                    Binding::Keymap(name) | Binding::Under(name, _) if &**name == target => {
                        out.push(KeySeq::new(prefix.clone()).expect("non-empty"));
                        gone.push(*chord);
                    }
                    Binding::Prefix(inner) => {
                        sweep(inner, target, prefix, out);
                        if inner.is_empty() {
                            gone.push(*chord);
                        }
                    }
                    _ => {}
                }
                prefix.pop();
            }
            for chord in gone {
                map.remove(&chord);
            }
        }
        let mut out = Vec::new();
        sweep(&mut found.root, &target, &mut Vec::new(), &mut out);
        out.sort();
        out
    }

    /// The layer a binding of `keys` in `layer` goes to and the keys it is bound to there:
    /// a key sequence that runs through a key bound to an existing layer binds in that
    /// layer, as Emacs's `keymap-set` defines in the keymap under a prefix. `None` for
    /// `layer` itself. Past [`MOUNT_DEPTH`] layers, `bad-key` "a keymap reaches itself"
    /// (spec/input/keymaps.md#R79): the binding is not made in whatever layer the walk
    /// had reached.
    fn binding_place(
        &self,
        layer: &str,
        keys: &[KeyChord],
        depth: usize,
    ) -> Result<Option<(String, Vec<KeyChord>)>, WireError> {
        if depth >= MOUNT_DEPTH {
            return Err(reaches_itself());
        }
        let Ok(found) = self.layer(layer) else {
            return Ok(None);
        };
        let mut map = &found.root;
        for (i, chord) in keys.iter().enumerate() {
            if i + 1 == keys.len() {
                return Ok(None);
            }
            match map.get(chord) {
                None | Some(Binding::Command(_)) => return Ok(None),
                Some(Binding::Prefix(inner)) => map = inner,
                Some(Binding::Keymap(name)) if self.has(name) => {
                    let rest = &keys[i + 1..];
                    return Ok(Some(
                        self.binding_place(name, rest, depth + 1)?
                            .unwrap_or_else(|| (name.to_string(), rest.to_vec())),
                    ));
                }
                Some(Binding::Under(name, under)) if self.has(name) => {
                    let full: Vec<KeyChord> = under.iter().chain(&keys[i + 1..]).copied().collect();
                    return Ok(Some(
                        self.binding_place(name, &full, depth + 1)?
                            .unwrap_or_else(|| (name.to_string(), full)),
                    ));
                }
                Some(Binding::Keymap(_) | Binding::Under(..)) => return Ok(None),
            }
        }
        Ok(None)
    }

    fn bind_as(
        &mut self,
        layer: &str,
        keys: &[KeyChord],
        binding: Binding,
    ) -> Result<(), WireError> {
        check_length(keys)?;
        let (layer, keys) = match self.binding_place(layer, keys, 0)? {
            Some((mounted, keys)) => (mounted, keys),
            None => (layer.to_owned(), keys.to_vec()),
        };
        let keys = keys.as_slice();
        let layer = self.layer_mut(&layer)?;
        let Some((last, init)) = keys.split_last() else {
            return Err(WireError::new(error_kind::BAD_KEY, "empty key sequence"));
        };
        let mut map = &mut layer.root;
        for chord in init {
            let entry = map
                .entry(*chord)
                .or_insert_with(|| Binding::Prefix(HashMap::new()));
            if !matches!(entry, Binding::Prefix(_)) {
                *entry = Binding::Prefix(HashMap::new());
            }
            let Binding::Prefix(next) = entry else {
                unreachable!("just made a prefix");
            };
            map = next;
        }
        map.insert(*last, binding);
        Ok(())
    }

    /// Make `layer` run `to` wherever a key would run `from` and the layer applies
    /// (`[remap from]`).
    pub(crate) fn remap(&mut self, layer: &str, from: &str, to: &str) -> Result<(), WireError> {
        self.layer_mut(layer)?
            .remaps
            .insert(Arc::from(from), Arc::from(to));
        Ok(())
    }

    /// Take `layer`'s remapping of `from` away. Returns whether there was one.
    pub(crate) fn unremap(&mut self, layer: &str, from: &str) -> Result<bool, WireError> {
        Ok(self.layer_mut(layer)?.remaps.remove(from).is_some())
    }

    /// What `layer` remaps `from` to exactly, if anything.
    pub(crate) fn remap_exact(&self, layer: &str, from: &str) -> Option<String> {
        self.layer(layer)
            .ok()?
            .remaps
            .get(from)
            .map(|c| c.to_string())
    }

    /// Every remapping of one layer, `(from, to)`, sorted.
    pub(crate) fn layer_remaps(&self, name: &str) -> Result<Vec<(String, String)>, WireError> {
        let mut out: Vec<(String, String)> = self
            .layer(name)?
            .remaps
            .iter()
            .map(|(from, to)| (from.to_string(), to.to_string()))
            .collect();
        out.sort();
        Ok(out)
    }

    /// The keys of one layer bound to layers (prefix keymaps), `(keys, layer)`, sorted.
    pub(crate) fn layer_keymaps(&self, name: &str) -> Result<Vec<(KeySeq, String)>, WireError> {
        let mut keymaps = Vec::new();
        collect(
            &self.layer(name)?.root,
            &mut Vec::new(),
            &mut Vec::new(),
            &mut keymaps,
        );
        keymaps.sort();
        Ok(keymaps)
    }

    /// What `command` is remapped to among the layers `rank` admits (chosen as
    /// [`Keymaps::lookup_ranked`] chooses a binding), and the layer that remaps it. Does not
    /// allocate.
    pub(crate) fn remap_ranked(
        &self,
        buffer: BufferId,
        command: &str,
        rank: impl Fn(&str, bool) -> Option<usize>,
    ) -> Option<(&Arc<str>, &str)> {
        self.pick_by(
            |_, layer| rank(&layer.name, layer.is_active(buffer)),
            |layer| layer.remaps.get(command),
        )
        .map(|(layer, to)| (to, layer.name.as_str()))
    }

    /// The layer named by the key `keys` end on, among the layers `rank` admits, when that
    /// key is bound to a layer that does not exist: a prefix keymap still to come (a
    /// package's, which loads when the key is typed).
    pub(crate) fn missing_keymap(
        &self,
        buffer: BufferId,
        keys: &[KeyChord],
        rank: impl Fn(&str, bool) -> Option<usize>,
    ) -> Option<&str> {
        match self.pick(keys, |_, layer| rank(&layer.name, layer.is_active(buffer))) {
            Some((_, Binding::Keymap(name))) if !self.has(name) => Some(name),
            _ => None,
        }
    }

    /// The layer a binding of `keys` in `layer` is made in: `layer`, or the layer a key of
    /// it the keys run through is bound to.
    pub(crate) fn place_of(&self, layer: &str, keys: &[KeyChord]) -> String {
        let layer = self.resolve(layer);
        match self.binding_place(&layer, keys, 0) {
            Ok(Some((mounted, _))) => mounted,
            _ => layer,
        }
    }

    /// Keep what `layer` holds now, unless it is kept already, so that
    /// [`Keymaps::revert_lisp`] can put it back. Called before the Lisp runtime changes it.
    pub(crate) fn keep_before_lisp(&mut self, layer: &str) -> Result<(), WireError> {
        let layer = self.resolve(layer);
        if self.before_lisp.contains_key(&layer) {
            return Ok(());
        }
        let found = self.layer(&layer)?;
        let content = LayerContent {
            root: found.root.clone(),
            labels: found.labels.clone(),
            remaps: found.remaps.clone(),
        };
        self.before_lisp.insert(layer, content);
        Ok(())
    }

    /// Put back the bindings and labels of every layer the Lisp runtime changed as they
    /// were before its first change. A layer removed since is left removed. Returns how
    /// many layers were put back.
    pub(crate) fn revert_lisp(&mut self) -> usize {
        let kept = std::mem::take(&mut self.before_lisp);
        let mut reverted = 0;
        for (name, content) in kept {
            if let Ok(layer) = self.layer_mut(&name) {
                layer.root = content.root;
                layer.labels = content.labels;
                layer.remaps = content.remaps;
                reverted += 1;
            }
        }
        reverted
    }

    /// The command `keys` runs in `layer` exactly, if it is bound to one.
    pub(crate) fn lookup_exact(&self, layer: &str, keys: &[KeyChord]) -> Option<String> {
        match self.walk(self.layer(layer).ok()?, keys)? {
            Binding::Command(command) => Some(command.to_string()),
            Binding::Prefix(_) | Binding::Keymap(_) | Binding::Under(..) => None,
        }
    }

    /// The layer `keys` are bound to in `layer` exactly, if they are a prefix keymap.
    pub(crate) fn keymap_exact(&self, layer: &str, keys: &[KeyChord]) -> Option<String> {
        match self.walk(self.layer(layer).ok()?, keys)? {
            Binding::Keymap(name) => Some(name.to_string()),
            Binding::Command(_) | Binding::Prefix(_) | Binding::Under(..) => None,
        }
    }

    /// Remove the binding of exactly `keys` (to a command or a layer), in the layer under a
    /// prefix keymap the keys run through, as [`Keymaps::bind`] binds there. Returns whether
    /// there was one.
    pub(crate) fn unbind(&mut self, layer: &str, keys: &[KeyChord]) -> Result<bool, WireError> {
        self.layer(layer)?;
        check_length(keys)?;
        let layer = self.resolve(layer);
        let (layer, keys) = match self.binding_place(&layer, keys, 0)? {
            Some((mounted, keys)) => (mounted, keys),
            None => (layer, keys.to_vec()),
        };

        Ok(remove(&mut self.layer_mut(&layer)?.root, &keys))
    }

    /// What `layer` says about `keys`: nothing, a command, or "prefix of longer bindings"
    /// (a prefix, or a key bound to a layer). The keys after a key bound to a layer are
    /// looked up in that layer. Does not allocate.
    fn walk<'a>(&'a self, layer: &'a Layer, keys: &[KeyChord]) -> Option<&'a Binding> {
        self.walk_in(&layer.root, keys, 0)
    }

    fn walk_in<'a>(
        &'a self,
        root: &'a HashMap<KeyChord, Binding>,
        keys: &[KeyChord],
        depth: usize,
    ) -> Option<&'a Binding> {
        let (first, mut rest) = keys.split_first()?;
        let mut at = root.get(first)?;
        while let Some((chord, more)) = rest.split_first() {
            match at {
                Binding::Prefix(map) => at = map.get(chord)?,
                Binding::Command(_) => return None,
                Binding::Keymap(_) | Binding::Under(..) => {
                    return self.walk_in(self.below(at, depth)?, rest, depth + 1);
                }
            }
            rest = more;
        }
        Some(at)
    }

    /// The bindings under a prefix: a prefix's own, or those of the layer a key is bound
    /// to. `None` for a command, a layer that does not exist, or a chain of layers too deep.
    fn below<'a>(
        &'a self,
        binding: &'a Binding,
        depth: usize,
    ) -> Option<&'a HashMap<KeyChord, Binding>> {
        match binding {
            Binding::Prefix(map) => Some(map),
            Binding::Command(_) => None,
            Binding::Keymap(name) if depth < MOUNT_DEPTH => self.root_of(name),
            Binding::Under(name, under) if depth < MOUNT_DEPTH => {
                let mut map = self.root_of(name)?;
                for chord in under.iter() {
                    let next = map.get(chord)?;
                    map = self.below(next, depth + 1)?;
                }
                Some(map)
            }
            Binding::Keymap(_) | Binding::Under(..) => None,
        }
    }

    /// The bindings of the layer `name` names, by its own name or another (decision 0125).
    fn root_of(&self, name: &str) -> Option<&HashMap<KeyChord, Binding>> {
        match self.layers.iter().find(|l| *l.name == *name) {
            Some(l) => Some(&l.root),
            None if !self.aliases.is_empty() => {
                let name = self.resolve(name);
                self.layers.iter().find(|l| l.name == name).map(|l| &l.root)
            }
            None => None,
        }
    }

    /// The name `layer` gives the prefix `keys`, looking through keys bound to layers: a
    /// prefix of the layer under `C-c SPC` is named as the leader layer names it.
    fn label_in<'a>(&'a self, layer: &'a Layer, keys: &[KeyChord]) -> Option<&'a str> {
        if let Some(label) = layer.labels.get(keys) {
            return Some(label);
        }
        self.label_through(&layer.root, keys, 0)
    }

    fn label_through<'a>(
        &'a self,
        root: &'a HashMap<KeyChord, Binding>,
        keys: &[KeyChord],
        depth: usize,
    ) -> Option<&'a str> {
        if depth >= MOUNT_DEPTH {
            return None;
        }
        let mut map = root;
        for (i, chord) in keys.iter().enumerate() {
            let rest = &keys[i + 1..];
            if rest.is_empty() {
                return None;
            }
            let (name, inner): (&Arc<str>, Vec<KeyChord>) = match map.get(chord)? {
                Binding::Prefix(inner) => {
                    map = inner;
                    continue;
                }
                Binding::Command(_) => return None,
                Binding::Keymap(name) => (name, rest.to_vec()),
                Binding::Under(name, under) => (name, under.iter().chain(rest).copied().collect()),
            };
            let resolved = self.resolve(name);
            let target = self.layers.iter().find(|l| l.name == resolved)?;
            if let Some(label) = target.labels.get(inner.as_slice()) {
                return Some(label);
            }
            return self.label_through(&target.root, &inner, depth + 1);
        }
        None
    }

    /// Resolve `keys` in `buffer` among the layers enabled there. Does not allocate.
    #[cfg(test)]
    pub(crate) fn lookup(&self, buffer: BufferId, keys: &[KeyChord]) -> Lookup<'_> {
        self.lookup_with(buffer, keys, |_, active| active)
    }

    /// Like [`Keymaps::lookup`], but `consult` decides which layers take part. It is given each
    /// layer's name and whether the layer is active in `buffer`.
    pub(crate) fn lookup_with(
        &self,
        buffer: BufferId,
        keys: &[KeyChord],
        consult: impl Fn(&str, bool) -> bool,
    ) -> Lookup<'_> {
        self.lookup_ranked(buffer, keys, |name, active| {
            consult(name, active).then_some(ENABLED_DEPTH)
        })
    }

    /// Resolve `keys` among the layers `rank` admits. `rank` is given each layer's name and
    /// whether the layer is enabled in `buffer`, and answers `None` to leave the layer out
    /// or how far from the focused node the node is that brings the layer
    /// ([`ENABLED_DEPTH`] for a layer that is simply enabled). The highest precedence that
    /// says anything about the keys wins; within one precedence the layer of the innermost
    /// node does, then the newest layer. Does not allocate.
    pub(crate) fn lookup_ranked(
        &self,
        buffer: BufferId,
        keys: &[KeyChord],
        rank: impl Fn(&str, bool) -> Option<usize>,
    ) -> Lookup<'_> {
        match self.pick(keys, |_, layer| rank(&layer.name, layer.is_active(buffer))) {
            Some((layer, Binding::Command(command))) => {
                match self.remap_ranked(buffer, command, &rank) {
                    Some((to, by)) => Lookup::Command {
                        command: to,
                        layer: &layer.name,
                        remapped_from: Some((command, by)),
                    },
                    None => Lookup::Command {
                        command,
                        layer: &layer.name,
                        remapped_from: None,
                    },
                }
            }
            Some((_, Binding::Prefix(_) | Binding::Keymap(_) | Binding::Under(..))) => {
                Lookup::Prefix
            }
            None => Lookup::Unbound,
        }
    }

    /// The layer whose answer for `keys` takes effect, and that answer. `depth` is given
    /// each layer's place in `self.layers` and the layer, and answers as `rank` does for
    /// [`Keymaps::lookup_ranked`]. This is the one place precedence and shadowing are
    /// decided: lookup and the listing of next keys both come here. Does not allocate.
    fn pick(
        &self,
        keys: &[KeyChord],
        depth: impl Fn(usize, &Layer) -> Option<usize>,
    ) -> Option<(&Layer, &Binding)> {
        self.pick_by(depth, |layer| self.walk(layer, keys))
    }

    /// [`Keymaps::pick`] for any answer a layer gives: `find` is what a layer says, if
    /// anything (a binding, a remapping). Does not allocate.
    fn pick_by<'a, T>(
        &'a self,
        depth: impl Fn(usize, &Layer) -> Option<usize>,
        find: impl Fn(&'a Layer) -> Option<T>,
    ) -> Option<(&'a Layer, T)> {
        let mut best: Option<(usize, &Layer, T)> = None;
        for (index, layer) in self.layers.iter().enumerate() {
            if best
                .as_ref()
                .is_some_and(|(_, found, _)| found.precedence != layer.precedence)
            {
                break;
            }
            // The binding first: most layers bind nothing for the keys, and a lookup there
            // is cheaper than the layer's rank (its mode's depth among derived modes).
            let Some(found) = find(layer) else {
                continue;
            };
            let Some(depth) = depth(index, layer) else {
                continue;
            };
            if best.as_ref().is_some_and(|(best, _, _)| *best <= depth) {
                continue;
            }
            best = Some((depth, layer, found));
        }
        best.map(|(_, layer, found)| (layer, found))
    }

    /// The keys that can follow `keys` (the keys that can start a sequence, for no keys)
    /// among the layers `rank` admits, each resolved as [`Keymaps::lookup_ranked`] would
    /// resolve `keys` followed by it. Sorted by chord. `skip` is a chord that cannot follow
    /// another key: it is left out wherever it is not the first key of a sequence, here and
    /// when counting what is below a prefix.
    pub(crate) fn next_keys(
        &self,
        buffer: BufferId,
        keys: &[KeyChord],
        skip: Option<KeyChord>,
        rank: impl Fn(&str, bool) -> Option<usize>,
    ) -> Vec<NextKey<'_>> {
        let ranks: Vec<Option<usize>> = self
            .layers
            .iter()
            .map(|layer| rank(&layer.name, layer.is_active(buffer)))
            .collect();
        let mut seq = keys.to_vec();
        self.next_keys_ranked(&mut seq, skip, &ranks)
    }

    fn next_keys_ranked(
        &self,
        seq: &mut Vec<KeyChord>,
        skip: Option<KeyChord>,
        ranks: &[Option<usize>],
    ) -> Vec<NextKey<'_>> {
        let admitted = || {
            self.layers
                .iter()
                .zip(ranks)
                .filter(|(_, rank)| rank.is_some())
                .map(|(layer, _)| layer)
        };
        let mut chords: Vec<KeyChord> = Vec::new();
        for layer in admitted() {
            if seq.is_empty() {
                chords.extend(layer.root.keys());
            } else if let Some(map) = self.walk(layer, seq).and_then(|b| self.below(b, 0)) {
                chords.extend(map.keys());
            }
        }
        if !seq.is_empty() {
            chords.retain(|chord| Some(*chord) != skip);
        }
        chords.sort_unstable();
        chords.dedup();
        let mut found = Vec::with_capacity(chords.len());
        for chord in chords {
            seq.push(chord);
            if let Some((layer, binding)) = self.pick(seq, |index, _| ranks[index]) {
                let target = match binding {
                    Binding::Command(command) => NextTarget::Command(command),
                    Binding::Prefix(_) | Binding::Keymap(_) | Binding::Under(..) => {
                        NextTarget::Prefix {
                            label: admitted().find_map(|layer| self.label_in(layer, seq)),
                            below: self
                                .next_keys_ranked(seq, skip, ranks)
                                .iter()
                                .map(|next| match next.target {
                                    NextTarget::Command(_) => 1,
                                    NextTarget::Prefix { below, .. } => below,
                                })
                                .sum(),
                        }
                    }
                };
                found.push(NextKey {
                    chord,
                    layer: &layer.name,
                    target,
                });
            }
            seq.pop();
        }
        found
    }

    /// The name of the prefix `keys` among the layers `rank` admits: that of the first
    /// layer, in the order lookup prefers them, that names it.
    pub(crate) fn label_among(
        &self,
        buffer: BufferId,
        keys: &[KeyChord],
        rank: impl Fn(&str, bool) -> Option<usize>,
    ) -> Option<&str> {
        self.layers
            .iter()
            .filter(|layer| rank(&layer.name, layer.is_active(buffer)).is_some())
            .find_map(|layer| self.label_in(layer, keys))
    }

    /// Name the prefix `keys` of `layer`, or take its name away with `None`. The prefix
    /// need not be bound yet.
    pub(crate) fn set_label(
        &mut self,
        layer: &str,
        keys: &[KeyChord],
        label: Option<&str>,
    ) -> Result<(), WireError> {
        self.layer(layer)?;
        check_length(keys)?;
        // A prefix through a key bound to a layer is named in that layer, as it is bound.
        let (layer, keys) = match self.binding_place(&self.resolve(layer), keys, 0)? {
            Some((mounted, keys)) => (mounted, keys),
            None => (layer.to_owned(), keys.to_vec()),
        };
        let layer = self.layer_mut(&layer)?;
        match label {
            Some(label) => layer.labels.insert(keys, clean_label(label)),
            None => layer.labels.remove(&keys),
        };
        Ok(())
    }

    /// The name `layer` gives the prefix `keys`, through keys bound to layers.
    pub(crate) fn label(&self, layer: &str, keys: &[KeyChord]) -> Result<Option<&str>, WireError> {
        Ok(self.label_in(self.layer(layer)?, keys))
    }

    /// What every layer that `rank` admits says about `keys`, in the order lookup prefers
    /// them. The first entry wins; the rest are shadowed.
    pub(crate) fn bindings(
        &self,
        buffer: BufferId,
        keys: &[KeyChord],
        rank: impl Fn(&str, bool) -> Option<usize>,
    ) -> Vec<KeyBinding> {
        let mut found: Vec<(usize, KeyBinding)> = self
            .layers
            .iter()
            .filter_map(|layer| {
                let depth = rank(&layer.name, layer.is_active(buffer))?;
                let target = match self.walk(layer, keys)? {
                    Binding::Command(command) => BindingTarget::Command(command.to_string()),
                    Binding::Prefix(_) | Binding::Keymap(_) | Binding::Under(..) => {
                        BindingTarget::Prefix
                    }
                };
                Some((
                    depth,
                    KeyBinding {
                        layer: layer.name.clone(),
                        precedence: layer.precedence,
                        target,
                    },
                ))
            })
            .collect();
        // Stable: layers of one precedence and depth stay newest first.
        found.sort_by_key(|(depth, binding)| (std::cmp::Reverse(binding.precedence), *depth));
        found.into_iter().map(|(_, binding)| binding).collect()
    }

    /// Layers in precedence order, highest first.
    pub(crate) fn infos(&self) -> Vec<LayerInfo> {
        self.layers
            .iter()
            .map(|l| LayerInfo {
                name: l.name.clone(),
                precedence: l.precedence,
                everywhere: l.everywhere,
                buffers: l.buffers.clone(),
            })
            .collect()
    }

    /// Every binding of one layer to a command, sorted by key sequence. Keys bound to
    /// layers are listed by [`Keymaps::layer_keymaps`].
    pub(crate) fn layer_bindings(&self, name: &str) -> Result<Vec<(KeySeq, String)>, WireError> {
        let mut out = Vec::new();
        collect(
            &self.layer(name)?.root,
            &mut Vec::new(),
            &mut out,
            &mut Vec::new(),
        );
        out.sort();
        Ok(out)
    }

    /// Every `(layer, key sequence)` bound to `command`, in layer precedence order: a
    /// layer's own bindings, those through the layers its keys are bound to (`C-c p f`,
    /// where `C-c p` is bound to a layer that binds `f`), then the keys of commands a layer
    /// remaps to `command`, as Emacs's `where-is-internal` lists them.
    pub(crate) fn where_is(&self, command: &str) -> Vec<(String, KeySeq)> {
        let mut out = self.where_is_direct(command);
        let remapped: Vec<&Arc<str>> = self
            .layers
            .iter()
            .flat_map(|l| l.remaps.iter())
            .filter(|(from, to)| &***to == command && &***from != command)
            .map(|(from, _)| from)
            .collect();
        for from in remapped {
            for found in self.where_is_direct(from) {
                if !out.contains(&found) {
                    out.push(found);
                }
            }
        }
        out
    }

    /// [`Keymaps::where_is`] without remappings.
    fn where_is_direct(&self, command: &str) -> Vec<(String, KeySeq)> {
        let mut out = Vec::new();
        for layer in &self.layers {
            let mut found = Vec::new();
            self.collect_through(&layer.root, &mut Vec::new(), &mut found, 0);
            found.sort();
            out.extend(
                found
                    .into_iter()
                    .filter(|(_, bound)| bound == command)
                    .map(|(seq, _)| (layer.name.clone(), seq)),
            );
        }
        out
    }

    /// The commands bound below `map`, following keys bound to layers.
    fn collect_through(
        &self,
        map: &HashMap<KeyChord, Binding>,
        prefix: &mut Vec<KeyChord>,
        out: &mut Vec<(KeySeq, String)>,
        depth: usize,
    ) {
        for (chord, binding) in map {
            prefix.push(*chord);
            match binding {
                Binding::Command(command) => {
                    let seq = KeySeq::new(prefix.clone()).expect("non-empty");
                    out.push((seq, command.to_string()));
                }
                Binding::Prefix(inner) => self.collect_through(inner, prefix, out, depth),
                // Another key for the leader map (`C-c SPC`) is not listed again for each of
                // its keys: the leader's own are (decision 0142).
                Binding::Under(..) => {}
                Binding::Keymap(_) => {
                    if let Some(inner) = self.below(binding, depth) {
                        self.collect_through(inner, prefix, out, depth + 1);
                    }
                }
            }
            prefix.pop();
        }
    }
}

#[cfg(test)]
mod model_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn enabled(_: &str, active: bool) -> Option<usize> {
        active.then_some(ENABLED_DEPTH)
    }

    fn chords(text: &str) -> Vec<KeyChord> {
        text.parse::<KeySeq>().unwrap().chords().to_vec()
    }

    fn maps() -> Keymaps {
        let mut maps = Keymaps::default();
        maps.define("global", GLOBAL_PRECEDENCE);
        maps.set_everywhere("global", true).unwrap();
        maps
    }

    fn found(maps: &Keymaps, buffer: BufferId, keys: &str) -> Option<(String, String)> {
        match maps.lookup(buffer, &chords(keys)) {
            Lookup::Command { command, layer, .. } => Some((command.to_string(), layer.to_owned())),
            Lookup::Prefix => Some(("<prefix>".into(), String::new())),
            Lookup::Unbound => None,
        }
    }

    fn cmd(name: &str, layer: &str) -> Option<(String, String)> {
        Some((name.into(), layer.into()))
    }

    fn prefix() -> Option<(String, String)> {
        Some(("<prefix>".into(), String::new()))
    }

    // spec: input/keymaps#R19
    #[test]
    fn sequences_resolve_through_the_trie() {
        let mut maps = maps();
        maps.bind("global", &chords("C-x C-s"), "save").unwrap();
        maps.bind("global", &chords("C-x 4 f"), "find-other")
            .unwrap();
        maps.bind("global", &chords("C-f"), "forward-char").unwrap();
        assert_eq!(found(&maps, 1, "C-f"), cmd("forward-char", "global"));
        assert_eq!(found(&maps, 1, "C-x"), prefix());
        assert_eq!(found(&maps, 1, "C-x 4"), prefix());
        assert_eq!(found(&maps, 1, "C-x 4 f"), cmd("find-other", "global"));
        assert_eq!(found(&maps, 1, "C-x 5"), None);
        assert_eq!(found(&maps, 1, "C-f a"), None);
        assert_eq!(found(&maps, 1, "a"), None);
    }

    // spec: input/keymaps#R19
    #[test]
    fn the_newest_binding_wins_within_a_layer() {
        let mut maps = maps();
        maps.bind("global", &chords("C-c"), "old").unwrap();
        maps.bind("global", &chords("C-c u"), "upcase").unwrap();
        assert_eq!(found(&maps, 1, "C-c"), prefix());
        assert_eq!(found(&maps, 1, "C-c u"), cmd("upcase", "global"));
        maps.bind("global", &chords("C-c"), "new").unwrap();
        assert_eq!(found(&maps, 1, "C-c"), cmd("new", "global"));
        assert_eq!(found(&maps, 1, "C-c u"), None);
        maps.bind("global", &chords("C-c"), "newer").unwrap();
        assert_eq!(found(&maps, 1, "C-c"), cmd("newer", "global"));
    }

    // spec: input/keymaps#R26, input/keymaps#R27
    #[test]
    fn higher_layers_shadow_lower_ones() {
        let mut maps = maps();
        maps.define("mode", 50);
        maps.set_in_buffer("mode", 2, true).unwrap();
        maps.bind("global", &chords("C-f"), "forward-char").unwrap();
        maps.bind("mode", &chords("C-f"), "mode-forward").unwrap();
        assert_eq!(found(&maps, 1, "C-f"), cmd("forward-char", "global"));
        assert_eq!(found(&maps, 2, "C-f"), cmd("mode-forward", "mode"));
        assert!(maps.is_active("mode", 2) && !maps.is_active("mode", 1));

        let all = maps.bindings(2, &chords("C-f"), enabled);
        assert_eq!(
            all,
            [
                KeyBinding {
                    layer: "mode".into(),
                    precedence: 50,
                    target: BindingTarget::Command("mode-forward".into()),
                },
                KeyBinding {
                    layer: "global".into(),
                    precedence: 0,
                    target: BindingTarget::Command("forward-char".into()),
                },
            ]
        );
        assert_eq!(maps.bindings(1, &chords("C-f"), enabled).len(), 1);

        maps.set_in_buffer("mode", 2, false).unwrap();
        assert_eq!(found(&maps, 2, "C-f"), cmd("forward-char", "global"));
        maps.set_everywhere("mode", true).unwrap();
        assert_eq!(found(&maps, 1, "C-f"), cmd("mode-forward", "mode"));
    }

    // spec: input/keymaps#R26, input/keymaps#R27
    #[test]
    fn prefixes_and_commands_shadow_across_layers() {
        let mut maps = maps();
        maps.define("mode", 50);
        maps.set_everywhere("mode", true).unwrap();

        // A command above shadows a prefix below.
        maps.bind("global", &chords("C-c u"), "upcase").unwrap();
        maps.bind("mode", &chords("C-c"), "mode-c").unwrap();
        assert_eq!(found(&maps, 1, "C-c"), cmd("mode-c", "mode"));

        // A prefix above shadows a command below, and prefixes merge: sequences only the
        // lower layer knows are still reachable.
        maps.bind("mode", &chords("C-x m"), "mode-x-m").unwrap();
        maps.bind("global", &chords("C-x"), "global-x").unwrap();
        assert_eq!(found(&maps, 1, "C-x"), prefix());
        maps.bind("global", &chords("C-x g"), "global-x-g").unwrap();
        assert_eq!(found(&maps, 1, "C-x m"), cmd("mode-x-m", "mode"));
        assert_eq!(found(&maps, 1, "C-x g"), cmd("global-x-g", "global"));
        assert_eq!(
            maps.bindings(1, &chords("C-x"), enabled)
                .into_iter()
                .map(|b| b.target)
                .collect::<Vec<_>>(),
            [BindingTarget::Prefix, BindingTarget::Prefix]
        );
    }

    // spec: input/keymaps#R11, input/keymaps#R12, input/keymaps#R14
    #[test]
    fn precedence_is_explicit_and_ties_go_to_the_newer_layer() {
        let mut maps = maps();
        maps.define("a", 10);
        maps.define("b", 10);
        maps.define("low", -5);
        for layer in ["a", "b", "low"] {
            maps.set_everywhere(layer, true).unwrap();
            maps.bind(layer, &chords("x"), layer).unwrap();
        }
        assert_eq!(found(&maps, 1, "x"), cmd("b", "b"));
        assert_eq!(
            maps.infos()
                .iter()
                .map(|l| l.name.as_str())
                .collect::<Vec<_>>(),
            ["b", "a", "global", "low"]
        );
        // Redefining changes precedence and keeps bindings.
        maps.define("low", 99);
        assert_eq!(found(&maps, 1, "x"), cmd("low", "low"));
        assert!(maps.has("low") && !maps.has("nope"));
    }

    // spec: input/keymaps#R22
    #[test]
    fn unbind_prunes_empty_prefixes() {
        let mut maps = maps();
        maps.bind("global", &chords("C-x 4 f"), "f").unwrap();
        maps.bind("global", &chords("C-x b"), "b").unwrap();
        assert!(!maps.unbind("global", &chords("C-x 4")).unwrap());
        assert!(maps.unbind("global", &chords("C-x 4 f")).unwrap());
        assert_eq!(found(&maps, 1, "C-x 4"), None);
        assert_eq!(found(&maps, 1, "C-x"), prefix());
        assert!(maps.unbind("global", &chords("C-x b")).unwrap());
        assert_eq!(found(&maps, 1, "C-x"), None);
        assert!(!maps.unbind("global", &chords("C-x b")).unwrap());
    }

    // spec: input/keymaps#R20, input/keymaps#R23
    #[test]
    fn a_key_bound_to_a_layer_reaches_its_bindings() {
        let mut maps = maps();
        // A prefix map: enabled nowhere, reached only through the key bound to it.
        maps.define("my-prefix-map", 0);
        maps.bind("my-prefix-map", &chords("f"), "find").unwrap();
        maps.bind("my-prefix-map", &chords("x y"), "deep").unwrap();
        maps.bind_keymap("global", &chords("C-c p"), "my-prefix-map")
            .unwrap();
        assert_eq!(found(&maps, 1, "f"), None);
        assert_eq!(found(&maps, 1, "C-c p"), prefix());
        assert_eq!(found(&maps, 1, "C-c p f"), cmd("find", "global"));
        assert_eq!(found(&maps, 1, "C-c p x"), prefix());
        assert_eq!(found(&maps, 1, "C-c p x y"), cmd("deep", "global"));
        assert_eq!(found(&maps, 1, "C-c p g"), None);
        // Binding through the key binds in the layer, as keymap-set does in Emacs.
        maps.bind("global", &chords("C-c p g"), "grep").unwrap();
        assert_eq!(
            maps.lookup_exact("my-prefix-map", &chords("g")).as_deref(),
            Some("grep")
        );
        assert!(maps.unbind("global", &chords("C-c p g")).unwrap());
        assert_eq!(maps.lookup_exact("my-prefix-map", &chords("g")), None);
        // where-is follows the key, and the layer's own key is listed too.
        assert_eq!(
            maps.where_is("find")
                .iter()
                .map(|(l, k)| (l.as_str(), k.to_string()))
                .collect::<Vec<_>>(),
            [
                ("my-prefix-map", "f".to_owned()),
                ("global", "C-c p f".to_owned())
            ]
        );
        assert_eq!(
            maps.layer_keymaps("global").unwrap(),
            [(chords_seq("C-c p"), "my-prefix-map".to_owned())]
        );
        // Unbinding the key takes the whole map away from it.
        assert!(maps.unbind("global", &chords("C-c p")).unwrap());
        assert_eq!(found(&maps, 1, "C-c p f"), None);
    }

    // spec: input/keymaps#R20, input/keymaps#R23
    #[test]
    fn a_key_bound_below_a_prefix_of_a_layer_reaches_what_is_under_it() {
        let mut maps = maps();
        maps.define("leader", 300);
        maps.bind("leader", &chords("SPC f f"), "find").unwrap();
        maps.set_label("leader", &chords("SPC f"), Some("File"))
            .unwrap();
        maps.bind_under("global", &chords("C-c SPC"), "leader", &chords("SPC"))
            .unwrap();
        assert_eq!(found(&maps, 1, "C-c SPC"), prefix());
        assert_eq!(found(&maps, 1, "C-c SPC f f"), cmd("find", "global"));
        // Its labels are the layer's, and binding through it binds there, under the prefix.
        assert_eq!(
            maps.label_among(1, &chords("C-c SPC f"), enabled),
            Some("File")
        );
        maps.bind("global", &chords("C-c SPC g"), "grep").unwrap();
        assert_eq!(
            maps.lookup_exact("leader", &chords("SPC g")).as_deref(),
            Some("grep")
        );
        assert_eq!(maps.place_of("global", &chords("C-c SPC x")), "leader");
        // where-is names the layer's own keys, not each again under the other key.
        assert_eq!(
            maps.where_is("find")
                .iter()
                .map(|(l, k)| (l.as_str(), k.to_string()))
                .collect::<Vec<_>>(),
            [("leader", "SPC f f".to_owned())]
        );
        assert_eq!(
            maps.unbind_mounts("global", "leader"),
            [chords_seq("C-c SPC")]
        );
        assert_eq!(found(&maps, 1, "C-c SPC f f"), None);
        assert_eq!(found(&maps, 1, "C-c"), None, "the empty prefix went too");
    }

    // spec: input/keymaps#R20, input/keymaps#R23
    #[test]
    fn a_key_bound_to_a_missing_layer_is_an_empty_prefix_until_it_comes() {
        let mut maps = maps();
        maps.bind_keymap("global", &chords("C-c p"), "later-map")
            .unwrap();
        assert_eq!(found(&maps, 1, "C-c p"), prefix());
        assert_eq!(found(&maps, 1, "C-c p f"), None);
        assert_eq!(
            maps.missing_keymap(1, &chords("C-c p"), enabled),
            Some("later-map")
        );
        maps.define("later-map", 0);
        maps.bind("later-map", &chords("f"), "find").unwrap();
        assert_eq!(maps.missing_keymap(1, &chords("C-c p"), enabled), None);
        assert_eq!(found(&maps, 1, "C-c p f"), cmd("find", "global"));
        // A layer bound under its own key ends after a few rounds instead of looping.
        maps.bind_keymap("later-map", &chords("r"), "later-map")
            .unwrap();
        assert_eq!(found(&maps, 1, "C-c p r r f"), cmd("find", "global"));
        let deep = format!("C-c p{} f", " r".repeat(20));
        assert_eq!(found(&maps, 1, &deep), None);
    }

    // spec: input/keymaps#R79
    #[test]
    fn binding_through_a_layer_that_reaches_itself_fails_past_depth_8() {
        let mut maps = maps();
        maps.define("loop", 0);
        maps.bind_keymap("global", &chords("C-c l"), "loop")
            .unwrap();
        maps.bind_keymap("loop", &chords("r"), "loop").unwrap();
        // Seven rounds through `loop` are made there.
        maps.bind("global", &chords("C-c l r r r r r r f"), "find")
            .unwrap();
        assert_eq!(
            maps.lookup_exact("loop", &chords("f")).as_deref(),
            Some("find")
        );
        // More is refused, and nothing is bound in the layer the walk had reached.
        let deep = format!("C-c l{} g", " r".repeat(20));
        let error = maps.bind("global", &chords(&deep), "grep").unwrap_err();
        assert_eq!(error.kind, error_kind::BAD_KEY);
        assert_eq!(error.message, "a keymap reaches itself");
        assert_eq!(maps.lookup_exact("loop", &chords("g")), None);
        assert!(maps.unbind("global", &chords(&deep)).is_err());
        assert!(maps.set_label("global", &chords(&deep), Some("x")).is_err());
    }

    // spec: input/keymaps#R77
    #[test]
    fn a_key_sequence_has_at_most_64_keys() {
        let mut maps = maps();
        let long: Vec<KeyChord> = std::iter::repeat_n(KeyChord::char('a'), 65).collect();
        let error = maps.bind("global", &long, "x").unwrap_err();
        assert_eq!(error.kind, error_kind::BAD_KEY);
        assert_eq!(error.message, "a key sequence has at most 64 keys");
        assert!(maps.unbind("global", &long).is_err());
        assert!(maps.set_label("global", &long, Some("x")).is_err());
        maps.bind("global", &long[..64], "x").unwrap();
        let text = vec!["a"; 65].join(" ");
        let parsed = text.parse::<KeySeq>().unwrap_err();
        assert!(parsed.to_string().contains("at most 64 keys"), "{parsed}");
    }

    // spec: input/keymaps#R80
    #[test]
    fn a_label_is_cut_to_200_characters_and_loses_control_and_bidi_characters() {
        let mut maps = maps();
        maps.bind("global", &chords("C-c f f"), "find").unwrap();
        let label = format!("Fi\u{202E}le\u{7}\n{}", "x".repeat(300));
        maps.set_label("global", &chords("C-c f"), Some(&label))
            .unwrap();
        let stored = maps.label("global", &chords("C-c f")).unwrap().unwrap();
        assert!(stored.starts_with("Filex"), "{stored:?}");
        assert_eq!(stored.chars().count(), 200);
        // A joiner in an emoji is kept.
        maps.set_label("global", &chords("C-c f"), Some("👩\u{200D}💻"))
            .unwrap();
        assert_eq!(
            maps.label("global", &chords("C-c f")).unwrap(),
            Some("👩\u{200D}💻")
        );
    }

    // spec: input/keymaps#R6, input/keymaps#R24
    #[test]
    fn remapping_runs_another_command_where_the_layer_applies() {
        let mut maps = maps();
        maps.define("mode", 50);
        maps.set_in_buffer("mode", 2, true).unwrap();
        maps.bind("global", &chords("C-k"), "kill-line").unwrap();
        maps.bind("global", &chords("C-x k"), "kill-line").unwrap();
        maps.remap("mode", "kill-line", "my-kill").unwrap();
        assert_eq!(found(&maps, 1, "C-k"), cmd("kill-line", "global"));
        assert_eq!(found(&maps, 2, "C-k"), cmd("my-kill", "global"));
        match maps.lookup(2, &chords("C-x k")) {
            Lookup::Command {
                command,
                remapped_from,
                ..
            } => {
                assert_eq!(&**command, "my-kill");
                let (from, by) = remapped_from.expect("remapped");
                assert_eq!((&**from, by), ("kill-line", "mode"));
            }
            _ => panic!("not a command"),
        }
        // Once: a remapping of the target does not apply again.
        maps.remap("global", "my-kill", "other").unwrap();
        assert_eq!(found(&maps, 2, "C-k"), cmd("my-kill", "global"));
        // A higher layer's remapping wins.
        maps.define("top", 60);
        maps.set_everywhere("top", true).unwrap();
        maps.remap("top", "kill-line", "top-kill").unwrap();
        assert_eq!(found(&maps, 2, "C-k"), cmd("top-kill", "global"));
        assert!(maps.unremap("top", "kill-line").unwrap());
        assert_eq!(found(&maps, 2, "C-k"), cmd("my-kill", "global"));
        assert_eq!(
            maps.remap_exact("mode", "kill-line").as_deref(),
            Some("my-kill")
        );
        assert_eq!(
            maps.layer_remaps("mode").unwrap(),
            [("kill-line".to_owned(), "my-kill".to_owned())]
        );
        // where-is of the target lists the keys that reach it.
        assert_eq!(
            maps.where_is("my-kill")
                .iter()
                .map(|(l, k)| (l.as_str(), k.to_string()))
                .collect::<Vec<_>>(),
            [("global", "C-k".to_owned()), ("global", "C-x k".to_owned())]
        );
        // Kept before the Lisp's first change and put back.
        maps.keep_before_lisp("mode").unwrap();
        maps.remap("mode", "kill-line", "lisp-kill").unwrap();
        maps.revert_lisp();
        assert_eq!(
            maps.remap_exact("mode", "kill-line").as_deref(),
            Some("my-kill")
        );
    }

    fn chords_seq(text: &str) -> KeySeq {
        text.parse().unwrap()
    }

    // spec: input/keymaps#R11, input/keymaps#R12, input/keymaps#R14
    #[test]
    fn unknown_layers_are_errors() {
        let mut maps = maps();
        for err in [
            maps.bind("nope", &chords("a"), "x").unwrap_err(),
            maps.unbind("nope", &chords("a")).unwrap_err(),
            maps.set_everywhere("nope", true).unwrap_err(),
            maps.set_in_buffer("nope", 1, true).unwrap_err(),
            maps.layer_bindings("nope").unwrap_err(),
        ] {
            assert_eq!(err.kind, error_kind::UNKNOWN_LAYER);
        }
        assert!(!maps.is_active("nope", 1));
    }

    // spec: input/keymaps#R54, input/keymaps#R55
    #[test]
    fn bindings_can_be_listed() {
        let mut maps = maps();
        maps.define("mode", 50);
        maps.bind("global", &chords("C-x C-s"), "save").unwrap();
        maps.bind("global", &chords("C-f"), "forward-char").unwrap();
        maps.bind("mode", &chords("<right>"), "forward-char")
            .unwrap();
        let listed = maps.layer_bindings("global").unwrap();
        assert_eq!(
            listed
                .iter()
                .map(|(k, c)| (k.to_string(), c.as_str()))
                .collect::<Vec<_>>(),
            [
                ("C-f".to_owned(), "forward-char"),
                ("C-x C-s".to_owned(), "save")
            ]
        );
        assert_eq!(
            maps.where_is("forward-char")
                .iter()
                .map(|(l, k)| (l.as_str(), k.to_string()))
                .collect::<Vec<_>>(),
            [("mode", "<right>".to_owned()), ("global", "C-f".to_owned())]
        );
    }
}
