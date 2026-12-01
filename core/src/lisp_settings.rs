//! Settings the Lisp defines (decision 0055): `define-setting` in the control Lisp and an
//! Elisp library's `defcustom`s reach the core as protocol 10's `define-setting` and join the
//! registry beside the core's and the native packages' settings.
//!
//! - **Names.** Inside a `define-package` a setting is `PACKAGE-NAME` (decision 0133), and
//!   only the file the package is (its `source`) may define its settings. Outside one (an init file) the name is
//!   plain, as the core's are, and may not be one of the core's or another file's.
//! - **One home.** A Lisp-defined setting lives in the core's map with its definer, so that
//!   reading it, `setopt`, `setq-local` (for one that is `#:local? #t`), describe-variable and
//!   `list-settings` treat it as any other. A value set for `PACKAGE-NAME` before the setting
//!   was defined (the owner's init sets it before the package loads) is kept with the
//!   package's values and taken over, checked against the type, when it is defined.
//! - **Disabling** a Lisp package takes its settings out of the registry (their values are
//!   kept with the package's values) and enabling it brings them back, as its commands.
//! - **`reload-init`** marks every Lisp-defined setting stale; the new runtime defines again
//!   what it still defines, and when it is ready the rest are forgotten.
//! - **The runtime is told** when the global value of a Lisp-defined setting changes
//!   ([`Editor::take_setting_changes`]), so that an Elisp option's variable follows it; the
//!   control Lisp reads a setting with a query each time.
//!
//! Names, docstrings and types arrive at run time, while a [`SettingSpec`] holds `'static`
//! strings, as the native manifests write them. They are interned: each distinct string and
//! type is kept once for the life of the process, so a `reload-init` defining the same
//! settings again allocates nothing new.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

use edom_protocol::{BufferId, Sexp, SourceLoc, Value, WireError};

use crate::editor::Editor;
use crate::minibuffer::BAD_INPUT;
use crate::package::{SettingKind, SettingSpec, PACKAGE_ERROR};
use crate::settings::{CoreSetting, SettingDefiner};

/// `text`, kept for the life of the process: the same text gives the same reference.
pub(crate) fn intern(text: &str) -> &'static str {
    static STRINGS: OnceLock<Mutex<HashSet<&'static str>>> = OnceLock::new();
    let mut strings = STRINGS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(found) = strings.get(text) {
        return found;
    }
    let kept: &'static str = Box::leak(text.to_owned().into_boxed_str());
    strings.insert(kept);
    kept
}

/// The kind a type written as Lisp writes it names, kept for the life of the process.
fn intern_kind(kind: SettingKind) -> &'static SettingKind {
    static KINDS: OnceLock<Mutex<HashMap<String, &'static SettingKind>>> = OnceLock::new();
    let mut kinds = KINDS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let name = kind.type_name();
    if let Some(found) = kinds.get(&name) {
        return found;
    }
    let kept: &'static SettingKind = Box::leak(Box::new(kind));
    kinds.insert(name, kept);
    kept
}

/// A list of choices, kept for the life of the process.
fn intern_strs(names: Vec<&'static str>) -> &'static [&'static str] {
    type Table = HashMap<Vec<&'static str>, &'static [&'static str]>;
    static TABLE: OnceLock<Mutex<Table>> = OnceLock::new();
    let mut table = TABLE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(found) = table.get(&names) {
        return found;
    }
    let kept: &'static [&'static str] = Box::leak(names.clone().into_boxed_slice());
    table.insert(names, kept);
    kept
}

/// A list of kinds, kept for the life of the process.
fn intern_kinds(kinds: Vec<SettingKind>) -> &'static [SettingKind] {
    static TABLE: OnceLock<Mutex<HashMap<String, &'static [SettingKind]>>> = OnceLock::new();
    let mut table = TABLE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let key = kinds
        .iter()
        .map(|k| k.type_name())
        .collect::<Vec<_>>()
        .join(" ");
    if let Some(found) = table.get(&key) {
        return found;
    }
    let kept: &'static [SettingKind] = Box::leak(kinds.into_boxed_slice());
    table.insert(key, kept);
    kept
}

