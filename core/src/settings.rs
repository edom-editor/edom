//! The core's settings: its own values in the same typed registry as the packages'
//! (decision 0053).
//!
//! A setting has a name, a type ([`SettingKind`]), a default, a docstring and a scope
//! ([`SettingScope`]): global, or global with a value of its own in each buffer that sets
//! one. The core's settings have plain names (`font`, `fill-column`, `candidate-rows`); a
//! package's are written `PACKAGE-NAME`, as Emacs names a package's options (decision
//! 0133), and live in [`crate::package`], whose values the same record of origins covers.
//!
//! The value lives here and nowhere else: the code that uses a setting reads it from the
//! registry ([`Editor::setting`], [`Editor::setting_value`], [`Editor::setting_in`]), and what it derives from it (the
//! font the engine draws, the theme shown) is recomputed by the setting's apply function
//! when it changes. The `set-*` commands of the core are aliases that set the setting.
//!
//! Each value set records where it came from ([`SettingOrigin`]): an init file (its file and
//! line when the Lisp gave them), a Lisp command, a command the owner ran, the session or
//! edom itself. `reload-init` puts a setting the init files set back to its default when
//! the init files no longer set it, as it forgets their commands and keys; a value set any
//! other way is kept.

use std::collections::BTreeMap;
use std::fmt;

use edom_protocol::{BufferId, Value, WireError};

use crate::command::Command;
use crate::editor::Editor;
use crate::minibuffer::BAD_INPUT;
use crate::package::{show, SettingKind, SettingScope, SettingSpec};

/// The most bytes a setting's value may take printed as an s-expression
/// (spec/input/settings-hooks-modes.md#R62).
pub const SETTING_VALUE_MAX_BYTES: usize = 1 << 20;
/// How deeply a setting's value may nest lists (R62).
pub const SETTING_VALUE_MAX_DEPTH: usize = 32;

/// Whether `value` is past R62's bounds: about its printed size (each string's bytes and
/// its quotes, each integer's digits, a space between items) and its lists' nesting.
/// Walked with a stack; stops as soon as a bound is passed.
fn too_large(value: &Value) -> bool {
    let mut bytes = 0usize;
    let mut stack = vec![(value, 0usize)];
    while let Some((value, depth)) = stack.pop() {
        bytes += match value {
            Value::Int(n) => n.to_string().len() + 1,
            Value::Str(s) => s.len() + 3,
            Value::Bool(_) => 3,
            Value::List(items) => {
                if depth + 1 > SETTING_VALUE_MAX_DEPTH {
                    return true;
                }
                stack.extend(items.iter().map(|item| (item, depth + 1)));
                3
            }
        };
        if bytes > SETTING_VALUE_MAX_BYTES {
            return true;
        }
    }
    false
}

/// R62's refusal.
fn check_size(name: &str, value: &Value) -> Result<(), WireError> {
    if too_large(value) {
        return Err(WireError::new(
            BAD_INPUT,
            format!("{name}'s value is too large"),
        ));
    }
    Ok(())
}

/// What a setting does when its value changes: `buffer` is the buffer whose own value
/// changed, or `None` for the global value. The value is in the registry already; on an
/// error the old one is put back.
pub type ApplyFn = fn(&mut Editor, Option<BufferId>) -> Result<(), WireError>;

/// Where a setting's value was last set from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingOrigin {
    /// An init file while it loaded: `file:line` when the Lisp said.
    Init(Option<String>),
    /// Lisp code while a command ran (`eval-region`, a Lisp command): `file:line` when the
    /// Lisp said.
    Lisp(Option<String>),
    /// A command the owner ran: `M-x set-font`, a key.
    Command,
    /// The session restored it.
    Session,
    /// edom itself: the front end, a package's code outside a command, a test.
    Program,
    /// Code the owner did not write: a package `use-package` fetched or read, by name,
    /// or the remote-control client (decision 0101).
    Package(String),
}

impl SettingOrigin {
    /// Whether it was set by an init file, so that `reload-init` resets it when the init
    /// files no longer set it.
    pub fn is_init(&self) -> bool {
        matches!(self, SettingOrigin::Init(_))
    }

