//! Transient menus: a panel of keys and what they do, with arguments toggled in it, in the
//! manner of Emacs's transient (magit's and majutsu's menus; docs/design/decisions/vc.md, VC-0007).
//!
//! A [`Menu`] is data: arguments (switches such as `-a --all`, and options such as
//! `=s --strategy=` that read a value) and groups of suffixes, each a key and the name of
//! a command. [`Editor::define_transient`] makes a command that opens it. An open menu is a
//! read-only buffer shown in a window split below the one it was opened from; while it is
//! current, keys are looked up in its own layer only ([`TRANSIENT_LAYER`]), as transient's
//! keymap shadows everything else. An argument's key toggles it (an option asks for its
//! value) and the panel is written again. A suffix's key closes the menu, goes back to the
//! buffer it was opened from and runs the suffix's command there; the command reads the
//! arguments with [`Editor::transient_args`]. A suffix may be another menu, which then
//! opens in its place. `q`, `ESC` and `C-g` close the menu.

use std::collections::HashMap;
use std::sync::Arc;

use edom_protocol::{Effect, KeyChord, KeySeq, Value, WireError};

use crate::command::Command;
use crate::editor::Editor;
use crate::here;
use crate::keymap::Lookup;
use crate::minibuffer::{AfterPrompt, Candidate, Prompt};
use crate::window::{Direction, WindowId};
use crate::BufferId;

/// The face of a menu argument's key (transient's `transient-key`).
pub const KEY_FACE: &str = "transient-key";
/// The face of an argument that is on (`transient-value`).
pub const VALUE_FACE: &str = "transient-value";

/// The layer that holds the keys of the open menu; it is consulted alone while the menu's
/// buffer is current.
pub const TRANSIENT_LAYER: &str = "transient";
/// The command every argument key runs.
pub const TRANSIENT_ARGUMENT: &str = "transient-argument";
/// The command that closes the menu.
pub const TRANSIENT_QUIT: &str = "transient-quit";

/// What an argument is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArgKind {
    /// On or off: the flag is passed as it is.
    Switch,
    /// A flag with a value read when it is turned on (`--strategy=` and `ort` make
    /// `--strategy=ort`); `choices` complete it.
    Option { choices: Vec<String> },
}

/// An argument of a menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Arg {
    /// The keys, as typed: `-a`, `=s`, `-ke`.
    pub key: String,
    pub desc: String,
    /// `--all`, or for an option the part before its value: `--strategy=`, `-n`.
    pub flag: String,
    pub kind: ArgKind,
}

impl Arg {
    pub fn switch(key: &str, desc: &str, flag: &str) -> Arg {
        Arg {
            key: key.to_owned(),
            desc: desc.to_owned(),
            flag: flag.to_owned(),
            kind: ArgKind::Switch,
        }
    }

    pub fn option(key: &str, desc: &str, flag: &str, choices: &[&str]) -> Arg {
        Arg {
            key: key.to_owned(),
            desc: desc.to_owned(),
            flag: flag.to_owned(),
            kind: ArgKind::Option {
                choices: choices.iter().map(|c| (*c).to_owned()).collect(),
            },
        }
    }

    /// Whether `value`, an argument as passed, is this one.
    fn matches(&self, value: &str) -> bool {
        match self.kind {
            ArgKind::Switch => value == self.flag,
            ArgKind::Option { .. } => value.starts_with(&self.flag),
        }
    }
}

/// When a group is shown: a menu shows different suffixes while a rebase is in progress.
pub type Condition = Arc<dyn Fn(&Editor, BufferId) -> bool + Send + Sync>;

/// A key of a menu that runs a command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suffix {
    pub key: String,
    pub desc: String,
    pub command: String,
}

#[derive(Clone)]
pub struct Group {
    pub title: String,
    pub suffixes: Vec<Suffix>,
    /// Shown, and its keys bound, only when this says so of the buffer the menu is for.
    pub when: Option<Condition>,
}

impl Group {
    pub fn new(title: &str, suffixes: &[(&str, &str, &str)]) -> Group {
        Group {
            title: title.to_owned(),
            suffixes: suffixes
                .iter()
                .map(|(key, desc, command)| Suffix {
                    key: (*key).to_owned(),
                    desc: (*desc).to_owned(),
                    command: (*command).to_owned(),
                })
                .collect(),
            when: None,
        }
    }

    pub fn when(
        mut self,
        condition: impl Fn(&Editor, BufferId) -> bool + Send + Sync + 'static,
    ) -> Group {
        self.when = Some(Arc::new(condition));
        self
    }
}