/// A setting's type as the Lisp writes it: `bool`, `int`, `number`, `string`, `path`,
/// `size`, `value`, `(choice "a" "b")`, `(list-of T)`, `(or T ...)`, `(cons A B)`. Not
/// `program`, anywhere in it: a setting that names a program edom runs is a native
/// package's, and a Lisp package runs only the programs the owner granted it (decision
/// 0101).
pub fn parse_setting_kind(sexp: &Sexp) -> Result<SettingKind, String> {
    let bad = || {
        format!(
            "{sexp} is not a setting type: bool, int, number, string, path, size, value, \
             (choice \"a\" ...), (list-of T), (or T ...), (cons A B)"
        )
    };
    match sexp {
        Sexp::Sym(name) => match name.as_str() {
            "bool" | "boolean" => Ok(SettingKind::Bool),
            "int" | "integer" => Ok(SettingKind::Int),
            "number" => Ok(SettingKind::Number),
            "string" => Ok(SettingKind::Str),
            "path" => Ok(SettingKind::Path),
            "program" => Err(format!(
                "{sexp}: a Lisp setting cannot name a program edom runs; a Lisp package runs \
                 only the programs you granted it"
            )),
            "size" => Ok(SettingKind::Size),
            "value" => Ok(SettingKind::Any),
            _ => Err(bad()),
        },
        Sexp::List(items) => match items.split_first() {
            Some((Sexp::Sym(head), rest)) => match head.as_str() {
                "choice" => {
                    let names = rest
                        .iter()
                        .map(|c| match c {
                            Sexp::Str(s) | Sexp::Sym(s) => Ok(intern(s)),
                            Sexp::Bool(true) => Ok(intern("t")),
                            Sexp::Bool(false) => Ok(intern("nil")),
                            _ => Err(bad()),
                        })
                        .collect::<Result<Vec<&'static str>, String>>()?;
                    if names.is_empty() {
                        return Err(bad());
                    }
                    Ok(SettingKind::Choice(intern_strs(names)))
                }
                "list-of" => match rest {
                    [item] => Ok(SettingKind::ListOf(intern_kind(parse_setting_kind(item)?))),
                    _ => Err(bad()),
                },
                "cons" => match rest {
                    [car, cdr] => Ok(SettingKind::Cons(
                        intern_kind(parse_setting_kind(car)?),
                        intern_kind(parse_setting_kind(cdr)?),
                    )),
                    _ => Err(bad()),
                },
                "or" => {
                    let kinds = rest
                        .iter()
                        .map(parse_setting_kind)
                        .collect::<Result<Vec<_>, _>>()?;
                    if kinds.is_empty() {
                        return Err(bad());
                    }
                    Ok(SettingKind::Or(intern_kinds(kinds)))
                }
                _ => Err(bad()),
            },
            _ => Err(bad()),
        },
        _ => Err(bad()),
    }
}

/// What the runtime says of a setting (`define-setting`, protocol 10).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LispSettingDef {
    /// `PACKAGE-NAME` inside a package (decision 0133), else a plain name.
    pub name: String,
    /// Its type, as the Lisp writes it ([`parse_setting_kind`]).
    pub kind: Sexp,
    /// Its value until set; nil for unset.
    pub default: Value,
    pub doc: String,
    /// Whether a buffer may have its own value (`#:local? #t`).
    pub local: bool,
    /// Where the definition is.
    pub at: Option<SourceLoc>,
    /// The runtime loader's name for the file that defines it.
    pub source: String,
}

/// A setting's name: not empty, no spaces, no `/`.
fn valid_key(name: &str) -> bool {
    !name.is_empty()
        && !name
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '/')
}

