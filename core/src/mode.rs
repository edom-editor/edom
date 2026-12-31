//! Minor modes (decision 0057): one primitive, [`Mode`], for the core's modes, the packages'
//! and those the control Lisp defines with `define-minor-mode`.
//!
//! Defining a mode ([`Editor::define_mode`]) makes:
//!
//! - **the command `NAME`**, which toggles it as Emacs's minor modes do: without an argument
//!   it flips the mode; a positive prefix argument (or argument: `#t`, a positive number,
//!   `"on"`) turns it on, zero or a negative one (`#f`, `"off"`) off;
//! - **`global-NAME`** for a buffer's mode that has a globalized form (in every buffer of
//!   text, and in those made while it is on);
//! - **a setting `NAME`** (and `global-NAME`): a boolean, the buffer's own for a buffer's
//!   mode, so `setopt`, `setq-local`, describe-variable and `list-settings` see it. Setting
//!   it turns the mode on or off; reading it says whether it is on;
//! - **a hook `NAME-hook`**, run after the mode was turned on or off, with the buffer and
//!   whether it is on now (Lisp's `add-hook`; natively [`event::ModeChange`]), and then
//!   `NAME-on-hook` or `NAME-off-hook`, with the buffer (decision 0123);
//! - **its keymap**, if it has a layer `L`: `L` on wherever the mode is, above the major
//!   modes' layers as Emacs's `minor-mode-map-alist` is above the local map
//!   ([`MINOR_MODE_PRECEDENCE`]), and `L/normal`, `L/visual`, `L/insert`, `L/operator` and
//!   `L/emacs`, each on only in that input state, the evil states' above the major modes'
//!   ([`MINOR_MODE_STATE_PRECEDENCE`]) (decision 0124). `NAME-map` is another name of `L`
//!   (decision 0125);
//! - **an entry of `describe-mode`**, with its lighter and the first line of its doc.
//!
//! Where a mode's state lives is its own business: a feature that keeps it (fill keeps
//! `auto-fill-mode` per buffer, and the session saves it) hands the mode its getter and
//! setter; a mode without one (any mode Lisp defines) is kept here. A mode a package defines
//! goes when the package is disabled; one the Lisp defines goes with the runtime at
//! `reload-init`, and is set aside while its package is disabled.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// The longest lighter a Lisp mode shows, in characters.
const LIGHTER_LIMIT: usize = 24;

/// The most minor modes, and the most major modes, Lisp may define
/// (spec/input/settings-hooks-modes.md#R66).
pub const LISP_MODES_MAX: usize = 1000;

use edom_protocol::{BufferId, Effect, SourceLoc, Value, WireError};

use crate::command::Command;
use crate::command::Invocation;
use crate::editor::Editor;
use crate::lisp_settings::intern;
use crate::minibuffer::BAD_INPUT;
use crate::package::{event, EventInfo, SettingKind, SettingSpec};
use crate::settings::CoreSetting;

/// The precedence of a minor mode's layer (decision 0124): above the buffers' layers and
/// the major modes' ([`crate::keymap::BUFFER_PRECEDENCE`]), as Emacs's
/// `minor-mode-map-alist` is above the local map, and below `override-global-map` and
/// evil's states.
pub const MINOR_MODE_PRECEDENCE: i32 = crate::keymap::BUFFER_PRECEDENCE + 20;

/// The precedence of a minor mode's layers for evil's states (`jot-mode-map/normal`):
/// above the major modes' ([`crate::major_mode::MODE_STATE_PRECEDENCE`]), as evil's keymaps
/// of minor modes are above those of the major mode, and below evil's leader.
pub const MINOR_MODE_STATE_PRECEDENCE: i32 = crate::major_mode::MODE_STATE_PRECEDENCE + 10;

/// The layers a minor mode's layer `layer` brings, with their precedences: itself, and one
/// for each input state (`L/emacs` with `L`, the evil states' above evil's).
fn minor_layers(layer: &str) -> impl Iterator<Item = (String, i32)> + '_ {
    std::iter::once((layer.to_owned(), MINOR_MODE_PRECEDENCE)).chain(
        crate::focus::INPUT_STATES.iter().map(move |state| {
            let precedence = match *state {
                "emacs" => MINOR_MODE_PRECEDENCE,
                _ => MINOR_MODE_STATE_PRECEDENCE,
            };
            (format!("{layer}/{state}"), precedence)
        }),
    )
}