    /// Whether the owner set it: everything but another's code ([`SettingOrigin::Package`]).
    /// What only the owner may set (a program edom runs, decision 0101) is refused
    /// otherwise.
    pub fn is_owners(&self) -> bool {
        !matches!(self, SettingOrigin::Package(_))
    }
}

impl fmt::Display for SettingOrigin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SettingOrigin::Init(Some(at)) => write!(f, "{at}"),
            SettingOrigin::Init(None) => write!(f, "the init files"),
            SettingOrigin::Lisp(Some(at)) => write!(f, "Lisp at {at}"),
            SettingOrigin::Lisp(None) => write!(f, "Lisp"),
            SettingOrigin::Command => write!(f, "command"),
            SettingOrigin::Session => write!(f, "the session"),
            SettingOrigin::Program => write!(f, "edom"),
            SettingOrigin::Package(name) => write!(f, "package {name}"),
        }
    }
}

pub(crate) struct CoreSetting {
    pub(crate) spec: SettingSpec,
    pub(crate) apply: Option<ApplyFn>,
    /// Who defined it, for a setting the Lisp defined (`define-setting`, an Elisp
    /// `defcustom`); `None` for the core's own.
    pub(crate) definer: Option<SettingDefiner>,
    /// It is a minor mode's (decision 0057): its value is whether the mode is on, and
    /// setting it turns the mode on or off ([`crate::mode`]).
    pub(crate) mode: bool,
}

/// Who defined a setting the Lisp runtime declared (`define-setting`, protocol 10,
/// decision 0055).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingDefiner {
    /// The runtime loader's name for the file that defined it (its principal).
    pub source: String,
    /// The package of the registry it belongs to, for a `package/name` setting; `None` for
    /// one an init file defined.
    pub package: Option<String>,
    /// Where it is defined: `file:line`.
    pub at: Option<String>,
    /// Whether it is an Elisp option (`defcustom`).
    pub elisp: bool,
    /// Its definer's runtime is gone (`reload-init`) and the new one has not defined it
    /// again yet.
    pub(crate) stale: bool,
}

/// One row of [`Editor::settings`]: a core setting and its value now.
#[derive(Debug, Clone)]
pub struct SettingInfo {
    pub spec: SettingSpec,
    /// The global value now (the default when not set).
    pub value: Value,
    /// Where the global value was set from; `None` when it is the default.
    pub origin: Option<SettingOrigin>,
    /// Who defined it, for a setting the Lisp defined.
    pub definer: Option<SettingDefiner>,
}

/// The registry, held by the editor.
#[derive(Default)]
pub(crate) struct Settings {
    pub(crate) core: BTreeMap<&'static str, CoreSetting>,
    /// The core settings' global values, when set.
    pub(crate) values: BTreeMap<&'static str, Value>,
    /// Buffers' own values of settings of [`SettingScope::Buffer`].
    pub(crate) local: BTreeMap<(&'static str, BufferId), Value>,
    /// Where each value set came from, by package (`""` for the core's) and name.
    pub(crate) origins: BTreeMap<(String, String), SettingOrigin>,
    /// Lisp-defined settings whose global value changed, for the runtime (protocol 10's
    /// `setting` notification).
    pub(crate) changed: Vec<(String, Value)>,
    /// Set while an init file loads (the host serves its `run-command`s).
    pub(crate) loading_init: bool,
    /// While the session is restored.
    restoring: bool,
    /// What the old init files set, from `reload-init` until the new ones are loaded: each
    /// that is not set again goes back to its default.
    stale: Vec<(String, String)>,
}

impl Editor {
    /// Declare a core setting. `apply` runs after its value changed.
    pub(crate) fn define_core_setting(&mut self, spec: SettingSpec, apply: Option<ApplyFn>) {
        let name = spec.name;
        self.settings.core.insert(
            name,
            CoreSetting {
                spec,
                apply,
                definer: None,
                mode: false,
            },
        );
    }

    /// Change the default of a core setting (a front end's, such as its key repeat). A
    /// setting not set takes it at once.
    pub fn set_setting_default(&mut self, name: &str, value: Value) -> Result<(), WireError> {
        let (key, spec) = self.core_spec(name)?;
        let value = spec
            .check(&value)
            .map_err(|e| WireError::new(BAD_INPUT, e))?;
        let old = std::mem::replace(
            &mut self.settings.core.get_mut(key).expect("found").spec.default,
            value,
        );
        if !self.settings.values.contains_key(key) {
            if let Err(e) = self.apply_setting(key, None) {
                self.settings.core.get_mut(key).expect("found").spec.default = old;
                return Err(e);
            }
        }
        Ok(())
    }