impl Editor {
    /// Define a setting the Lisp declared (`define-setting`, protocol 10): checked against
    /// what is there (a `package/name` only by its package's file, a plain name not the
    /// core's or another file's), its default against its type. Defining it again from the
    /// same file replaces the definition and keeps a value that still fits. Returns its
    /// value now, which may have been set before it was defined.
    pub fn define_lisp_setting(&mut self, def: LispSettingDef) -> Result<Value, WireError> {
        let name = def.name.clone();
        let bad = |message: String| WireError::new(BAD_INPUT, message);
        let kind = parse_setting_kind(&def.kind)
            .map_err(|e| bad(format!("define-setting {name}: {e}")))?;
        if !valid_key(&name) {
            return Err(bad(format!(
                "define-setting: {name:?} is not a setting's name (no spaces)"
            )));
        }
        // A setting defined by a package's file is the package's (decision 0133): its name
        // is PACKAGE-KEY, or for an Elisp option the option's own name.
        let package = self
            .packages
            .lisp
            .iter()
            .find(|(_, e)| e.manifest.source == def.source)
            .map(|(p, _)| p.clone());
        let key = match &package {
            Some(p) => crate::package::lisp_key(p, &name).to_owned(),
            None => name.clone(),
        };
        let (native, native_key) = self.split_setting_name(&name);
        if !native.is_empty() && self.is_native_package(native) {
            return Err(WireError::new(
                PACKAGE_ERROR,
                format!(
                    "define-setting {name}: {native} is a native package of edom, whose setting \
                     {native_key} that would be"
                ),
            ));
        }
        // A name that starts with another package's is that package's to define.
        if !native.is_empty() && package.as_deref() != Some(native) {
            return Err(WireError::new(
                PACKAGE_ERROR,
                format!(
                    "define-setting {name}: a name starting {native}- is the package {native}'s, \
                     which only its file defines"
                ),
            ));
        }
        let mut elisp = false;
        if let Some(p) = &package {
            let entry = self.packages.lisp.get(p).expect("found above");
            elisp = entry.manifest.kind == crate::package::PackageKind::Elisp;
            // A control Lisp package's settings are PACKAGE-NAME (an Elisp option
            // keeps the name its library gave it).
            if !elisp && !name.starts_with(&format!("{p}-")) {
                return Err(WireError::new(
                    PACKAGE_ERROR,
                    format!("define-setting {name}: a setting of the package {p} is {p}-NAME"),
                ));
            }
        }
        // Whatever file defines it, a package's of either kind too: becoming a setting's
        // definer makes it the file's to read and set, so a name edom has, or another
        // file defined and still holds, is never taken over (spec/security/principals.md#R68).
        match self.settings.core.get(name.as_str()).map(|s| &s.definer) {
            Some(None) => {
                return Err(bad(format!(
                    "define-setting {name}: {name} is a setting of edom"
                )))
            }
            Some(Some(d)) if d.source != def.source && !d.stale => {
                return Err(WireError::new(
                    PACKAGE_ERROR,
                    format!("define-setting {name}: defined already, by {}", d.source),
                ))
            }
            // The definer holds the setting's handle from its making (principals R84, P8):
            // a reload leaves it to be defined again by its own side, the owner's files or
            // its own package, never taken by a guarded file that defines the name first.
            Some(Some(d)) if d.source != def.source => {
                let guarded = self.principal_of_package(&def.source).is_some();
                let same_package = d.package.is_some() && d.package == package;
                if guarded && !same_package {
                    return Err(WireError::new(
                        PACKAGE_ERROR,
                        format!(
                            "define-setting {name}: defined already, by {}, which defines it \
                             again when it loads",
                            d.source
                        ),
                    ));
                }
            }
            _ => {}
        }
        let full = intern(&name);
        let mut spec = SettingSpec::new(full, kind, Value::nil(), intern(&def.doc));
        if def.local {
            spec = spec.local();
        }
        spec.default = spec
            .check(&def.default)
            .map_err(|e| bad(format!("define-setting: the default: {e}")))?;
        let definer = SettingDefiner {
            source: def.source,
            package: package.clone(),
            at: def.at.map(|at| at.to_string()),
            elisp,
            stale: false,
        };
        if let Some(p) = &package {
            let entry = self.packages.lisp.get_mut(p).expect("found above");
            if !entry.enabled {
                entry.kept_settings.retain(|(s, _)| s.name != full);
                let default = spec.default.clone();
                entry.kept_settings.push((spec, definer));
                let kept = self.packages.values.get(&(p.clone(), key)).cloned();
                return Ok(kept.filter(|v| !v.is_nil()).unwrap_or(default));
            }
        }
        self.insert_lisp_setting(spec, definer);
        Ok(self.setting_value(full).unwrap_or_else(Value::nil))
    }

    /// Put a Lisp-defined setting in the registry, with the value it had (defined again) or
    /// the one set for it before it was defined, if that fits its type.
    fn insert_lisp_setting(&mut self, spec: SettingSpec, definer: SettingDefiner) {
        let full = spec.name;
        let before = definer.package.as_ref().and_then(|p| {
            self.packages
                .values
                .remove(&(p.clone(), crate::package::lisp_key(p, full).to_owned()))
        });
        let old = self.settings.values.remove(full).or(before);
        self.settings.core.insert(
            full,
            CoreSetting {
                mode: false,
                spec: spec.clone(),
                apply: None,
                definer: Some(definer),
            },
        );
        if let Some(value) = old.filter(|v| !v.is_nil()) {
            match spec.check(&value) {
                Ok(value) => {
                    self.settings.values.insert(full, value);
                }
                Err(e) => {
                    self.note_setting_origin("", full, None);
                    self.set_message(format!("{e}: it has its default"));
                }
            }
        }
        let local = spec.scope == crate::package::SettingScope::Buffer;
        self.settings
            .local
            .retain(|(n, _), v| *n != full || (local && spec.check(v).is_ok()));
    }