/// A buffer's mode kept by its feature: whether it is on in a buffer, and turn it on or off.
pub type BufferGet = Arc<dyn Fn(&Editor, BufferId) -> bool + Send + Sync>;
pub type BufferSet =
    Arc<dyn Fn(&mut Editor, BufferId, bool) -> Result<(), WireError> + Send + Sync>;
/// A global mode kept by its feature.
pub type GlobalGet = Arc<dyn Fn(&Editor) -> bool + Send + Sync>;
pub type GlobalSet = Arc<dyn Fn(&mut Editor, bool) -> Result<(), WireError> + Send + Sync>;
/// What a mode's command says when it turned the mode on or off in a buffer, in place of
/// "Auto-Fill mode enabled in current buffer".
pub type ModeMessage = Arc<dyn Fn(&Editor, BufferId, bool) -> String + Send + Sync>;

/// Where a mode's state lives.
#[derive(Clone)]
enum State {
    /// Kept here.
    Kept,
    /// A buffer's mode its feature keeps.
    Buffer(BufferGet, BufferSet),
    /// A global mode its feature keeps.
    Global(GlobalGet, GlobalSet),
}

/// The globalized form of a buffer's mode: `global-NAME`.
#[derive(Clone)]
struct Globalized {
    doc: &'static str,
    get: GlobalGet,
    set: GlobalSet,
}

/// A minor mode, to define with [`Editor::define_mode`].
#[derive(Clone)]
pub struct Mode {
    name: &'static str,
    doc: &'static str,
    source: SourceLoc,
    global: bool,
    state: State,
    globalized: Option<Globalized>,
    lighter: Option<&'static str>,
    layer: Option<&'static str>,
    effect: Effect,
    keys: Vec<(&'static str, &'static str)>,
    message: Option<ModeMessage>,
    /// The Lisp file that defined it, for a mode the Lisp defined.
    package: Option<String>,
    /// It has a Lisp body (decision 0123): turning it on or off runs `run-mode-body` as the
    /// rest of the command that did.
    body: bool,
}

impl Mode {
    /// A buffer's mode named `name` (`auto-fill-mode`), documented by `doc` (what turning it
    /// on does), kept by the core until [`Mode::buffer_state`] or [`Mode::global_state`]
    /// says otherwise.
    pub fn new(name: &'static str, doc: &'static str, source: SourceLoc) -> Mode {
        Mode {
            name,
            doc,
            source,
            global: false,
            state: State::Kept,
            globalized: None,
            lighter: None,
            layer: None,
            effect: Effect::Local,
            keys: Vec::new(),
            message: None,
            package: None,
            body: false,
        }
    }

    /// A global mode: on or off for every buffer at once (`which-key-mode`).
    pub fn global(mut self) -> Mode {
        self.global = true;
        self
    }

    /// The feature keeps whether the mode is on in each buffer.
    pub fn buffer_state(
        mut self,
        get: impl Fn(&Editor, BufferId) -> bool + Send + Sync + 'static,
        set: impl Fn(&mut Editor, BufferId, bool) -> Result<(), WireError> + Send + Sync + 'static,
    ) -> Mode {
        self.state = State::Buffer(Arc::new(get), Arc::new(set));
        self
    }

    /// The feature keeps whether the global mode is on. Makes the mode global.
    pub fn global_state(
        mut self,
        get: impl Fn(&Editor) -> bool + Send + Sync + 'static,
        set: impl Fn(&mut Editor, bool) -> Result<(), WireError> + Send + Sync + 'static,
    ) -> Mode {
        self.global = true;
        self.state = State::Global(Arc::new(get), Arc::new(set));
        self
    }

    /// `global-NAME` too: the mode in every buffer of text and in those made while it is
    /// on, as the feature says, documented by `doc`.
    pub fn globalized(
        mut self,
        doc: &'static str,
        get: impl Fn(&Editor) -> bool + Send + Sync + 'static,
        set: impl Fn(&mut Editor, bool) -> Result<(), WireError> + Send + Sync + 'static,
    ) -> Mode {
        self.globalized = Some(Globalized {
            doc,
            get: Arc::new(get),
            set: Arc::new(set),
        });
        self
    }

    /// What `describe-mode` and the mode line show while it is on (" Fill").
    pub fn lighter(mut self, lighter: &'static str) -> Mode {
        self.lighter = Some(lighter);
        self
    }

    /// A keymap layer that is on wherever the mode is (in the buffer, or everywhere for a
    /// global mode), with its layers for the input states (`L/normal`, ...). Those not
    /// defined yet are defined, above the major modes' layers (decision 0124); `NAME-map`
    /// is another name of it.
    pub fn layer(mut self, layer: &'static str) -> Mode {
        self.layer = Some(layer);
        self
    }