/// A menu.
#[derive(Clone)]
pub struct Menu {
    /// The command that opens it, and its buffer's name.
    pub name: String,
    pub args: Vec<Arg>,
    /// The arguments on when it opens (as passed: `--autostash`).
    pub defaults: Vec<String>,
    pub groups: Vec<Group>,
}

impl Menu {
    pub fn new(name: &str) -> Menu {
        Menu {
            name: name.to_owned(),
            args: Vec::new(),
            defaults: Vec::new(),
            groups: Vec::new(),
        }
    }

    pub fn args(mut self, args: Vec<Arg>) -> Menu {
        self.args = args;
        self
    }

    pub fn defaults(mut self, defaults: &[&str]) -> Menu {
        self.defaults = defaults.iter().map(|d| (*d).to_owned()).collect();
        self
    }

    pub fn group(mut self, group: Group) -> Menu {
        self.groups.push(group);
        self
    }
}

/// The open menu.
struct Active {
    menu: Arc<Menu>,
    /// The buffer it was opened from, where its suffixes run.
    origin: BufferId,
    /// Its own buffer.
    buffer: BufferId,
    /// The window split off to show it, and the window it was split from.
    window: Option<(WindowId, WindowId)>,
    /// The arguments that are on, as passed.
    values: Vec<String>,
}

#[derive(Default)]
pub(crate) struct TransientState {
    menus: HashMap<String, Arc<Menu>>,
    active: Option<Active>,
    /// The keys of the sequence that ran the last command while a menu had the keyboard:
    /// which argument `transient-argument` is for.
    keys: Vec<KeyChord>,
    /// The arguments of the menu a suffix is running from.
    args: Option<(String, Vec<String>)>,
}

/// `-ke` as keys: one chord per character.
fn arg_keys(key: &str) -> Option<KeySeq> {
    let spaced: Vec<String> = key.chars().map(String::from).collect();
    spaced.join(" ").parse().ok()
}

impl Editor {
    /// Make `menu` known without a command of its own: one that opens it with
    /// [`Editor::transient_open`] and values of its own.
    pub fn register_transient(&mut self, menu: Menu) {
        self.transient
            .menus
            .insert(menu.name.clone(), Arc::new(menu));
    }

    /// Make `menu` known and define the command named after it, which opens it for the
    /// current buffer. `doc` is the command's docstring.
    pub fn define_transient(
        &mut self,
        menu: Menu,
        doc: &str,
        source: crate::SourceLoc,
        bindings: &[(&str, &str)],
    ) {
        let name = menu.name.clone();
        self.transient.menus.insert(name.clone(), Arc::new(menu));
        let open = name.clone();
        self.define_command(
            Command::new(&name, Effect::Local, doc, source)
                .keys(bindings)
                .run(move |ed, inv| ed.transient_open(&open, inv.buffer, None)),
        );
    }

    /// Open the menu `name` for `origin`, with `values` on (the menu's defaults when
    /// `None`).
    pub fn transient_open(
        &mut self,
        name: &str,
        origin: BufferId,
        values: Option<Vec<String>>,
    ) -> Result<(), WireError> {
        let menu = self
            .transient
            .menus
            .get(name)
            .cloned()
            .ok_or_else(|| WireError::new("no-menu", format!("No menu {name}")))?;
        self.transient_close();
        let values = values.unwrap_or_else(|| menu.defaults.clone());
        let buffer = self.create_text_node(self.workspace, &format!("*{name}*"), "")?;
        self.set_buffer_read_only(buffer, true)?;
        // Below the window it is for, as transient shows its menus; in that window itself
        // when there is no room for another.
        let from = self.selected_window();
        let window = match self.split_window(from, Direction::Down, Some(0.6)) {
            Ok(new) => {
                self.select_window(new)?;
                Some((new, from))
            }
            Err(_) => None,
        };
        self.switch_to_buffer(buffer)?;
        self.transient.active = Some(Active {
            menu,
            origin,
            buffer,
            window,
            values,
        });
        self.transient_bind();
        self.transient_render();
        Ok(())
    }

    /// Close the open menu, if there is one, and make the buffer it was for current.
    pub(crate) fn transient_close(&mut self) {
        let Some(active) = self.transient.active.take() else {
            return;
        };
        if let Some((window, from)) = active.window {
            let _ = self.select_window(from);
            let _ = self.delete_window(window);
        }
        if self.buffer(active.origin).is_some() && self.current_buffer() != active.origin {
            let _ = self.switch_to_buffer(active.origin);
        }
        let _ = self.remove_buffer(active.buffer);
        self.keymaps.remove_layer(TRANSIENT_LAYER);
    }