    /// The Lisp-defined setting `PACKAGE-KEY` (or `KEY`, an Elisp option's own name), if
    /// `package`'s file defined it.
    pub(crate) fn lisp_setting_of(&self, package: &str, key: &str) -> Option<&'static str> {
        let full = crate::package::full_setting_name(package, key);
        let found = [full.as_str(), key].into_iter().find_map(|candidate| {
            let (name, setting) = self.settings.core.get_key_value(candidate)?;
            (setting.definer.as_ref()?.package.as_deref() == Some(package)).then_some(*name)
        });
        found
    }

    /// The Lisp-defined settings of `package`, by name.
    pub(crate) fn lisp_settings_of(&self, package: &str) -> Vec<&'static str> {
        self.settings
            .core
            .iter()
            .filter(|(_, s)| s.definer.as_ref().and_then(|d| d.package.as_deref()) == Some(package))
            .map(|(name, _)| *name)
            .collect()
    }

    /// Take Lisp package `package`'s settings out of the registry while it is disabled:
    /// their global values stay with the package's values, buffers' own values go.
    pub(crate) fn lisp_settings_keep_aside(&mut self, package: &str) {
        for full in self.lisp_settings_of(package) {
            let setting = self.settings.core.remove(full).expect("listed");
            let key = crate::package::lisp_key(package, full).to_owned();
            if let Some(value) = self.settings.values.remove(full) {
                self.packages
                    .values
                    .insert((package.to_owned(), key), value);
            }
            self.settings.local.retain(|(n, _), _| *n != full);
            if let (Some(entry), Some(definer)) =
                (self.packages.lisp.get_mut(package), setting.definer)
            {
                entry.kept_settings.push((setting.spec, definer));
            }
        }
    }

    /// Put Lisp package `package`'s kept settings back.
    pub(crate) fn lisp_settings_bring_back(&mut self, package: &str) {
        let Some(entry) = self.packages.lisp.get_mut(package) else {
            return;
        };
        for (spec, definer) in std::mem::take(&mut entry.kept_settings) {
            self.insert_lisp_setting(spec, definer);
        }
    }

    /// `reload-init`: every Lisp-defined setting is stale until the new runtime defines it
    /// again ([`Editor::lisp_settings_drop_stale`]).
    pub(crate) fn lisp_settings_forget(&mut self) {
        for setting in self.settings.core.values_mut() {
            if let Some(definer) = &mut setting.definer {
                definer.stale = true;
            }
        }
    }

    /// Forget the Lisp-defined settings no file defined again since `reload-init`: a
    /// package's value stays with the package's values (as for a package not loaded), a
    /// plain one's goes. Returns their names.
    pub(crate) fn lisp_settings_drop_stale(&mut self) -> Vec<String> {
        let stale: Vec<&'static str> = self
            .settings
            .core
            .iter()
            .filter(|(_, s)| s.definer.as_ref().is_some_and(|d| d.stale))
            .map(|(name, _)| *name)
            .collect();
        for full in &stale {
            let setting = self.settings.core.remove(full).expect("listed");
            let value = self.settings.values.remove(full);
            self.settings.local.retain(|(n, _), _| n != full);
            match setting.definer.and_then(|d| d.package) {
                Some(package) => {
                    if let Some(value) = value {
                        let key = crate::package::lisp_key(&package, full).to_owned();
                        self.packages.values.insert((package, key), value);
                    }
                }
                None => self.note_setting_origin("", full, None),
            }
        }
        stale.into_iter().map(str::to_owned).collect()
    }

    /// The Lisp-defined settings whose global value changed since the last call, with their
    /// values now, for the runtime (protocol 10's `setting` notification).
    pub fn take_setting_changes(&mut self) -> Vec<(String, Value)> {
        std::mem::take(&mut self.settings.changed)
    }

    /// The value of setting `name` for the `setting` query: the core's, a Lisp-defined one
    /// (in `buffer`, which may have its own; the global value when `buffer` is gone) or a
    /// native package's `package/name`.
    /// The type of setting `name` as the Lisp writes it (protocol 14's `setting-type`).
    pub(crate) fn setting_type_query(&self, name: &str) -> Result<Value, WireError> {
        if let Some(setting) = self.settings.core.get(name) {
            return Ok(Value::Str(setting.spec.kind.type_name()));
        }
        let (package, key) = self.split_setting_name(name);
        if !package.is_empty() {
            if let Some(spec) = self.package_setting_spec(package, key) {
                return Ok(Value::Str(spec.kind.type_name()));
            }
        }
        Err(WireError::new(
            BAD_INPUT,
            format!("no setting {name} (M-x list-settings lists them)"),
        ))
    }

    /// May `who`, a principal other than the owner, read setting `name`? The last macro
    /// holds the owner's keystrokes (spec/input/kmacro.md#R124); and another principal
    /// reads its own settings and the core's, which say how edom looks and behaves (a
    /// theme, a face, `fill-column`), never one the owner's code or another package
    /// defined, nor a native package's, which may hold what the owner keeps there (a
    /// token, a host's name) (spec/security/principals.md#R59). Every door holds it: a
    /// Lisp query and remote control's socket (spec/platform/remote-control.md#R124).
    pub(crate) fn principal_may_read_setting(
        &self,
        who: &str,
        name: &str,
    ) -> Result<(), WireError> {
        if name == crate::kmacro::LAST_KBD_MACRO {
            return Err(WireError::new(
                edom_protocol::error_kind::EFFECT_DENIED,
                format!(
                    "{} may not read {name}: it holds the owner's keystrokes",
                    crate::unicode::shown_name(who, 80)
                ),
            ));
        }
        let core_own = self
            .settings
            .core
            .get(name)
            .is_some_and(|s| s.definer.is_none());
        if !core_own && !self.setting_is_principals(name, who) {
            let (package, key) = self.split_setting_name(name);
            let its_package = !package.is_empty()
                && self.package_setting_spec(package, key).is_some()
                && self.package_is_principals(package, who);
            if !its_package {
                return Err(WireError::new(
                    edom_protocol::error_kind::EFFECT_DENIED,
                    format!(
                        "{} may not read {name}: it is the owner's, or another package's",
                        crate::unicode::shown_name(who, 80)
                    ),
                ));
            }
        }
        Ok(())
    }

    /// Answer `setting`, which [`Editor::decide`] allowed (its `Query` kind reads R59).
    pub(crate) fn setting_query(&self, buffer: BufferId, name: &str) -> Result<Value, WireError> {
        if self.settings.core.contains_key(name) {
            let value = match self.buffer(buffer) {
                Some(_) => self.setting_in(name, buffer),
                None => self.setting_value(name),
            };
            return Ok(value.unwrap_or_else(Value::nil));
        }
        let (package, key) = self.split_setting_name(name);
        if !package.is_empty() && self.package_setting_spec(package, key).is_some() {
            return Ok(self
                .package_setting(package, key)
                .unwrap_or_else(Value::nil));
        }
        Err(WireError::new(
            BAD_INPUT,
            format!("no setting {name} (M-x list-settings lists them)"),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(text: &str) -> Result<String, String> {
        parse_setting_kind(&Sexp::parse(text).unwrap()).map(|k| k.type_name())
    }

    #[test]
    fn types_as_the_lisp_writes_them() {
        for t in [
            "bool",
            "int",
            "number",
            "string",
            "path",
            "size",
            "value",
            "(choice a b)",
            "(list-of string)",
            "(list-of (list-of int))",
            "(or bool (list-of int))",
            "(cons string (list-of string))",
        ] {
            assert_eq!(kind(t).as_deref(), Ok(t), "{t}");
        }
        assert_eq!(kind("(choice \"x\" #t)").as_deref(), Ok("(choice x t)"));
        assert!(kind("float").is_err());
        assert!(kind("(choice)").is_err());
        assert!(kind("(list-of)").is_err());
        assert!(kind("(cons string)").is_err());
        assert!(kind("7").is_err());
    }

    /// A Lisp setting cannot name a program edom runs, alone or inside another type.
    // spec: input/settings-hooks-modes#R59
    #[test]
    fn program_is_not_a_lisp_setting_type() {
        for t in [
            "program",
            "(list-of program)",
            "(or bool program)",
            "(cons string program)",
        ] {
            let refused = kind(t).expect_err(t);
            assert!(refused.contains("cannot name a program"), "{t}: {refused}");
        }
    }

    #[test]
    fn interned_once() {
        assert!(std::ptr::eq(intern("my-width"), intern("my-width")));
        let a = parse_setting_kind(&Sexp::parse("(choice a b)").unwrap()).unwrap();
        let b = parse_setting_kind(&Sexp::parse("(choice a b)").unwrap()).unwrap();
        match (a, b) {
            (SettingKind::Choice(x), SettingKind::Choice(y)) => assert!(std::ptr::eq(x, y)),
            _ => unreachable!(),
        }
    }
}