    /// The effect class of its command (local unless said).
    pub fn effect(mut self, effect: Effect) -> Mode {
        self.effect = effect;
        self
    }

    /// Keys bound to its command: `(layer, key)`.
    pub fn keys(mut self, keys: &[(&'static str, &'static str)]) -> Mode {
        self.keys = keys.to_vec();
        self
    }

    /// What its command says, in place of the usual "NAME mode enabled in current buffer".
    pub fn message(
        mut self,
        message: impl Fn(&Editor, BufferId, bool) -> String + Send + Sync + 'static,
    ) -> Mode {
        self.message = Some(Arc::new(message));
        self
    }

    pub fn name(&self) -> &'static str {
        self.name
    }
}

/// The setting that hides minor modes' lighters in the mode line (Emacs 30's option): `#t`
/// for all of them, or a list of modes' names.
pub const MODE_LINE_COLLAPSE_MINOR_MODES: &str = "mode-line-collapse-minor-modes";

/// Emacs's option of the mode line's scroll position (`All`, `Top`, `Bot`, `42%`), here
/// on or off.
pub const MODE_LINE_PERCENT_POSITION: &str = "mode-line-percent-position";

static COLLAPSE_KINDS: [SettingKind; 2] =
    [SettingKind::Bool, SettingKind::ListOf(&SettingKind::Str)];

/// Define `mode-line-collapse-minor-modes`.
pub(crate) fn install(ed: &mut Editor) {
    ed.define_core_setting(
        crate::settings::spec(
            MODE_LINE_COLLAPSE_MINOR_MODES,
            SettingKind::Or(&COLLAPSE_KINDS),
            Value::Bool(false),
            "Which minor modes the mode line does not name by their lighters (Emacs 30's \
             option): #f names every mode that is on and has a lighter (Rust Fill Shout), #t \
             none, and a list of modes' names those modes, as '(auto-fill-mode jinx-mode). One \
             \u{2026} stands for those not named.",
        ),
        None,
    );
    ed.define_core_setting(
        crate::settings::spec(
            MODE_LINE_PERCENT_POSITION,
            SettingKind::Bool,
            Value::Bool(true),
            "Whether the mode line shows where the window is in its buffer after the line and \
             column (Emacs's option): All when the whole buffer is in view, Top, Bot, or how \
             far down in percent. #f leaves it out.",
        ),
        None,
    );
}

/// A mode as `describe-mode` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModeInfo {
    pub name: &'static str,
    pub doc: &'static str,
    pub global: bool,
    pub lighter: Option<&'static str>,
    /// Whether `global-NAME` exists.
    pub globalized: bool,
    /// The package that defined it, if one did (a Lisp one by its source).
    pub package: Option<String>,
}

/// The modes, and the state of those kept here.
#[derive(Default)]
pub(crate) struct Modes {
    defs: BTreeMap<&'static str, Mode>,
    /// The package (native, by name) whose code defined each mode.
    owners: BTreeMap<&'static str, &'static str>,
    /// Global modes kept here that are on.
    on: BTreeSet<&'static str>,
    /// Buffers' modes kept here that are on, by buffer.
    on_in: BTreeSet<(&'static str, BufferId)>,
}

/// "Auto-Fill" for `auto-fill-mode`, as Emacs names a mode in its messages.
fn pretty(name: &str) -> String {
    let base = name.strip_suffix("-mode").unwrap_or(name);
    base.split('-')
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect(),
                None => String::new(),
            }
        })
        .collect::<Vec<String>>()
        .join("-")
}

/// A mode command's new state from its invocation: a prefix argument, or from Lisp
/// `(run-command "...-mode" 1)`: a positive number or `#t` turns it on, zero, a negative
/// number or `#f` off; none toggles, as Emacs's minor modes do.
pub(crate) fn mode_arg(inv: &Invocation, on: bool) -> Result<bool, WireError> {
    if let Some(n) = inv.prefix_arg {
        return Ok(n > 0);
    }
    match inv.args.first() {
        None => Ok(!on),
        Some(Value::Str(s)) if s == "toggle" => Ok(!on),
        Some(value) => yes_no(value).ok_or_else(|| {
            WireError::new(
                BAD_INPUT,
                format!("Give a number or #t or #f, not {value:?}"),
            )
        }),
    }
}