    fn core_spec(&self, name: &str) -> Result<(&'static str, SettingSpec), WireError> {
        match self.settings.core.get_key_value(name) {
            Some((key, s)) => Ok((*key, s.spec.clone())),
            None => Err(WireError::new(
                BAD_INPUT,
                format!("no setting {name} (M-x describe-variable lists them)"),
            )),
        }
    }

    fn apply_setting(&mut self, key: &str, buffer: Option<BufferId>) -> Result<(), WireError> {
        match self.settings.core.get(key).and_then(|s| s.apply) {
            Some(apply) => apply(self, buffer),
            None => Ok(()),
        }
    }

    /// The global value of core setting `name`: what was set, else its default. `None` for
    /// a name that is no core setting.
    pub fn setting_value(&self, name: &str) -> Option<Value> {
        let setting = self.settings.core.get(name)?;
        if setting.mode {
            return self.mode_setting(name, None);
        }
        Some(
            self.settings
                .values
                .get(name)
                .cloned()
                .unwrap_or_else(|| setting.spec.default.clone()),
        )
    }

    /// The value of core setting `name` in `buffer`: the buffer's own, else the global one.
    pub fn setting_in(&self, name: &str, buffer: BufferId) -> Option<Value> {
        let (key, setting) = self.settings.core.get_key_value(name)?;
        if setting.mode {
            return self.mode_setting(name, Some(buffer));
        }
        match self.settings.local.get(&(*key, buffer)) {
            Some(value) => Some(value.clone()),
            None => self.setting_value(name),
        }
    }

    /// Whether `buffer` has its own value of `name`.
    pub fn setting_is_local(&self, name: &str, buffer: BufferId) -> bool {
        if let Some(setting) = self.settings.core.get(name).filter(|s| s.mode) {
            // A buffer's mode is the buffer's own.
            return setting.spec.scope == SettingScope::Buffer && self.buffer(buffer).is_some();
        }
        self.settings
            .core
            .get_key_value(name)
            .is_some_and(|(key, _)| self.settings.local.contains_key(&(*key, buffer)))
    }

    /// What core setting `name` is.
    pub fn setting_spec(&self, name: &str) -> Option<SettingSpec> {
        self.settings.core.get(name).map(|s| s.spec.clone())
    }

    /// Where setting `name` of `package` (`""` for the core) was last set from; `None` when
    /// it has its default.
    pub fn setting_origin(&self, package: &str, name: &str) -> Option<SettingOrigin> {
        self.settings
            .origins
            .get(&self.origin_key(package, name))
            .cloned()
    }

    /// Who defined setting `name`, if the Lisp did.
    pub fn setting_definer(&self, name: &str) -> Option<SettingDefiner> {
        self.settings.core.get(name)?.definer.clone()
    }

    /// Every core setting, by name.
    pub fn settings(&self) -> Vec<SettingInfo> {
        self.settings
            .core
            .values()
            .map(|s| SettingInfo {
                spec: s.spec.clone(),
                value: self.setting_value(s.spec.name).unwrap_or_else(Value::nil),
                origin: self.setting_origin("", s.spec.name),
                definer: s.definer.clone(),
            })
            .collect()
    }

    /// Where a value set now comes from: an init file while one loads, Lisp while a Lisp
    /// command runs, the owner while a command runs, else edom. `at` is the Lisp's
    /// `file:line`.
    pub(crate) fn setting_origin_now(&self, at: Option<String>) -> SettingOrigin {
        if self.settings.loading_init {
            SettingOrigin::Init(at)
        } else if self.settings.restoring {
            SettingOrigin::Session
        } else if let Some(package) = self.foreign_lisp_caller() {
            SettingOrigin::Package(package)
        } else if self.running_for_lisp() {
            SettingOrigin::Lisp(at)
        } else if self.depth > 0 {
            SettingOrigin::Command
        } else {
            SettingOrigin::Program
        }
    }

