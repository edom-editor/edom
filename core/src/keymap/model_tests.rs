//! The keymaps against a model of what they mean (decision 0153): random binds, unbinds,
//! remaps and layers turned on and off, after each of which every key sequence resolves as
//! the model says in every buffer.
//!
//! The model: each layer is a set of key sequences each bound to a command, none a prefix
//! of another (binding through a command makes it a prefix; binding a command over a
//! prefix drops what was below). A sequence is a command in a layer when it is bound
//! there, a prefix when it is a proper prefix of a sequence bound there. The layers are
//! consulted by precedence, the newer first on a tie, among those active in the buffer;
//! the first that says anything about the keys answers. The command found is remapped by
//! the first active layer that remaps it.

use std::collections::{BTreeMap, BTreeSet};

use proptest::prelude::*;

use super::*;

/// Layers by name, with their precedence, in the order they are defined.
const LAYERS: [(&str, i32); 4] = [("global", 0), ("a", 10), ("b", 10), ("low", -5)];
const CHORDS: [&str; 3] = ["a", "b", "C-c"];
const COMMANDS: [&str; 4] = ["c0", "c1", "c2", "c3"];
const BUFFERS: [BufferId; 2] = [1, 2];

#[derive(Debug, Clone)]
enum Act {
    Bind(usize, Vec<usize>, usize),
    Unbind(usize, Vec<usize>),
    Remap(usize, usize, usize),
    Unremap(usize, usize),
    Everywhere(usize, bool),
    InBuffer(usize, BufferId, bool),
}

#[derive(Default)]
struct ModelLayer {
    bindings: BTreeMap<Vec<usize>, usize>,
    remaps: BTreeMap<usize, usize>,
    everywhere: bool,
    buffers: BTreeSet<BufferId>,
}

#[derive(Debug, PartialEq, Eq)]
enum Found {
    /// The command that runs, and the layer that binds the keys.
    Command(String, String),
    Prefix,
    Unbound,
}

struct Model {
    layers: Vec<ModelLayer>,
}

impl Model {
    fn new() -> Model {
        let mut layers: Vec<ModelLayer> = LAYERS.iter().map(|_| ModelLayer::default()).collect();
        layers[0].everywhere = true;
        Model { layers }
    }

    /// The layers in the order they are consulted: precedence, then the newer.
    fn order() -> Vec<usize> {
        let mut order: Vec<usize> = (0..LAYERS.len()).collect();
        order.sort_by_key(|i| std::cmp::Reverse((LAYERS[*i].1, *i)));
        order
    }

    fn active(&self, layer: usize, buffer: BufferId) -> bool {
        let l = &self.layers[layer];
        l.everywhere || l.buffers.contains(&buffer)
    }

    fn apply(&mut self, act: &Act) -> Option<bool> {
        match act {
            Act::Bind(l, keys, c) => {
                let layer = &mut self.layers[*l];
                // What the new binding conflicts with goes: commands on its path, and what
                // was below it.
                layer
                    .bindings
                    .retain(|k, _| !(keys.starts_with(k) || k.starts_with(keys)));
                layer.bindings.insert(keys.clone(), *c);
                None
            }
            Act::Unbind(l, keys) => Some(self.layers[*l].bindings.remove(keys).is_some()),
            Act::Remap(l, from, to) => {
                self.layers[*l].remaps.insert(*from, *to);
                None
            }
            Act::Unremap(l, from) => Some(self.layers[*l].remaps.remove(from).is_some()),
            Act::Everywhere(l, on) => {
                self.layers[*l].everywhere = *on;
                None
            }
            Act::InBuffer(l, b, on) => {
                let buffers = &mut self.layers[*l].buffers;
                if *on {
                    buffers.insert(*b);
                } else {
                    buffers.remove(b);
                }
                None
            }
        }
    }

    fn lookup(&self, buffer: BufferId, keys: &[usize]) -> Found {
        for l in Model::order() {
            if !self.active(l, buffer) {
                continue;
            }
            let layer = &self.layers[l];
            if let Some(command) = layer.bindings.get(keys) {
                let remapped = Model::order()
                    .into_iter()
                    .filter(|r| self.active(*r, buffer))
                    .find_map(|r| self.layers[r].remaps.get(command))
                    .unwrap_or(command);
                return Found::Command(COMMANDS[*remapped].to_owned(), LAYERS[l].0.to_owned());
            }
            if layer
                .bindings
                .keys()
                .any(|k| k.len() > keys.len() && k.starts_with(keys))
            {
                return Found::Prefix;
            }
        }
        Found::Unbound
    }
}