/// A value read as on or off.
pub(crate) fn yes_no(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(on) => Some(*on),
        Value::Int(n) => Some(*n > 0),
        Value::Str(text) => match text.trim() {
            "yes" | "on" | "t" => Some(true),
            "no" | "off" | "nil" => Some(false),
            _ => None,
        },
        Value::List(items) if items.is_empty() => Some(false),
        _ => None,
    }
}

const ARG_DOC: &str = "With a positive prefix argument (or argument) turn it on, with zero or a \
                       negative one off; without one, toggle it.";

impl Editor {
    /// Define `mode`: its command (and `global-NAME`), its setting, its hook and its entry
    /// of `describe-mode`. Defining a mode again replaces it. Refused when its name is a
    /// setting that is not a mode's.
    pub fn define_mode(&mut self, mode: Mode) -> Result<(), WireError> {
        let name = mode.name;
        if self.settings.core.get(name).is_some_and(|s| !s.mode) {
            return Err(WireError::new(
                BAD_INPUT,
                format!("{name} is a setting already, not a mode"),
            ));
        }
        if let Some(layer) = mode.layer {
            for (name, precedence) in minor_layers(layer) {
                if !self.has_layer(&name) {
                    self.define_layer(&name, precedence);
                }
            }
            // Emacs's name of the mode's keymap names it (decision 0125).
            self.alias_layer(&format!("{name}-map"), layer);
        }
        let doc = command_doc(mode.doc);
        self.define_command(
            Command::new(name, mode.effect, &doc, mode.source.clone())
                .keys(&mode.keys)
                .run(move |ed, inv| ed.run_mode_command(name, inv)),
        );
        if let Some(package) = &mode.package {
            if let Some(command) = self.commands.get_mut(name) {
                command.package = Some(package.clone());
            }
        }
        let spec = SettingSpec::new(name, SettingKind::Bool, Value::Bool(false), mode.doc);
        let spec = if mode.global { spec } else { spec.local() };
        self.settings.core.insert(
            name,
            CoreSetting {
                spec,
                apply: None,
                definer: None,
                mode: true,
            },
        );
        if let Some(globalized) = mode.globalized.clone() {
            let global_name = intern(&format!("global-{name}"));
            self.define_command(
                Command::new(
                    global_name,
                    mode.effect,
                    command_doc(globalized.doc),
                    mode.source.clone(),
                )
                .run(move |ed, inv| ed.run_mode_command(global_name, inv)),
            );
            self.settings.core.insert(
                global_name,
                CoreSetting {
                    spec: SettingSpec::new(
                        global_name,
                        SettingKind::Bool,
                        Value::Bool(false),
                        globalized.doc,
                    ),
                    apply: None,
                    definer: None,
                    mode: true,
                },
            );
        }
        if let Some(package) = self.packages.recording() {
            self.modes.owners.insert(name, package);
            self.packages.note_mode(name);
        }
        self.modes.defs.insert(name, mode);
        Ok(())
    }

    /// The mode named `name` (or its `global-` form), if there is one.
    fn mode_def(&self, name: &str) -> Option<(&Mode, bool)> {
        if let Some(mode) = self.modes.defs.get(name) {
            return Some((mode, false));
        }
        let base = name.strip_prefix("global-")?;
        self.modes
            .defs
            .get(base)
            .filter(|m| m.globalized.is_some())
            .map(|m| (m, true))
    }

    /// Whether mode `name` is on in `buffer` (a global mode, or `global-NAME`: at all).
    /// `None` when there is no such mode.
    pub fn mode_on(&self, name: &str, buffer: BufferId) -> Option<bool> {
        let (mode, globalized) = self.mode_def(name)?;
        if globalized {
            let get = mode.globalized.as_ref().expect("checked").get.clone();
            return Some(get(self));
        }
        Some(match &mode.state {
            State::Kept if mode.global => self.modes.on.contains(mode.name),
            State::Kept => self.modes.on_in.contains(&(mode.name, buffer)),
            State::Buffer(get, _) => get(self, buffer),
            State::Global(get, _) => get(self),
        })
    }