    /// Set the global value of core setting `name` (nil puts the default back), checked
    /// against its type. Where it came from is worked out from what runs now.
    pub fn set_setting(&mut self, name: &str, value: Value) -> Result<(), WireError> {
        let origin = self.setting_origin_now(None);
        self.set_setting_from(name, value, origin)
    }

    /// [`Editor::set_setting`] with its origin given.
    pub fn set_setting_from(
        &mut self,
        name: &str,
        value: Value,
        origin: SettingOrigin,
    ) -> Result<(), WireError> {
        let (key, spec) = self.core_spec(name)?;
        check_size(name, &value)?;
        self.check_program_setting(key, &spec, &origin)?;
        if self.settings.core.get(key).is_some_and(|s| s.mode) {
            self.set_mode_setting(key, None, &value)?;
            self.note_setting_origin("", key, (!value.is_nil()).then_some(origin));
            return Ok(());
        }
        let value = spec
            .check(&value)
            .map_err(|e| WireError::new(BAD_INPUT, e))?;
        let old = if value.is_nil() {
            self.settings.values.remove(key)
        } else {
            self.settings.values.insert(key, value.clone())
        };
        if let Err(e) = self.apply_setting(key, None) {
            match old {
                Some(old) => self.settings.values.insert(key, old),
                None => self.settings.values.remove(key),
            };
            return Err(e);
        }
        self.note_setting_origin("", key, (!value.is_nil()).then_some(origin));
        if self
            .settings
            .core
            .get(key)
            .is_some_and(|s| s.definer.is_some())
        {
            let now = self.setting_value(key).unwrap_or_else(Value::nil);
            self.settings.changed.push((key.to_owned(), now));
        }
        Ok(())
    }

    /// Set `buffer`'s own value of core setting `name`, which must be of
    /// [`SettingScope::Buffer`]; nil makes it take the global value again.
    pub fn set_setting_local(
        &mut self,
        name: &str,
        buffer: BufferId,
        value: Value,
    ) -> Result<(), WireError> {
        let (key, spec) = self.core_spec(name)?;
        check_size(name, &value)?;
        if spec.scope == SettingScope::Buffer && self.settings.core.get(key).is_some_and(|s| s.mode)
        {
            self.buf(buffer)?;
            return self.set_mode_setting(key, Some(buffer), &value);
        }
        if spec.scope != SettingScope::Buffer {
            return Err(WireError::new(
                BAD_INPUT,
                format!("{name} has one value for all buffers: set it with setopt"),
            ));
        }
        let value = spec
            .check(&value)
            .map_err(|e| WireError::new(BAD_INPUT, e))?;
        let old = if value.is_nil() {
            self.settings.local.remove(&(key, buffer))
        } else {
            self.settings.local.insert((key, buffer), value)
        };
        if let Err(e) = self.apply_setting(key, Some(buffer)) {
            match old {
                Some(old) => self.settings.local.insert((key, buffer), old),
                None => self.settings.local.remove(&(key, buffer)),
            };
            return Err(e);
        }
        Ok(())
    }

    /// A buffer that is gone takes its own values with it.
    pub(crate) fn settings_forget_buffer(&mut self, buffer: BufferId) {
        self.settings.local.retain(|(_, b), _| *b != buffer);
        self.modes_forget_buffer(buffer);
        self.major_modes_forget_buffer(buffer);
    }

    /// The key origins are kept under: a package's setting by its package and key, also when
    /// it is named whole (`PACKAGE-KEY`, a setting a Lisp package defined), so that a value
    /// set before the package defined it and one set after are the same setting's.
    fn origin_key(&self, package: &str, name: &str) -> (String, String) {
        if package.is_empty() {
            if let Some(p) = self
                .settings
                .core
                .get(name)
                .and_then(|s| s.definer.as_ref())
                .and_then(|d| d.package.as_deref())
            {
                return (p.to_owned(), crate::package::lisp_key(p, name).to_owned());
            }
        }
        (package.to_owned(), name.to_owned())
    }

    /// Record where setting `name` of `package` was set from (`None`: it has its default
    /// again).
    pub(crate) fn note_setting_origin(
        &mut self,
        package: &str,
        name: &str,
        origin: Option<SettingOrigin>,
    ) {
        let key = self.origin_key(package, name);
        self.settings.stale.retain(|k| *k != key);
        match origin {
            Some(origin) => self.settings.origins.insert(key, origin),
            None => self.settings.origins.remove(&key),
        };
    }

