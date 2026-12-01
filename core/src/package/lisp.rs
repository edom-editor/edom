//! Lisp packages in the registry (decision 0050): packages the Lisp runtime declares with
//! `define-package` (protocol 9), listed, enabled and disabled beside the native ones.
//!
//! A Lisp package is a file the runtime loads as a package (a `#lang control` file given
//! with `--package` or loaded as an init file, or an Elisp library) that declares itself.
//! Its commands are the commands whose principal ([`crate::command::DefinedCommand::package`]) is
//! the package's `source`, the name the runtime's loader gives the file. Its code lives in
//! the runtime, so enabling and disabling happen in the core alone: disabling takes its
//! commands out of the command table, and the keys bound to them out of their layers, and
//! keeps both aside; enabling puts them back. Nothing is sent to the runtime: a command
//! the core does not have is never invoked. `reload-init` forgets the Lisp packages with
//! the rest of Lisp ([`Editor::forget_lisp`]); the new runtime declares them again, and a
//! package the owner disabled stays disabled, as a native one does.

use edom_protocol::{KeyChord, WireError};

use super::{PackageKind, PACKAGE_ERROR};
use crate::command::DefinedCommand;
use crate::editor::Editor;
use crate::minibuffer::BAD_INPUT;

/// What the runtime says of a Lisp package (`define-package`, protocol 9).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LispManifest {
    /// Its name in the registry: no spaces, not a native package's.
    pub name: String,
    /// `Lisp` (`#lang control`) or `Elisp` (an Elisp library).
    pub kind: PackageKind,
    pub version: String,
    /// One line for `list-packages`.
    pub summary: String,
    /// The packages it needs enabled, native or Lisp (decision 0043).
    pub depends: Vec<String>,
    /// The name the runtime's loader gives the file: its commands' principal.
    pub source: String,
}

/// A key bound to a command of a disabled Lisp package, kept to bind again.
#[derive(Debug, Clone)]
struct KeptBinding {
    layer: String,
    keys: Vec<KeyChord>,
    command: String,
    label: Option<String>,
}

pub(crate) struct LispEntry {
    pub(crate) manifest: LispManifest,
    pub(crate) enabled: bool,
    pub(crate) error: Option<String>,
    /// Its commands while it is disabled.
    kept: Vec<DefinedCommand>,
    kept_bindings: Vec<KeptBinding>,
    /// Its settings while it is disabled (decision 0055).
    pub(crate) kept_settings: Vec<(crate::package::SettingSpec, crate::settings::SettingDefiner)>,
}

impl LispEntry {
    /// The names of its commands, live or kept aside.
    pub(crate) fn command_names(&self, ed: &Editor) -> Vec<String> {
        let mut names: Vec<String> = ed
            .commands
            .iter()
            .filter(|(_, c)| c.package.as_deref() == Some(self.manifest.source.as_str()))
            .map(|(name, _)| name.clone())
            .chain(self.kept.iter().map(|c| c.spec.name.clone()))
            .collect();
        names.sort();
        names
    }
}

/// A package name: not empty, no spaces (an Elisp feature may hold `+` or `/`).
fn valid_name(name: &str) -> bool {
    !name.is_empty() && !name.chars().any(|c| c.is_whitespace() || c.is_control())
}