    /// Turn mode `name` on or off in `buffer` (a global mode, or `global-NAME`: everywhere),
    /// then run its hook. Turning on a mode that is on runs the hook again, as Emacs does.
    pub fn set_mode(&mut self, name: &str, buffer: BufferId, on: bool) -> Result<(), WireError> {
        let (mode, globalized) = self
            .mode_def(name)
            .ok_or_else(|| WireError::new(BAD_INPUT, format!("no mode {name}")))?;
        let (mode_name, state, global, layer) =
            (mode.name, mode.state.clone(), mode.global, mode.layer);
        if globalized {
            let set = mode.globalized.as_ref().expect("checked").set.clone();
            set(self, on)?;
        } else {
            match state {
                State::Kept if global => {
                    match on {
                        true => self.modes.on.insert(mode_name),
                        false => self.modes.on.remove(mode_name),
                    };
                }
                State::Kept => {
                    match on {
                        true => self.modes.on_in.insert((mode_name, buffer)),
                        false => self.modes.on_in.remove(&(mode_name, buffer)),
                    };
                }
                State::Buffer(_, set) => set(self, buffer, on)?,
                State::Global(_, set) => set(self, on)?,
            }
            if let Some(layer) = layer {
                for (layer, _) in minor_layers(layer) {
                    if !self.has_layer(&layer) {
                        continue;
                    }
                    match global {
                        true => self.set_layer_enabled(&layer, on)?,
                        false => self.set_layer_enabled_in(&layer, buffer, on)?,
                    }
                }
            }
        }
        // A Lisp body runs as the rest of the command that did this, before the hooks
        // (decision 0123), as a major mode's does.
        if !globalized && self.modes.defs.get(mode_name).is_some_and(|m| m.body) {
            self.mode_body_due(buffer, mode_name);
        }
        let hook_name = match globalized {
            true => intern(&format!("global-{mode_name}")),
            false => mode_name,
        };
        self.run_mode_hook(hook_name, buffer, on);
        Ok(())
    }

    /// Run `NAME-hook`: the packages that subscribed to [`event::ModeChange`], then the
    /// Lisp handlers of the mode's hook.
    fn run_mode_hook(&mut self, name: &'static str, buffer: BufferId, on: bool) {
        // A package's mode may make it keep a buffer's file in step itself (helia's sync,
        // `service::WatchesFile`): auto-revert's watcher looks at its list again.
        self.auto_revert_paths_changed();
        let args = vec![
            Value::Int(i64::try_from(buffer).unwrap_or(i64::MAX)),
            Value::Bool(on),
        ];
        self.run_hook::<event::ModeChange>(
            vec![
                Value::Str(name.to_owned()),
                args[0].clone(),
                args[1].clone(),
            ],
            |ed, f| f(ed, name, buffer, on),
        );
        self.queue_lisp_hook(&format!("{name}-hook"), args);
        // Then Emacs's NAME-on-hook or NAME-off-hook.
        let side = if on { "on" } else { "off" };
        self.queue_lisp_hook(
            &format!("{name}-{side}-hook"),
            vec![Value::Int(i64::try_from(buffer).unwrap_or(i64::MAX))],
        );
    }

    /// What a mode's command does: work out the new state, set it, say so.
    fn run_mode_command(&mut self, name: &'static str, inv: &Invocation) -> Result<(), WireError> {
        let now = self.mode_on(name, inv.buffer).unwrap_or(false);
        let on = mode_arg(inv, now)?;
        self.set_mode(name, inv.buffer, on)?;
        let Some((mode, globalized)) = self.mode_def(name) else {
            return Ok(());
        };
        let said = if let (Some(message), false) = (mode.message.clone(), globalized) {
            message(self, inv.buffer, on)
        } else {
            let state = if on { "enabled" } else { "disabled" };
            match (globalized, mode.global) {
                (true, _) => format!("Global {} mode {state}", pretty(mode.name)),
                (false, true) => format!("{} mode {state}", pretty(mode.name)),
                (false, false) => format!("{} mode {state} in current buffer", pretty(mode.name)),
            }
        };
        self.set_message(said);
        Ok(())
    }

    /// Every mode, by name, with `global-NAME` forms left out.
    pub fn modes(&self) -> Vec<ModeInfo> {
        self.modes
            .defs
            .values()
            .map(|m| ModeInfo {
                name: m.name,
                doc: m.doc,
                global: m.global,
                lighter: m.lighter,
                globalized: m.globalized.is_some(),
                package: m
                    .package
                    .clone()
                    .or_else(|| self.modes.owners.get(m.name).map(|p| (*p).to_owned())),
            })
            .collect()
    }

    /// Whether the mode line shows the scroll position (`mode-line-percent-position`).
    pub fn mode_line_percent_position(&self) -> bool {
        self.setting_bool(MODE_LINE_PERCENT_POSITION)
    }

    /// The modes on in `buffer`, global ones included.
    pub fn modes_on(&self, buffer: BufferId) -> Vec<ModeInfo> {
        self.modes()
            .into_iter()
            .filter(|m| self.mode_on(m.name, buffer) == Some(true))
            .collect()
    }