    /// Run `f` as an init file's: the settings it sets are the init files', which
    /// `reload-init` resets when they no longer set them. The Lisp host serves an init
    /// file's `run-command`s so.
    pub fn while_loading_init<R>(&mut self, f: impl FnOnce(&mut Editor) -> R) -> R {
        let before = std::mem::replace(&mut self.settings.loading_init, true);
        let result = f(self);
        self.settings.loading_init = before;
        result
    }

    /// Run `f` as the session's restoring.
    pub(crate) fn while_restoring<R>(&mut self, f: impl FnOnce(&mut Editor) -> R) -> R {
        let before = std::mem::replace(&mut self.settings.restoring, true);
        let result = f(self);
        self.settings.restoring = before;
        result
    }

    /// `reload-init` forgets the old init files: what they set is kept until the new ones
    /// have loaded ([`Editor::init_settings_loaded`]), so that a setting they set again
    /// does not flicker through its default.
    pub(crate) fn settings_forget_init(&mut self) {
        let stale: Vec<(String, String)> = self
            .settings
            .origins
            .iter()
            .filter(|(_, origin)| origin.is_init())
            .map(|(key, _)| key.clone())
            .collect();
        for key in stale {
            if !self.settings.stale.contains(&key) {
                self.settings.stale.push(key);
            }
        }
    }

    /// The init files have loaded (the runtime said `ready`, or it could not start): every
    /// setting the old init files set and the new ones did not goes back to its default.
    /// Returns their names (`PACKAGE-NAME` for a package's).
    pub fn init_settings_loaded(&mut self) -> Vec<String> {
        let stale = std::mem::take(&mut self.settings.stale);
        let mut reset = Vec::new();
        for (package, name) in stale {
            let full = crate::package::full_setting_name(&package, &name);
            let result = if package.is_empty() {
                self.set_setting_from(&name, Value::nil(), SettingOrigin::Program)
            } else if self.package_setting_takes_empty_list(&package, &name) {
                self.package_unset(&package, &name)
            } else {
                self.package_set(&package, &name, Value::nil())
            };
            match result {
                Ok(()) => {
                    self.note_setting_origin(&package, &name, None);
                    reset.push(full);
                }
                Err(e) => self.set_message(format!("reload-init: {name}: {}", e.message)),
            }
        }
        // Settings whose file no longer defines them go (decision 0055).
        for name in self.lisp_settings_drop_stale() {
            if !reset.contains(&name) {
                reset.push(name);
            }
        }
        reset
    }
}

/// A value as describe-variable says it.
pub(crate) fn shown(value: &Value) -> String {
    if value.is_nil() {
        "unset".to_owned()
    } else {
        show(value)
    }
}

/// A type a setting's value is read as ([`Editor::setting`]): `bool`, `i64`, `String`,
/// `PathBuf` (as written: `~/` is the reader's to expand), `Vec<String>`, or the
/// [`Value`] itself.
pub trait FromSetting: Sized {
    /// `value` as `Self`, or `None` when it is not of this type (or nil).
    fn from_setting(value: &Value) -> Option<Self>;
}

impl FromSetting for Value {
    fn from_setting(value: &Value) -> Option<Value> {
        Some(value.clone())
    }
}

impl FromSetting for bool {
    fn from_setting(value: &Value) -> Option<bool> {
        match value {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }
}

impl FromSetting for i64 {
    fn from_setting(value: &Value) -> Option<i64> {
        match value {
            Value::Int(n) => Some(*n),
            _ => None,
        }
    }
}

impl FromSetting for String {
    fn from_setting(value: &Value) -> Option<String> {
        match value {
            Value::Str(s) => Some(s.clone()),
            _ => None,
        }
    }
}

impl FromSetting for std::path::PathBuf {
    fn from_setting(value: &Value) -> Option<std::path::PathBuf> {
        match value {
            Value::Str(s) if !s.is_empty() => Some(s.into()),
            _ => None,
        }
    }
}

impl FromSetting for Vec<String> {
    fn from_setting(value: &Value) -> Option<Vec<String>> {
        match value {
            Value::List(items) => items.iter().map(String::from_setting).collect(),
            _ => None,
        }
    }
}

impl Editor {
    /// The value of setting `name`, read as `T`: a core setting by its name (`font`), a
    /// package's as `PACKAGE-KEY` (`helia-author`): what was set, else the default. `None`
    /// when it is unset with no default (nil), when no such setting is known, or when its
    /// value is not a `T` (a setting's value always has its type, so that is a bug in the
    /// reader). A package reads its settings here when it needs them and keeps no copy
    /// (decision 0054).
    pub fn setting<T: FromSetting>(&self, name: &str) -> Option<T> {
        let value = self.package_setting("", name)?;
        if value.is_nil() {
            return None;
        }
        T::from_setting(&value)
    }
}

/// Typed reads of the core's settings, for the code that uses them. A setting's value
/// always has its type (it is checked when set), so these fall back only for a name that
/// is not a setting, which is a bug.
impl Editor {
    pub(crate) fn setting_bool(&self, name: &str) -> bool {
        matches!(self.setting_value(name), Some(Value::Bool(true)))
    }