    /// Whether a menu is open and has the keyboard.
    pub(crate) fn transient_has_keys(&self, buffer: BufferId) -> bool {
        self.transient
            .active
            .as_ref()
            .is_some_and(|a| a.buffer == buffer && buffer == self.current_buffer())
            && self.minibuffer().is_none()
    }

    /// Keymap lookup while a menu has the keyboard: its layer only.
    pub(crate) fn transient_lookup(&self, buffer: BufferId, keys: &[KeyChord]) -> Lookup<'_> {
        self.keymaps.lookup_ranked(buffer, keys, |layer, _| {
            (layer == TRANSIENT_LAYER).then_some(0)
        })
    }

    /// Remember the keys of a sequence that is about to run a command in a menu.
    pub(crate) fn transient_note_keys(&mut self, keys: &[KeyChord]) {
        if self.transient_has_keys(self.current_buffer()) {
            self.transient.keys = keys.to_vec();
        }
    }

    /// The name of the open menu, if one has the keyboard.
    pub fn transient_menu(&self) -> Option<&str> {
        self.transient
            .active
            .as_ref()
            .filter(|a| a.buffer == self.current_buffer())
            .map(|a| a.menu.name.as_str())
    }

    /// The arguments that are on in the open menu.
    pub fn transient_values(&self) -> Vec<String> {
        self.transient
            .active
            .as_ref()
            .map(|a| a.values.clone())
            .unwrap_or_default()
    }

    /// Called before command `name` runs: when it is a suffix of the open menu and the
    /// menu has the keyboard, the menu closes, its arguments are kept for the command and
    /// the buffer the menu was for becomes current.
    pub(crate) fn transient_before_command(&mut self, name: &str) {
        let Some(active) = &self.transient.active else {
            return;
        };
        if active.buffer != self.current_buffer() || name == TRANSIENT_ARGUMENT {
            return;
        }
        let is_suffix = active
            .menu
            .groups
            .iter()
            .flat_map(|g| &g.suffixes)
            .any(|s| s.command == name);
        if !is_suffix {
            return;
        }
        let menu = active.menu.name.clone();
        let values = active.values.clone();
        self.transient_close();
        self.transient.args = Some((menu, values));
    }

    /// Called after the outermost command has run.
    pub(crate) fn transient_after_command(&mut self) {
        self.transient.args = None;
    }

    /// The arguments the running command was given by the menu `menu`: those on in it when
    /// one of its keys ran the command, else what it starts with.
    pub fn transient_args(&self, menu: &str) -> Vec<String> {
        match &self.transient.args {
            Some((name, values)) if name == menu => values.clone(),
            _ => self
                .transient
                .menus
                .get(menu)
                .map(|m| m.defaults.clone())
                .unwrap_or_default(),
        }
    }

    /// The arguments the running command was given by the menu `menu` when one of its keys
    /// ran it, and `None` when it was run otherwise (`M-x`, another key): a command that
    /// keeps its arguments elsewhere (magit's diff arguments, per repository) uses those
    /// then.
    pub fn transient_suffix_args(&self, menu: &str) -> Option<Vec<String>> {
        match &self.transient.args {
            Some((name, values)) if name == menu => Some(values.clone()),
            _ => None,
        }
    }

    /// Bind the keys of the open menu in [`TRANSIENT_LAYER`].
    fn transient_bind(&mut self) {
        let Some(active) = &self.transient.active else {
            return;
        };
        let menu = active.menu.clone();
        let origin = active.origin;
        self.keymaps.remove_layer(TRANSIENT_LAYER);
        self.keymaps
            .define(TRANSIENT_LAYER, crate::focus::NODE_PRECEDENCE + 50);
        let bind = |ed: &mut Editor, keys: &KeySeq, command: &str| {
            let _ = ed.keymaps.bind(TRANSIENT_LAYER, keys.chords(), command);
        };
        for arg in &menu.args {
            if let Some(keys) = arg_keys(&arg.key) {
                bind(self, &keys, TRANSIENT_ARGUMENT);
            }
        }
        for group in &menu.groups {
            if group.when.as_ref().is_some_and(|when| !when(self, origin)) {
                continue;
            }
            for suffix in &group.suffixes {
                if let Ok(keys) = suffix.key.parse::<KeySeq>() {
                    bind(self, &keys, &suffix.command);
                }
            }
        }
        for key in ["q", "ESC", "C-g"] {
            let keys: KeySeq = key.parse().expect("valid key");
            if matches!(
                self.keymaps
                    .lookup_ranked(origin, keys.chords(), |l, _| (l == TRANSIENT_LAYER)
                        .then_some(0)),
                Lookup::Unbound
            ) {
                bind(self, &keys, TRANSIENT_QUIT);
            }
        }
    }

    /// Write the menu's buffer: its arguments, on ones highlighted, then its groups.
    fn transient_render(&mut self) {
        use crate::section::{face, Line};
        let Some(active) = &self.transient.active else {
            return;
        };
        let mut lines: Vec<Line> = Vec::new();
        if !active.menu.args.is_empty() {
            lines.push(Line::of("Arguments", Some(face::HEADING)));
            for arg in &active.menu.args {
                let value = active.values.iter().find(|v| arg.matches(v));
                let mut line = Line::of(" ", None);
                line.push(format!("{:<3}", arg.key), Some(KEY_FACE));
                line.push(format!(" {} ", arg.desc), None);
                let shown = match (value, &arg.kind) {
                    (Some(v), _) => v.clone(),
                    (None, ArgKind::Switch) => arg.flag.clone(),
                    (None, ArgKind::Option { .. }) => arg.flag.clone(),
                };
                line.push(
                    format!("({shown})"),
                    Some(if value.is_some() {
                        VALUE_FACE
                    } else {
                        face::DIM
                    }),
                );
                lines.push(line);
            }
            lines.push(Line::new());
        }
        for group in &active.menu.groups {
            if group
                .when
                .as_ref()
                .is_some_and(|when| !when(self, active.origin))
            {
                continue;
            }
            lines.push(Line::of(group.title.clone(), Some(face::HEADING)));
            for suffix in &group.suffixes {
                let mut line = Line::of(" ", None);
                line.push(format!("{:<3}", suffix.key), Some(KEY_FACE));
                line.push(format!(" {}", suffix.desc), None);
                lines.push(line);
            }
        }
        let buffer = active.buffer;
        let mut text = String::new();
        let mut faces = Vec::new();
        let mut at = 0;
        for line in &lines {
            for (start, end, face) in &line.faces {
                faces.push((at + start, at + end, *face));
            }
            text.push_str(&line.text);
            text.push('\n');
            at += line.text.chars().count() + 1;
        }
        text.pop();
        let Some(leaf) = self.tree.buffer_mut(buffer) else {
            return;
        };
        let point = leaf.point();
        leaf.replace_all(&text);
        for (start, end, face) in faces {
            leaf.set_prop_raw(start, end, "face", &Value::Str(face.to_owned()));
        }
        leaf.set_point(point.min(leaf.len_chars()));
        self.tree.note_text(buffer);
    }

    /// `transient-argument`: toggle the argument whose keys were typed.
    fn transient_toggle(&mut self) -> Result<(), WireError> {
        let keys: String = self.transient.keys.iter().map(|c| c.to_string()).collect();
        let Some(active) = &mut self.transient.active else {
            return Ok(());
        };
        let Some(arg) = active.menu.args.iter().find(|a| a.key == keys).cloned() else {
            return Err(WireError::new(
                "no-argument",
                format!("{keys} is no argument"),
            ));
        };
        if let Some(index) = active.values.iter().position(|v| arg.matches(v)) {
            active.values.remove(index);
            self.transient_render();
            return Ok(());
        }
        match &arg.kind {
            ArgKind::Switch => {
                active.values.push(arg.flag.clone());
                self.transient_render();
                Ok(())
            }
            ArgKind::Option { choices } => {
                let flag = arg.flag.clone();
                let prompt = Prompt::call(format!("{}: ", arg.desc), move |ed, value| {
                    let value = value.trim();
                    if let Some(active) = &mut ed.transient.active {
                        if !value.is_empty() {
                            active.values.push(format!("{flag}{value}"));
                        }
                    }
                    ed.transient_render();
                    Ok(AfterPrompt::Done)
                })
                .candidates(choices.iter().cloned().map(Candidate::new).collect())
                .keep_order();
                self.prompt(prompt)
            }
        }
    }
}

pub(crate) fn install(ed: &mut Editor) {
    ed.define_command(
        Command::new(
            TRANSIENT_ARGUMENT,
            Effect::Local,
            "Turn the argument whose keys were typed on or off in the open menu; an option asks \
             for its value.",
            here!(),
        )
        .run(|ed, _| ed.transient_toggle()),
    );
    ed.define_command(
        Command::new(
            TRANSIENT_QUIT,
            Effect::Local,
            "Close the open menu without doing anything.",
            here!(),
        )
        .run(|ed, _| {
            ed.transient_close();
            Ok(())
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argument_keys_are_one_chord_per_character() {
        assert_eq!(arg_keys("-ke").unwrap().chords().len(), 3);
        assert_eq!(arg_keys("=s").unwrap().to_string(), "= s");
    }

    #[test]
    fn options_match_their_values() {
        let option = Arg::option("=r", "Remote", "--remote=", &[]);
        assert!(option.matches("--remote=x") && !option.matches("--all"));
    }
}