    /// The lighters the mode line shows for `buffer` (decision 0079): of each minor mode on
    /// in it that has one, its name and its lighter without the leading space (`Fill`), in
    /// the order of the modes' names; and whether any is hidden because
    /// `mode-line-collapse-minor-modes` names it (all of them for `#t`, Emacs 30's option),
    /// for which the mode line shows one `…`.
    pub fn mode_line_lighters(
        &self,
        buffer: BufferId,
    ) -> (Vec<(&'static str, &'static str)>, bool) {
        let collapse = self.setting_value(MODE_LINE_COLLAPSE_MINOR_MODES);
        let collapsed = |name: &str| match &collapse {
            Some(Value::Bool(all)) => *all,
            Some(Value::List(names)) => names
                .iter()
                .any(|n| matches!(n, Value::Str(n) if n == name)),
            _ => false,
        };
        let mut shown = Vec::new();
        let mut hidden = false;
        for (name, lighter) in self
            .modes
            .defs
            .values()
            .filter_map(|m| m.lighter.map(|l| (m.name, l.trim())))
            .filter(|(_, lighter)| !lighter.is_empty())
        {
            if self.mode_on(name, buffer) != Some(true) {
                continue;
            }
            match collapsed(name) {
                true => hidden = true,
                false => shown.push((name, lighter)),
            }
        }
        (shown, hidden)
    }

    /// Each mode's hook, and its `global-` form's, as events Lisp can name.
    pub(crate) fn mode_hook_infos(&self) -> Vec<EventInfo> {
        let mut names: Vec<&'static str> = Vec::new();
        for m in self.modes.defs.values() {
            names.push(m.name);
            if m.globalized.is_some() {
                names.push(intern(&format!("global-{}", m.name)));
            }
        }
        names
            .into_iter()
            .flat_map(|name| {
                [
                    EventInfo {
                        name: intern(&format!("{name}-hook")),
                        doc: intern(&format!(
                            "Run after {name} was turned on or off, with the buffer (for a \
                             global mode the current one) and whether it is on now.\n"
                        )),
                        args: &["buffer", "on"],
                        lisp: true,
                        owner_only: false,
                    },
                    EventInfo {
                        name: intern(&format!("{name}-on-hook")),
                        doc: intern(&format!(
                            "Run after {name} was turned on, once {name}-hook has run, with \
                             the buffer.\n"
                        )),
                        args: &["buffer"],
                        lisp: true,
                        owner_only: false,
                    },
                    EventInfo {
                        name: intern(&format!("{name}-off-hook")),
                        doc: intern(&format!(
                            "Run after {name} was turned off, once {name}-hook has run, with \
                             the buffer.\n"
                        )),
                        args: &["buffer"],
                        lisp: true,
                        owner_only: false,
                    },
                ]
            })
            .collect()
    }

    /// Take away mode `name`: its commands, settings and state (a package was disabled, or
    /// the Lisp that defined it went).
    pub(crate) fn remove_mode(&mut self, name: &str) {
        if self.is_major_mode(name) {
            self.remove_major_mode(name);
            return;
        }
        let Some(mode) = self.modes.defs.remove(name) else {
            return;
        };
        self.modes.owners.remove(name);
        self.modes.on.remove(name);
        self.modes.on_in.retain(|(m, _)| *m != name);
        self.remove_command(name);
        self.settings.core.remove(name);
        if mode.globalized.is_some() {
            let global_name = format!("global-{name}");
            self.remove_command(&global_name);
            self.settings.core.remove(global_name.as_str());
        }
    }

    /// A buffer that is gone takes the state of the modes kept here with it.
    pub(crate) fn modes_forget_buffer(&mut self, buffer: BufferId) {
        self.modes.on_in.retain(|(_, b)| *b != buffer);
    }

    /// The setting `name` of a mode, read: whether it is on in `buffer`, or globally.
    pub(crate) fn mode_setting(&self, name: &str, buffer: Option<BufferId>) -> Option<Value> {
        let (mode, globalized) = self.mode_def(name)?;
        let on = match (buffer, globalized || mode.global) {
            (_, true) => self.mode_on(name, self.current_buffer())?,
            (Some(buffer), false) => self.mode_on(name, buffer)?,
            // A buffer's mode has no global value of its own: its globalized form is it.
            (None, false) => mode.globalized.as_ref().is_some_and(|g| (g.get)(self)),
        };
        Some(Value::Bool(on))
    }