fn chords_of(keys: &[usize]) -> Vec<KeyChord> {
    keys.iter()
        .map(|k| CHORDS[*k].parse::<KeySeq>().unwrap().chords()[0])
        .collect()
}

fn apply(maps: &mut Keymaps, act: &Act) -> Option<bool> {
    let name = |l: &usize| LAYERS[*l].0;
    match act {
        Act::Bind(l, keys, c) => {
            maps.bind(name(l), &chords_of(keys), COMMANDS[*c]).unwrap();
            None
        }
        Act::Unbind(l, keys) => Some(maps.unbind(name(l), &chords_of(keys)).unwrap()),
        Act::Remap(l, from, to) => {
            maps.remap(name(l), COMMANDS[*from], COMMANDS[*to]).unwrap();
            None
        }
        Act::Unremap(l, from) => Some(maps.unremap(name(l), COMMANDS[*from]).unwrap()),
        Act::Everywhere(l, on) => {
            maps.set_everywhere(name(l), *on).unwrap();
            None
        }
        Act::InBuffer(l, b, on) => {
            maps.set_in_buffer(name(l), *b, *on).unwrap();
            None
        }
    }
}

fn found(maps: &Keymaps, buffer: BufferId, keys: &[usize]) -> Found {
    match maps.lookup(buffer, &chords_of(keys)) {
        Lookup::Command { command, layer, .. } => {
            Found::Command(command.to_string(), layer.to_owned())
        }
        Lookup::Prefix => Found::Prefix,
        Lookup::Unbound => Found::Unbound,
    }
}

/// Every key sequence of one to three chords.
fn every_sequence() -> Vec<Vec<usize>> {
    let mut all: Vec<Vec<usize>> = Vec::new();
    let mut last: Vec<Vec<usize>> = vec![Vec::new()];
    for _ in 0..3 {
        let next: Vec<Vec<usize>> = last
            .iter()
            .flat_map(|s| {
                (0..CHORDS.len()).map(move |c| {
                    let mut s = s.clone();
                    s.push(c);
                    s
                })
            })
            .collect();
        all.extend(next.iter().cloned());
        last = next;
    }
    all
}

fn act() -> impl Strategy<Value = Act> {
    let layer = 0..LAYERS.len();
    let keys = proptest::collection::vec(0..CHORDS.len(), 1..=3);
    let command = 0..COMMANDS.len();
    prop_oneof![
        4 => (layer.clone(), keys.clone(), command.clone()).prop_map(|(l, k, c)| Act::Bind(l, k, c)),
        2 => (layer.clone(), keys).prop_map(|(l, k)| Act::Unbind(l, k)),
        1 => (layer.clone(), command.clone(), command.clone()).prop_map(|(l, f, t)| Act::Remap(l, f, t)),
        1 => (layer.clone(), command).prop_map(|(l, f)| Act::Unremap(l, f)),
        1 => (layer.clone(), any::<bool>()).prop_map(|(l, on)| Act::Everywhere(l, on)),
        1 => (layer, prop::sample::select(BUFFERS.to_vec()), any::<bool>())
            .prop_map(|(l, b, on)| Act::InBuffer(l, b, on)),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 256, ..ProptestConfig::default() })]

    // spec: input/keymaps#R26, input/keymaps#R27
    #[test]
    fn keymaps_resolve_every_sequence_as_the_model_does(acts in proptest::collection::vec(act(), 1..40)) {
        let mut maps = Keymaps::default();
        for (name, precedence) in LAYERS {
            maps.define(name, precedence);
        }
        maps.set_everywhere("global", true).unwrap();
        let mut model = Model::new();
        let sequences = every_sequence();
        for (step, act) in acts.iter().enumerate() {
            let said = apply(&mut maps, act);
            let want = model.apply(act);
            prop_assert_eq!(said, want, "step {} {:?}: what it returned", step, act);
            for buffer in BUFFERS {
                for keys in &sequences {
                    prop_assert_eq!(
                        found(&maps, buffer, keys),
                        model.lookup(buffer, keys),
                        "after step {} {:?}, buffer {}, keys {:?}",
                        step,
                        act,
                        buffer,
                        keys
                    );
                }
            }
        }
    }
}