impl Editor {
    /// Register a package the Lisp runtime declared (`define-package`, protocol 9). It is
    /// enabled unless the owner disabled it or a package it needs is not enabled; then its
    /// commands, those defined already and those still to come, are kept aside. Returns
    /// whether it is enabled. Declaring again from the same source replaces the manifest.
    pub fn define_lisp_package(&mut self, mut manifest: LispManifest) -> Result<bool, WireError> {
        // A package use-package loaded is the name it was declared as, whatever it calls
        // itself (decision 0065); its version, summary and dependencies are its own.
        if manifest.source != manifest.name && self.use_packages_declares(&manifest.source) {
            manifest.name = manifest.source.clone();
        }
        let name = manifest.name.clone();
        if !valid_name(&name) {
            return Err(WireError::new(
                BAD_INPUT,
                format!("define-package: {name:?} is not a package name (no spaces)"),
            ));
        }
        if crate::principal::is_reserved_name(&name) {
            return Err(WireError::new(
                BAD_INPUT,
                format!("define-package: {name} is the name of a principal, not a package's"),
            ));
        }
        if self.packages.entries.contains_key(name.as_str()) {
            return Err(WireError::new(
                PACKAGE_ERROR,
                format!("define-package: {name} is a native package of edom"),
            ));
        }
        // A feature has one provider: a native package that stands in for it holds it
        // (spec/packages/model.md R23).
        if let Some(holder) = self.feature_provider(&name).filter(|h| *h != name) {
            return Err(WireError::new(
                PACKAGE_ERROR,
                crate::package::feature_taken(&name, &holder, &name),
            ));
        }
        if let Some(old) = self.packages.lisp.get(&name) {
            if old.manifest.source != manifest.source {
                return Err(WireError::new(
                    PACKAGE_ERROR,
                    format!(
                        "define-package: {name} is defined already, by {}",
                        old.manifest.source
                    ),
                ));
            }
        }
        let missing = self.missing_dependencies(&manifest.depends);
        let disabled_by_owner = self.packages.disabled.contains(&name);
        let enabled = missing.is_empty() && !disabled_by_owner;
        let error = (!missing.is_empty()).then(|| format!("needs {}", missing.join(", ")));
        if error.is_some() && !disabled_by_owner {
            let message = missing_message(self, &name, &missing);
            self.set_message(format!("package {name}: {message}"));
        }
        let entry = self.packages.lisp.entry(name.clone()).or_insert(LispEntry {
            manifest: manifest.clone(),
            enabled: true,
            error: None,
            kept: Vec::new(),
            kept_bindings: Vec::new(),
            kept_settings: Vec::new(),
        });
        // A program's kind is its manifest's, which the core read (decision 0193): what
        // it declares of itself does not change it.
        let kind = match entry.manifest.kind {
            PackageKind::Program => PackageKind::Program,
            _ => manifest.kind,
        };
        entry.manifest = LispManifest { kind, ..manifest };
        entry.error = error;
        entry.enabled = enabled;
        self.lisp_packages_changed();
        if enabled {
            self.lisp_bring_back(&name);
        } else {
            // Commands it defined before declaring itself go aside too.
            self.lisp_keep_aside(&name);
        }
        Ok(enabled)
    }

    /// The names in `depends` that are not enabled packages.
    fn missing_dependencies(&self, depends: &[String]) -> Vec<String> {
        depends
            .iter()
            .filter(|d| !self.packages.enabled(d))
            .cloned()
            .collect()
    }

    /// The disabled Lisp package whose source is `source`, if any.
    pub(crate) fn disabled_lisp_package_of(&self, source: &str) -> Option<String> {
        self.packages
            .lisp
            .values()
            .find(|e| !e.enabled && e.manifest.source == source)
            .map(|e| e.manifest.name.clone())
    }

    /// Keep `command` aside when its package is a disabled Lisp package; otherwise it is
    /// handed back to be defined.
    pub(crate) fn lisp_keep_command(&mut self, command: DefinedCommand) -> Option<DefinedCommand> {
        let Some(name) = command
            .package
            .as_deref()
            .and_then(|source| self.disabled_lisp_package_of(source))
        else {
            return Some(command);
        };
        self.commands.remove(&command.spec.name);
        self.note_freed(&command.spec.name, command.package.as_deref());
        let entry = self.packages.lisp.get_mut(&name).expect("found above");
        entry.kept.retain(|c| c.spec.name != command.spec.name);
        let command_name = command.spec.name.clone();
        entry.kept.push(command);
        // Keys bound to it before it came (the owner's init loads before packages) go
        // aside with it.
        self.lisp_keep_bindings_of(&name, &command_name);
        None
    }

    /// Keep the binding of `keys` in `layer` to `command` aside when `command` is kept aside
    /// for a disabled Lisp package: `true` when kept.
    pub(crate) fn lisp_keep_binding(
        &mut self,
        layer: &str,
        keys: &[KeyChord],
        command: &str,
        label: Option<&str>,
    ) -> bool {
        let Some(entry) = self
            .packages
            .lisp
            .values_mut()
            .find(|e| e.kept.iter().any(|c| c.spec.name == command))
        else {
            return false;
        };
        entry
            .kept_bindings
            .retain(|b| !(b.layer == layer && b.keys == keys));
        entry.kept_bindings.push(KeptBinding {
            layer: layer.to_owned(),
            keys: keys.to_vec(),
            command: command.to_owned(),
            label: label.map(str::to_owned),
        });
        true
    }

    /// Take the bindings of `command` out of their layers into package `name`'s keeping.
    fn lisp_keep_bindings_of(&mut self, name: &str, command: &str) {
        let mut kept = Vec::new();
        for (layer, seq) in self.keymaps.where_is(command) {
            let label = self
                .keymaps
                .label(&layer, seq.chords())
                .ok()
                .flatten()
                .map(str::to_owned);
            if self.keymaps.unbind(&layer, seq.chords()).unwrap_or(false) {
                let _ = self.keymaps.set_label(&layer, seq.chords(), None);
                kept.push(KeptBinding {
                    layer,
                    keys: seq.chords().to_vec(),
                    command: command.to_owned(),
                    label,
                });
            }
        }
        if let Some(entry) = self.packages.lisp.get_mut(name) {
            entry.kept_bindings.extend(kept);
        }
    }