    /// Set the setting `name` of a mode: turn the mode on or off, in `buffer` or globally.
    /// A buffer's mode set globally turns its `global-` form on or off; one without such a
    /// form is set in a buffer only.
    pub(crate) fn set_mode_setting(
        &mut self,
        name: &str,
        buffer: Option<BufferId>,
        value: &Value,
    ) -> Result<(), WireError> {
        let on = if value.is_nil() {
            false
        } else {
            yes_no(value).ok_or_else(|| {
                WireError::new(BAD_INPUT, format!("{name} takes #t or #f, not {value:?}"))
            })?
        };
        let (mode, globalized) = self
            .mode_def(name)
            .ok_or_else(|| WireError::new(BAD_INPUT, format!("no mode {name}")))?;
        match (buffer, globalized || mode.global) {
            (_, true) => self.set_mode(name, self.current_buffer(), on),
            (Some(buffer), false) => self.set_mode(name, buffer, on),
            (None, false) => match mode.globalized {
                Some(_) => {
                    let global_name = intern(&format!("global-{}", mode.name));
                    self.set_mode(global_name, self.current_buffer(), on)
                }
                None => Err(WireError::new(
                    BAD_INPUT,
                    format!(
                        "{name} is a buffer's mode: (setq-local {name} #t) in the buffer, or \
                         run {name} there"
                    ),
                )),
            },
        }
    }

    // ----- modes the Lisp defines (protocol 11's define-mode) ----------------------------

    /// Whether `layer` is the layer of a minor mode `package` defined.
    /// The Lisp package that defined mode `name` (minor or major), if one did.
    pub fn lisp_mode_package(&self, name: &str) -> Option<&str> {
        self.minor_mode_package(name)
            .or_else(|| self.major_mode_package(name))
    }

    /// The Lisp package that defined minor mode `name`, if one did.
    pub(crate) fn minor_mode_package(&self, name: &str) -> Option<&str> {
        self.modes.defs.get(name).and_then(|m| m.package.as_deref())
    }

    /// Whether `layer` (or the layer it is a `/STATE` or `/localleader` layer of) belongs
    /// to a mode a guarded package defined. Does not allocate.
    pub(crate) fn layer_is_guarded(&self, layer: &str) -> bool {
        let base = layer.split('/').next().unwrap_or(layer);
        let guarded = |package: Option<&str>| package.is_some_and(|p| !self.is_owner_package(p));
        self.modes
            .defs
            .values()
            .any(|m| m.layer == Some(base) && guarded(m.package.as_deref()))
            || self.major_mode_layer_guarded(base)
    }

    pub(crate) fn minor_mode_layer_of(&self, layer: &str, package: &str) -> bool {
        self.modes
            .defs
            .values()
            .any(|m| m.layer == Some(layer) && m.package.as_deref() == Some(package))
    }