    pub(crate) fn setting_int_in(&self, name: &str, buffer: Option<BufferId>) -> Option<i64> {
        let value = match buffer {
            Some(buffer) => self.setting_in(name, buffer),
            None => self.setting_value(name),
        };
        match value {
            Some(Value::Int(n)) => Some(n),
            _ => None,
        }
    }

    pub(crate) fn setting_str_in(&self, name: &str, buffer: Option<BufferId>) -> Option<String> {
        let value = match buffer {
            Some(buffer) => self.setting_in(name, buffer),
            None => self.setting_value(name),
        };
        match value {
            Some(Value::Str(s)) => Some(s),
            _ => None,
        }
    }
}

/// A spec for the core: `SettingSpec::new` under a shorter name.
pub(crate) fn spec(
    name: &'static str,
    kind: SettingKind,
    default: Value,
    doc: &'static str,
) -> SettingSpec {
    SettingSpec::new(name, kind, default, doc)
}

/// The candidates describe-variable offers for the core's settings and its hooks:
/// `(name annotation)`.
pub(crate) fn setting_candidates(ed: &Editor) -> Value {
    let settings = ed.settings().into_iter().map(|s| {
        Value::List(vec![
            Value::Str(s.spec.name.to_owned()),
            Value::Str(format!("setting of edom, {}", s.spec.kind.type_name())),
        ])
    });
    let hooks = ed.events().into_iter().map(|e| {
        Value::List(vec![
            Value::Str(e.name.to_owned()),
            Value::Str("hook of edom".to_owned()),
        ])
    });
    Value::List(settings.chain(hooks).collect())
}

pub(crate) fn install(ed: &mut Editor) {
    crate::evil::comment::define_setting(ed);
    ed.define_command(
        Command::new(
            "setq-local",
            edom_protocol::Effect::Local,
            "Set the current buffer's own value of a setting a buffer may have its own of: \
             (setq-local NAME VALUE), as (setq-local fill-column 72) in Lisp. Nil takes the \
             global value again. A third argument, a buffer's id, sets that buffer's instead.",
            crate::here!(),
        )
        .run(|ed, inv| {
            let Some(Value::Str(name)) = inv.args.first() else {
                return Err(WireError::new(
                    BAD_INPUT,
                    "setq-local takes a setting's name and a value",
                ));
            };
            let value = inv.args.get(1).cloned().unwrap_or_else(Value::nil);
            // A third argument names the buffer: Lisp's current buffer, which in
            // `with-current-buffer` (a major mode's body) is not the one keys act on.
            let buffer = match inv.args.get(2) {
                Some(Value::Int(id)) => BufferId::try_from(*id).map_err(|_| {
                    WireError::new(BAD_INPUT, format!("setq-local: no buffer {id}"))
                })?,
                _ => inv.buffer,
            };
            ed.buf(buffer)?;
            // Not, for another principal, a secret being typed or the owner's question
            // (spec/security/principals.md#R34), nor another's setting.
            let elsewhere = inv.args.get(2).is_some() && buffer != inv.buffer;
            ed.decide_now(crate::principal::RequestKind::SetLocalSetting {
                name,
                buffer,
                elsewhere,
            })?;
            ed.set_setting_local(name, buffer, value)
        }),
    );
}