    /// Take Lisp package `name`'s commands and the keys bound to them away, keeping them.
    fn lisp_keep_aside(&mut self, name: &str) {
        let Some(source) = self
            .packages
            .lisp
            .get(name)
            .map(|e| e.manifest.source.clone())
        else {
            return;
        };
        let mut names: Vec<String> = self
            .commands
            .iter()
            .filter(|(_, c)| c.package.as_deref() == Some(source.as_str()))
            .map(|(n, _)| n.clone())
            .collect();
        names.sort();
        for command in names {
            if let Some(c) = self.commands.remove(&command) {
                self.note_freed(&command, c.package.as_deref());
                if let Some(entry) = self.packages.lisp.get_mut(name) {
                    entry.kept.push(c);
                }
            }
            self.lisp_keep_bindings_of(name, &command);
        }
        self.lisp_settings_keep_aside(name);
        self.lisp_functions_keep_aside(name, &source);
    }

    /// Put Lisp package `name`'s kept commands and keys back. A key the owner bound to
    /// something else meanwhile is left as it is.
    fn lisp_bring_back(&mut self, name: &str) {
        let Some(entry) = self.packages.lisp.get_mut(name) else {
            return;
        };
        let commands = std::mem::take(&mut entry.kept);
        let bindings = std::mem::take(&mut entry.kept_bindings);
        self.lisp_settings_bring_back(name);
        self.lisp_functions_bring_back(name);
        for c in commands {
            self.commands.insert(c.spec.name.clone(), c);
        }
        for b in bindings {
            if self.keymaps.lookup_exact(&b.layer, &b.keys).is_some() {
                continue;
            }
            if self.keymaps.bind(&b.layer, &b.keys, &b.command).is_ok() {
                if let Some(label) = &b.label {
                    let _ = self.keymaps.set_label(&b.layer, &b.keys, Some(label));
                }
            }
        }
    }

    /// Enable Lisp package `name` ([`Editor::package_enable`]).
    pub(crate) fn lisp_package_enable(&mut self, name: &str) -> Result<(), WireError> {
        let Some(entry) = self.packages.lisp.get(name) else {
            return Ok(());
        };
        if entry.enabled {
            return Ok(());
        }
        let missing = self.missing_dependencies(&entry.manifest.depends.clone());
        if !missing.is_empty() {
            let message = missing_message(self, name, &missing);
            if let Some(entry) = self.packages.lisp.get_mut(name) {
                entry.error = Some(format!("needs {}", missing.join(", ")));
            }
            return Err(WireError::new(PACKAGE_ERROR, message));
        }
        if let Some(entry) = self.packages.lisp.get_mut(name) {
            entry.enabled = true;
            entry.error = None;
        }
        self.lisp_bring_back(name);
        self.lisp_packages_changed();
        Ok(())
    }

    /// Disable Lisp package `name` ([`Editor::package_disable`]); its dependents are
    /// checked by the caller.
    pub(crate) fn lisp_package_disable(&mut self, name: &str) {
        let Some(entry) = self.packages.lisp.get_mut(name) else {
            return;
        };
        if !entry.enabled {
            return;
        }
        entry.enabled = false;
        let source = entry.manifest.source.clone();
        self.lisp_keep_aside(name);
        // Its builds stop and its location lists go, as a native package's jobs do
        // (spec/packages/model.md#R30, control-library R140).
        for principal in [name.to_owned(), source] {
            self.lisp_runs_stop(Some(&principal));
            self.clear_locations(&principal);
        }
        self.lisp_packages_changed();
        // A load still out is no longer waited for: its answer binds no key and runs no
        // waiting call of a disabled package (spec/packages-system/packages.md#R89).
        self.use_package_forget_load(name);
    }

    /// Forget every Lisp package, as `reload-init` forgets the rest of Lisp.
    pub(crate) fn forget_lisp_packages(&mut self) {
        self.packages.lisp.clear();
        self.lisp_packages_changed();
    }
}

/// "helia needs lsp, which is disabled: enable it first (package-enable)".
fn missing_message(ed: &Editor, name: &str, missing: &[String]) -> String {
    let state = |dep: &str| match ed.packages.entries.contains_key(dep)
        || ed.packages.lisp.contains_key(dep)
    {
        true => "disabled",
        false => "not installed",
    };
    let what = missing
        .iter()
        .map(|dep| format!("{dep}, which is {}", state(dep)))
        .collect::<Vec<_>>()
        .join("; and ");
    format!("{name} needs {what}: enable it first (package-enable)")
}