    /// Define a mode for the Lisp runtime's file `package` (`define-minor-mode`): kept here,
    /// with its command, setting and hook. With `body`, turning it on or off runs the
    /// runtime's `run-mode-body` as the rest of the command that did (decision 0123), and
    /// its command is then `reversible`, since the body may edit. With `init_value`, a
    /// global mode is on once it is defined, its body not run (Emacs's `:init-value`).
    #[allow(clippy::too_many_arguments)]
    pub fn define_lisp_mode(
        &mut self,
        name: &str,
        doc: &str,
        global: bool,
        lighter: Option<&str>,
        layer: Option<&str>,
        source: SourceLoc,
        package: Option<String>,
        body: bool,
        init_value: bool,
    ) -> Result<(), WireError> {
        if init_value && !global {
            return Err(WireError::new(
                BAD_INPUT,
                format!(
                    "{name}: only a global mode may be on from the start (#:init-value); a \
                     buffer's mode is turned on in a buffer, from a hook"
                ),
            ));
        }
        if let (Some(layer), Some(principal)) = (
            layer,
            package
                .as_deref()
                .and_then(|p| self.principal_of_package(p)),
        ) {
            self.package_may_own_layer(&principal, layer)?;
        }
        if !name.ends_with("-mode") || name.contains(char::is_whitespace) {
            return Err(WireError::new(
                BAD_INPUT,
                format!("a mode's name ends in -mode: {name:?}"),
            ));
        }
        if let Some(existing) = self.modes.defs.get(name) {
            if existing.package.is_none() {
                return Err(WireError::new(
                    BAD_INPUT,
                    format!("{name} is edom's mode, or a native package's"),
                ));
            }
            // A guarded package does not take over another principal's mode
            // (spec/lisp/control-library.md#R119); the owner's code may.
            let theirs = existing.package.as_deref() != package.as_deref();
            if let (true, Some(principal)) = (
                theirs,
                package
                    .as_deref()
                    .and_then(|p| self.principal_of_package(p)),
            ) {
                return Err(crate::editor::redefinition_refused(
                    &principal,
                    name,
                    existing.package.as_deref().unwrap_or(""),
                ));
            }
        } else if self.command(name).is_some() && !self.is_lazy_stub(name) {
            return Err(WireError::new(
                BAD_INPUT,
                format!("{name} is a command already"),
            ));
        } else if self
            .modes
            .defs
            .values()
            .filter(|m| m.package.is_some())
            .count()
            >= LISP_MODES_MAX
        {
            // spec/input/settings-hooks-modes.md#R66; defining one again is allowed.
            return Err(WireError::new(
                BAD_INPUT,
                format!("{name}: {LISP_MODES_MAX} minor modes are defined from Lisp already"),
            ));
        }
        let mut mode = Mode::new(intern(name), intern(doc), source);
        mode.global = global;
        // A Lisp mode's lighter is a name the mode line shows: cleaned and cut as other
        // names edom shows for others (SEC-0101), its leading space kept.
        mode.lighter = lighter.map(|lighter| {
            let clean = crate::unicode::shown_name(lighter, LIGHTER_LIMIT);
            intern(&if lighter.starts_with(' ') && !clean.is_empty() {
                format!(" {clean}")
            } else {
                clean
            })
        });
        mode.layer = layer.map(intern);
        mode.package = Some(package.unwrap_or_default());
        mode.body = body;
        if body {
            mode.effect = Effect::Reversible;
        }
        // A use-package stub for it gives way (decision 0065).
        self.lazy_stub_replaced(name);
        let mode_name = mode.name;
        self.define_mode(mode)?;
        if init_value && !self.modes.on.contains(mode_name) {
            self.modes.on.insert(mode_name);
            if let Some(layer) = layer {
                for (layer, _) in minor_layers(layer) {
                    if self.has_layer(&layer) {
                        self.set_layer_enabled(&layer, true)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Whether `name` is a minor mode the Lisp defined with a body: what `run-mode-body`
    /// runs for it.
    pub fn mode_has_lisp_body(&self, name: &str) -> bool {
        self.modes.defs.get(name).is_some_and(|m| m.body)
    }

    /// `reload-init`: the modes the old runtime defined go with it.
    pub(crate) fn forget_lisp_modes(&mut self) {
        let lisp: Vec<&'static str> = self
            .modes
            .defs
            .values()
            .filter(|m| m.package.is_some())
            .map(|m| m.name)
            .collect();
        for name in lisp {
            self.remove_mode(name);
        }
    }
}

/// A mode command's documentation: what the mode does, and how the argument works.
fn command_doc(doc: &str) -> String {
    if doc.contains("prefix argument") {
        return doc.to_owned();
    }
    let doc = doc.trim_end();
    match doc.is_empty() {
        true => ARG_DOC.to_owned(),
        false => format!("{doc} {ARG_DOC}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_are_named_as_emacs_says_them() {
        assert_eq!(pretty("auto-fill-mode"), "Auto-Fill");
        assert_eq!(pretty("display-line-numbers-mode"), "Display-Line-Numbers");
        assert_eq!(pretty("jinx-mode"), "Jinx");
    }

    #[test]
    fn the_argument_says_on_or_off_and_none_toggles() {
        let inv = |prefix_arg: Option<i64>, args: Vec<Value>| Invocation {
            command: "x-mode".into(),
            buffer: 1,
            prefix_arg,
            last_key: None,
            args,
        };
        assert_eq!(mode_arg(&inv(None, vec![]), true), Ok(false));
        assert_eq!(mode_arg(&inv(None, vec![]), false), Ok(true));
        assert_eq!(mode_arg(&inv(Some(4), vec![]), true), Ok(true));
        assert_eq!(mode_arg(&inv(Some(0), vec![]), true), Ok(false));
        assert_eq!(mode_arg(&inv(Some(-1), vec![]), true), Ok(false));
        assert_eq!(mode_arg(&inv(None, vec![Value::Int(1)]), true), Ok(true));
        assert_eq!(
            mode_arg(&inv(None, vec![Value::Bool(false)]), true),
            Ok(false)
        );
        assert!(mode_arg(&inv(None, vec![Value::Str("maybe".into())]), true).is_err());
    }
}
