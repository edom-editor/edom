//! Packages: features that live outside the core and plug into it (decision 0039).
//!
//! A package is a unit the owner can enable, disable and configure by name. Today a package
//! is a Rust crate under `packages/<name>/`, compiled into edom ([`NativePackage`]); a Lisp
//! package (a file that runs `define-package`, or one `use-package` fetched) and a Wasm
//! module are the other kinds the [`Manifest`] is shaped for.
//!
//! - **The manifest** says what the owner should know before the package's code runs: its
//!   name and version, the package API it was written against ([`PACKAGE_API_VERSION`]),
//!   its settings with their types and defaults ([`SettingSpec`]), and what it needs from
//!   the capability broker: the programs it runs (its principal is
//!   [`crate::process::Principal::Core`] with the package's name, whose list holds exactly
//!   these), hosts and paths.
//! - **Enabling** runs the package's `enable`, which registers its commands, keymap layers,
//!   bindings, event subscriptions ([`Editor::add_hook`]), services ([`Editor::provide`])
//!   and state ([`Editor::set_package_state`]) through the
//!   editor's public interface. Everything registered while a package's code runs (in
//!   `enable` and in its hooks) is recorded against it.
//! - **Disabling** removes what was recorded: its commands, the layers it defined, the
//!   bindings it made in other layers (when they still run its command), its hooks, its
//!   state (dropped, which stops its threads and connections) and its programs' grants;
//!   then runs its `disable`.
//! - **Settings** are kept by package and name whether or not the package is registered or
//!   enabled yet, so an init file may set them before or after the package loads. They are
//!   checked against the manifest; the package reads them from here
//!   ([`Editor::setting`]) and is told when one changes (`on_set`), keeping no copy.

use std::any::{Any, TypeId};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use edom_protocol::{BufferId, Effect, KeyChord, Value, WireError};

use crate::browse::BackgroundWaker;
use crate::command::Command;
use crate::editor::Editor;
use crate::here;
use crate::minibuffer::BAD_INPUT;
use crate::mode_line::ModeLineJob;
use crate::process::{ProjectEnv, ProjectEnvStatus};
use crate::tree::NodeId;

mod hooks;
mod lisp;
pub mod lisp_services;
pub mod powers;
pub use crate::major_mode::{MajorMode, SPECIAL_MODE, TABULATED_LIST_MODE, TEXT_MODE};
pub mod store;
pub mod use_package;
pub use crate::mode::Mode;
pub(crate) use hooks::Hooks;
pub use hooks::{
    event, service, DefinedHook, Event, EventInfo, HookKind, HookSpec, LispHook, LispHookCall,
    Service, AFTER_CHANGE_FUNCTIONS, DEFINED_HOOKS_MAX, EVENTS, HOOK_ARGS_MAX,
};
pub use lisp::LispManifest;
pub use powers::{Access, Held, Power};
pub use use_package::{
    After, Bind, BindTarget, Declaration, DeclaredGrant, FetchedInfo, LazyCall, PackageLoad,
};

/// The version of the interface packages are written against: [`Manifest::api`]. A package
/// written against another version is listed and not enabled. 1: the first packages,
/// against all of `edom-core`; 2: packages build against the `edom-api` facade
/// (`packages/api`, decision 0041); 3: the language-server client is the `lsp` package,
/// manifests name the packages they need (decision 0043); 4: version control is the `vc`,
/// `jj` and `magit` packages, with the hooks `VcBuffer`, `VcHead` and
/// `TerminalCommandEnded`, and transient menus in the API (VC-0013); 5: the bookmarks are a
/// package, with the hooks `UrlKeywords`, `UrlCandidates` and `PreviewPlace`, and the
/// owner's secrets a service of the core (BM-0001); 6: `take_jump_back` left the API, the
/// core's `xref-go-back` going back from every package's jumps (decision 0051); 7: a
/// package reads its settings from the registry (`Editor::setting`) and is told of a change
/// by `NativePackage::on_set`, which replaced `set` (decision 0054); 8: `Hook` became typed
/// events (`Editor::add_hook::<event::E>`) and services (`Editor::provide::<service::S>`),
/// and `EvilInstalled` went: evil's layers exist before packages are enabled (decision
/// 0056); 9: the `annotate` service, prompts' categories and `Editor::candidate_annotation`:
/// the core annotates no candidates itself, the marginalia package does (decision 0058);
/// 10: commands are defined with the `Command` builder (decision 0059); 11:
/// `PackageInfo::fetched`, what `use-package` says of a package it fetched (decision 0065);
/// 12: packages are lent `edom_api::Ed`, not the editor, and the facade's builders and
/// `NativePackage` take functions of it; events', services' and modes' functions are
/// closures (decision 0090); 13: `Ed::allow_program` is gone (a package names no programs;
/// the owner does, in settings of the new kind `SettingKind::Program`, decision 0101), and
/// `Ed::unbind_key`, `Ed::bind_keymap` and `Ed::command_remapping` came (decision 0100), and
/// progress reporters with cancellation tokens (`Ed::make_progress_reporter`, decision 0102);
/// 14: `Ed::alias_layer`, Emacs's names of a package's keymaps (decision 0125), and a minor
/// mode's layer brings a layer for each input state, above the major modes' (decision 0124);
/// 15: a package's settings are read and set as `PACKAGE-NAME` (`ed.setting("helia-author")`,
/// decision 0133), `Ed::remote_control_on`, and a package's switch is a global minor mode,
/// not an `on` setting (decision 0135); 16: one capability broker, `Ed::broker` (files, the
/// network, programs, secrets, trust, grants and the waker) in place of `Ed::files`,
/// `net_access`, `process_access`, `secrets`, `background_waker`, `trust` and `may_run`
/// (decision 0147); 17: a package defines its own events and services (`Hook` and `Provide`
/// with a `NAME`, `Ed::run_hook`, `Ed::providers`), and the version control buffer's type
/// and service are `edom_vc`'s, with the core's `DefaultDirectory`, `KeepInSession` and
/// `BufferIcon` in place of `vc-buffer` (decision 0148); 18: faces are defined
/// (`Ed::define_face`, `FaceSpec`, `FaceColor`), and `FaceInfo`'s name and doc are owned
/// (decision 0149); 19: the mode line's segments (`Ed::define_mode_line_segment`,
/// `mode_line::SegmentText`, `service::ModeLineClick`), and the services `VcHead`,
/// `ServerStatus` and `DiagnosticCounts` and the types `VcHead` and `LspStatus` are gone from
/// the API (`edom_vc::VcHead`, `edom_lsp::LspStatus`; decision 0150); 20: the session's
/// facts a package reads instead of being configured by name (`Ed::noninteractive`,
/// `Ed::user_data_dir`, `Ed::init_done`, `event::AfterInit`; decision 0151); 21: input
/// methods are defined (`Ed::define_input_method`, `input_method::InputSource`), and
/// `InputMethod` is a name (`InputMethod::TEX`), not a closed enum (decision 0152); 22:
/// `service::WatchesFile`, `Metadata::modified_ns` and `TxnSource::Disk` (FILES-0016); 23:
/// `FileName` (decision 0168); 24: programs on hosts (`Ed::process_directory`,
/// `Ed::remote_root`, `Ed::find_remote_root`, `Ed::visit_file_name`, `printed_path`;
/// decision 0170); 25: `Ed::set_auto_mode` and `Ed::transient_suffix_args` (decision 0171);
/// 26: file operations on hosts (`Ed::remote_file_kind`, `remote_read_small`,
/// `remote_write_new_file`, `remote_write_file`, `remote_remove_file`) and
/// `Ed::visit_file_name_at_line` (decision 0174); 27: `Ed::acting_principal` (SEC-0166); 28:
/// `Ed::is_pdf`, `Ed::pdf_info` and `Ed::pdf_sync_forward` (TEX-0003); 29: windows fitted to
/// their buffers (`Ed::fit_window_to_buffer`, `Ed::window_split_axis`, `Ed::window_share`,
/// `Axis`; AGDA-0024); 30: `Ed::principal` and `Ed::run_command_as` (SEC-0171); 31: one
/// facade per capability (`Ed::files`, `net`, `processes`, `secrets`, `trust`, `waker`,
/// `may_run`) in place of `Ed::broker`, which goes with the `broker` module (SEC-0172); 32:
/// `Ed::advise` with every combinator, `Ed::unadvise` and `Ed::unadvise_named`, and
/// `advise_command` deprecated until 33 (decision 0185); 33: hooks every language hears
/// (`Hook`'s `DOC`, `ARGS`, `OWNER_ONLY` and `Args`, a tuple of `ToValue`s; `Ed::define_hook`;
/// `Ed::run_hook` takes the run's arguments), and `advise_command` kept, deprecated, one
/// more version (decision 0186); 34: one manifest (decision 0187): `Manifest::powers` and
/// `Manifest::power(Power)` in place of `programs`, `program_paths`, `hosts` and `paths`,
/// `Power`, `Access`; `Ed::files` and `Ed::net` return copies held to the package's
/// powers; `advise_command` kept, deprecated; 35: `advise_command` removed (decision 0194).
pub const PACKAGE_API_VERSION: u32 = 35;

/// Error kind of a request about a package that is not known or cannot be enabled.
pub const PACKAGE_ERROR: &str = "package";

/// The message refusing `other` a feature `holder` holds (spec/packages/model.md R23).
pub fn feature_taken(feature: &str, holder: &str, other: &str) -> String {
    format!(
        "{feature} is provided by {holder}. To use {other} instead, add (use-package {holder} \
         #:disabled #t) to your init."
    )
}

/// The buffer `list-packages` shows.
pub const PACKAGES_BUFFER: &str = "*Packages*";

/// The full name of setting `key` of package `package` as the Lisp writes it,
/// `PACKAGE-KEY` (decision 0133); `key` for the core's (`package` empty).
pub fn full_setting_name(package: &str, key: &str) -> String {
    if package.is_empty() {
        key.to_owned()
    } else {
        format!("{package}-{key}")
    }
}

/// The key of Lisp package `package`'s setting `full`: what follows `PACKAGE-`, or the whole
/// name for one that does not start so (an Elisp option keeps its name, decision 0133).
pub(crate) fn lisp_key<'a>(package: &str, full: &'a str) -> &'a str {
    full.strip_prefix(package)
        .and_then(|rest| rest.strip_prefix('-'))
        .filter(|key| !key.is_empty())
        .unwrap_or(full)
}

/// The type of a setting's value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingKind {
    Bool,
    Int,
    /// A number, whole (`14`) or not (`13.5`, kept as the string `"13.5"`: values have no
    /// fractions on the wire).
    Number,
    Str,
    /// A file or directory; `~/` is expanded by the package.
    Path,
    /// One of the strings listed.
    Choice(&'static [&'static str]),
    /// A size: a number of rows (`20`) or a percentage of the room there is (`"40%"`, 1 to
    /// 100).
    Size,
    /// A list whose items are all of the kind given.
    ListOf(&'static SettingKind),
    /// A value of the first of these kinds that takes it.
    Or(&'static [SettingKind]),
    /// A pair, as Lisp writes `(A . B)`: on the wire a list whose first item is the first
    /// kind's and whose rest is the second's (`(go-ts-mode "gopls" "serve")` is the pair of
    /// `go-ts-mode` and `("gopls" "serve")`), or, where the second does not take a list, a
    /// list of the two (`(rust-mode . "rust-analyzer")`), as the Lisp sends a pair.
    Cons(&'static SettingKind, &'static SettingKind),
    /// Any value: an Elisp option whose `:type` has no kind here (decision 0055).
    Any,
    /// A program: a name looked up on `PATH`, or a path. The package that declares the
    /// setting may run the program it names, as if its manifest listed it, and so may the
    /// packages [`SettingSpec::programs_for`] names; only the owner sets it (decision
    /// 0101): their init files, their commands and the session, never a package's code.
    Program,
}

impl SettingKind {
    /// `value` as this kind takes it, or `None`. Nil is not special here.
    pub fn check_value(self, value: &Value) -> Option<Value> {
        match (self, value) {
            (SettingKind::Bool, Value::Bool(_)) => Some(value.clone()),
            (SettingKind::Bool, Value::Str(s)) => match s.as_str() {
                "on" | "t" | "true" | "yes" => Some(Value::Bool(true)),
                "off" | "nil" | "false" | "no" => Some(Value::Bool(false)),
                _ => None,
            },
            (SettingKind::Bool, Value::Int(n)) if *n == 0 || *n == 1 => Some(Value::Bool(*n == 1)),
            (SettingKind::Int, Value::Int(_)) => Some(value.clone()),
            (SettingKind::Int, Value::Str(s)) => s.trim().parse().ok().map(Value::Int),
            (SettingKind::Number, Value::Int(_)) => Some(value.clone()),
            (SettingKind::Number, Value::Str(s)) => {
                let s = s.trim();
                if let Ok(n) = s.parse::<i64>() {
                    return Some(Value::Int(n));
                }
                let n: f64 = s.parse().ok()?;
                n.is_finite().then(|| Value::Str(s.to_owned()))
            }
            (SettingKind::Str | SettingKind::Path, Value::Str(_)) => Some(value.clone()),
            (SettingKind::Program, Value::Str(s)) if !s.trim().is_empty() => {
                Some(Value::Str(s.trim().to_owned()))
            }
            (SettingKind::Choice(choices), Value::Str(s)) => {
                let s = s.trim();
                choices.contains(&s).then(|| Value::Str(s.to_owned()))
            }
            (SettingKind::Choice(choices), Value::Bool(b)) => {
                // `#t` names the choice "t" where there is one, as Emacs's t.
                let name = if *b { "t" } else { "nil" };
                choices.contains(&name).then(|| Value::Str(name.to_owned()))
            }
            (SettingKind::Size, _) => size(value).map(|(n, percent)| match percent {
                true => Value::Str(format!("{n}%")),
                false => Value::Int(n),
            }),
            (SettingKind::ListOf(item), Value::List(items)) => items
                .iter()
                .map(|v| item.check_value(v))
                .collect::<Option<Vec<_>>>()
                .map(Value::List),
            (SettingKind::Or(kinds), _) => kinds.iter().find_map(|k| k.check_value(value)),
            (SettingKind::Cons(car, cdr), Value::List(items)) => {
                let (first, rest) = items.split_first()?;
                let mut out = vec![car.check_value(first)?];
                match cdr.check_value(&Value::List(rest.to_vec())) {
                    Some(Value::List(rest)) => out.extend(rest),
                    Some(other) => out.push(other),
                    None => match rest {
                        [only] => out.push(cdr.check_value(only)?),
                        _ => return None,
                    },
                }
                Some(Value::List(out))
            }
            (SettingKind::Any, _) => Some(value.clone()),
            _ => None,
        }
    }

    /// What the kind takes, as a phrase: "a path", "#t or #f".
    pub fn name(self) -> String {
        match self {
            SettingKind::Bool => "#t or #f".to_owned(),
            SettingKind::Int => "an integer".to_owned(),
            SettingKind::Number => "a number".to_owned(),
            SettingKind::Str => "a string".to_owned(),
            SettingKind::Path => "a path".to_owned(),
            SettingKind::Program => "a program (a name on PATH, or a path)".to_owned(),
            SettingKind::Choice(choices) => format!("one of {}", choices.join(", ")),
            SettingKind::Size => "a number of rows or a percentage (\"40%\")".to_owned(),
            SettingKind::ListOf(item) => format!("a list of {}", plural(&item.name())),
            SettingKind::Or(kinds) => kinds
                .iter()
                .map(|k| k.name())
                .collect::<Vec<_>>()
                .join(" or "),
            SettingKind::Cons(car, cdr) => {
                format!("a pair of {} and {}", car.name(), cdr.name())
            }
            SettingKind::Any => "any value".to_owned(),
        }
    }

    /// The kind as Lisp would write its type: `bool`, `(list-of string)`.
    pub fn type_name(self) -> String {
        match self {
            SettingKind::Bool => "bool".to_owned(),
            SettingKind::Int => "int".to_owned(),
            SettingKind::Number => "number".to_owned(),
            SettingKind::Str => "string".to_owned(),
            SettingKind::Path => "path".to_owned(),
            SettingKind::Program => "program".to_owned(),
            SettingKind::Choice(choices) => format!("(choice {})", choices.join(" ")),
            SettingKind::Size => "size".to_owned(),
            SettingKind::ListOf(item) => format!("(list-of {})", item.type_name()),
            SettingKind::Or(kinds) => format!(
                "(or {})",
                kinds
                    .iter()
                    .map(|k| k.type_name())
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
            SettingKind::Cons(car, cdr) => {
                format!("(cons {} {})", car.type_name(), cdr.type_name())
            }
            SettingKind::Any => "value".to_owned(),
        }
    }
}

impl SettingKind {
    /// Whether the empty list is a value of this kind of its own: a list, or a choice of
    /// kinds with a list among them. A package setting of such a kind set to `()` is the
    /// empty list, not unset (spec/packages/remote-control.md#R12): the owner's
    /// `(setopt remote-control-methods '())` closes every method.
    pub fn takes_empty_list(self) -> bool {
        match self {
            SettingKind::ListOf(_) => true,
            SettingKind::Or(kinds) => kinds.iter().any(|k| k.takes_empty_list()),
            _ => false,
        }
    }

    /// Whether values of this kind name programs: it is [`SettingKind::Program`] or has
    /// one inside (a list of programs, a pair of modes and a command line).
    pub fn names_programs(self) -> bool {
        match self {
            SettingKind::Program => true,
            SettingKind::ListOf(item) => item.names_programs(),
            SettingKind::Or(kinds) => kinds.iter().any(|k| k.names_programs()),
            SettingKind::Cons(car, cdr) => car.names_programs() || cdr.names_programs(),
            _ => false,
        }
    }

    /// The programs `value`, of this kind, names: its strings where the kind has a
    /// [`SettingKind::Program`], in order. `("gopls" "serve")` of the kind `(cons program
    /// (list-of string))` names `gopls` only.
    pub fn programs(self, value: &Value) -> Vec<String> {
        let mut out = Vec::new();
        self.collect_programs(value, &mut out);
        out
    }

    fn collect_programs(self, value: &Value, out: &mut Vec<String>) {
        match (self, value) {
            (SettingKind::Program, Value::Str(s)) if !s.trim().is_empty() => {
                out.push(s.trim().to_owned());
            }
            (SettingKind::ListOf(item), Value::List(items)) => {
                for v in items {
                    item.collect_programs(v, out);
                }
            }
            (SettingKind::Or(kinds), _) => {
                if let Some(kind) = kinds.iter().find(|k| k.check_value(value).is_some()) {
                    kind.collect_programs(value, out);
                }
            }
            (SettingKind::Cons(car, cdr), Value::List(items)) => {
                let Some((first, rest)) = items.split_first() else {
                    return;
                };
                car.collect_programs(first, out);
                let rest_list = Value::List(rest.to_vec());
                if cdr.check_value(&rest_list).is_some() {
                    cdr.collect_programs(&rest_list, out);
                } else if let [only] = rest {
                    cdr.collect_programs(only, out);
                }
            }
            _ => {}
        }
    }
}

/// "an integer" as items of a list: "integers".
fn plural(phrase: &str) -> String {
    let bare = phrase
        .strip_prefix("an ")
        .or_else(|| phrase.strip_prefix("a "))
        .unwrap_or(phrase);
    match bare {
        "#t or #f" => "#t or #f".to_owned(),
        _ if bare.contains(' ') => format!("items that are {phrase}"),
        _ => format!("{bare}s"),
    }
}

/// A size's number and whether it is a percentage: `20`, `"20"`, `"40%"`.
fn size(value: &Value) -> Option<(i64, bool)> {
    match value {
        Value::Int(n) if *n >= 1 => Some((*n, false)),
        Value::Str(s) => {
            let s = s.trim();
            match s.strip_suffix('%') {
                Some(p) => {
                    let p: i64 = p.trim().parse().ok()?;
                    (1..=100).contains(&p).then_some((p, true))
                }
                None => {
                    let n: i64 = s.parse().ok()?;
                    (n >= 1).then_some((n, false))
                }
            }
        }
        _ => None,
    }
}

/// Whether a setting has one value, or one for the whole editor and one for each buffer
/// that sets its own (Emacs's buffer-local variables).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingScope {
    #[default]
    Global,
    /// A buffer may have its own value (`setq-local`); the global one is the default
    /// for those that do not.
    Buffer,
}

/// One setting: a package declares its own; the core's are declared the same way.
#[derive(Debug, Clone)]
pub struct SettingSpec {
    pub name: &'static str,
    pub kind: SettingKind,
    /// The value it has until set. `Value::nil()` for "unset".
    pub default: Value,
    pub doc: &'static str,
    pub scope: SettingScope,
    /// For a setting naming programs ([`SettingKind::Program`]): other packages that may
    /// run what it names besides the one declaring it (helia's `executable` is also the
    /// `lsp` package's server).
    pub programs_for: &'static [&'static str],
    /// Only the owner sets it (an init file, `M-x customize-set-variable`): a value from a
    /// guarded package or the remote-control client is refused, as for a setting naming
    /// programs. For what says where the package sends or writes the owner's data.
    pub owner_only: bool,
}

impl SettingSpec {
    pub fn new(name: &'static str, kind: SettingKind, default: Value, doc: &'static str) -> Self {
        SettingSpec {
            name,
            kind,
            default,
            doc,
            scope: SettingScope::Global,
            programs_for: &[],
            owner_only: false,
        }
    }

    /// The same setting, the owner's alone to set ([`SettingSpec::owner_only`]).
    pub fn owner_only(self) -> Self {
        SettingSpec {
            owner_only: true,
            ..self
        }
    }

    /// The same setting, whose programs ([`SettingKind::Program`]) the packages named
    /// may run too.
    pub fn programs_for(self, packages: &'static [&'static str]) -> Self {
        SettingSpec {
            programs_for: packages,
            ..self
        }
    }

    /// Whether `value` set for this setting means "unset: the default": nil, except for a
    /// list setting, whose `()` is the empty list ([`SettingKind::takes_empty_list`]).
    pub fn is_unset(&self, value: &Value) -> bool {
        value.is_nil() && !self.kind.takes_empty_list()
    }

    /// Whether its values name programs: its kind is [`SettingKind::Program`] or has one
    /// inside ([`SettingKind::names_programs`]).
    pub fn names_programs(&self) -> bool {
        self.kind.names_programs()
    }

    /// The same setting, with a value of its own in each buffer that sets one.
    pub fn local(self) -> Self {
        SettingSpec {
            scope: SettingScope::Buffer,
            ..self
        }
    }

    /// `value` as this setting takes it: `"on"`/`"off"` and 0/1 read as booleans, a
    /// number written as a string as a number, `"40%"` as a size. Nil (unset) is taken by
    /// every kind.
    pub fn check(&self, value: &Value) -> Result<Value, String> {
        if value.is_nil() {
            return Ok(value.clone());
        }
        self.kind.check_value(value).ok_or_else(|| {
            format!(
                "{} takes {}, not {}",
                self.name,
                self.kind_name(),
                show(value)
            )
        })
    }

    /// What the setting takes, as a phrase: "a path", "#t or #f".
    pub fn kind_name(&self) -> String {
        self.kind.name()
    }
}

/// A value as the control Lisp writes it: a string as the protocol's writer writes one
/// (docs/reference/protocol.md §3), which the Lisp reads back.
pub fn show(value: &Value) -> String {
    match value {
        Value::Bool(true) => "#t".to_owned(),
        Value::Bool(false) => "#f".to_owned(),
        Value::Int(n) => n.to_string(),
        Value::Str(s) => edom_protocol::Sexp::Str(s.clone()).to_string(),
        Value::List(items) if items.is_empty() => "()".to_owned(),
        Value::List(items) => format!("({})", items.iter().map(show).collect::<Vec<_>>().join(" ")),
    }
}

/// What a package is and what it needs, known before its code runs.
#[derive(Debug, Clone)]
pub struct Manifest {
    /// Its name: lowercase, no spaces (`envrc`, `helia`). Also its principal's name.
    pub name: &'static str,
    pub version: &'static str,
    /// One line for `list-packages`.
    pub summary: &'static str,
    /// The package API it was written against ([`PACKAGE_API_VERSION`]).
    pub api: u32,
    /// Enabled when registered, unless the owner disabled it.
    pub enabled_by_default: bool,
    /// What it asks for (decision 0187, spec/packages/model.md R20, R21): the programs it
    /// runs (by file name, or by absolute path only), the files and hosts it reaches, the
    /// functions, advice, hooks and services of others it uses. The build grants them: the
    /// core holds the package to them as `Principal::Package(NAME)` ([`Power`]).
    pub powers: Vec<Power>,
    pub settings: Vec<SettingSpec>,
    /// The packages it needs enabled, by name: those whose crates it depends on
    /// (decision 0043). It is not enabled while one of them is not, and none of them can
    /// be disabled while it is enabled.
    pub depends: Vec<&'static str>,
    /// The Emacs features it stands in for, with their names it defines
    /// (spec/packages/model.md R22 to R24): at most one provider holds a feature.
    pub provides: Vec<Feature>,
    /// The name it had before it was `edom-NAME` (decision 0182): `package-enable`,
    /// `use-package` and `PACKAGE-KEY` settings still take it for one version, with a note
    /// that it is going.
    pub formerly: Option<&'static str>,
}

/// An Emacs feature (`provide`'s name) a native package stands in for, and the names of it
/// the package defines (design §8.7): its commands and keymaps, and the upstream settings
/// and hooks that are aliases of the package's own while it holds the feature.
#[derive(Debug, Clone, Default)]
pub struct Feature {
    pub name: &'static str,
    pub commands: Vec<&'static str>,
    pub keymaps: Vec<&'static str>,
    /// `(upstream, own)`, as the Lisp writes them: `("magit-diff-refine-hunk",
    /// "edom-magit-diff-refine-hunk")`.
    pub settings: Vec<(&'static str, &'static str)>,
    /// `(upstream, own)` hook names.
    pub hooks: Vec<(&'static str, &'static str)>,
    /// The upstream functions the package defines as cells of the registry under their own
    /// names (`dired-get-filename`): with the commands and keymaps, the names outside the
    /// package's prefix it may define (spec/packages/model.md#R8, decision 0197).
    pub functions: Vec<&'static str>,
}

impl Feature {
    pub fn new(name: &'static str) -> Feature {
        Feature {
            name,
            ..Feature::default()
        }
    }

    pub fn commands(mut self, names: &[&'static str]) -> Feature {
        self.commands.extend_from_slice(names);
        self
    }

    pub fn keymaps(mut self, names: &[&'static str]) -> Feature {
        self.keymaps.extend_from_slice(names);
        self
    }

    pub fn settings(mut self, pairs: &[(&'static str, &'static str)]) -> Feature {
        self.settings.extend_from_slice(pairs);
        self
    }

    pub fn hooks(mut self, pairs: &[(&'static str, &'static str)]) -> Feature {
        self.hooks.extend_from_slice(pairs);
        self
    }

    pub fn functions(mut self, names: &[&'static str]) -> Feature {
        self.functions.extend_from_slice(names);
        self
    }
}

impl Manifest {
    /// A manifest with nothing needed and no settings.
    pub fn new(name: &'static str, version: &'static str, summary: &'static str) -> Manifest {
        Manifest {
            name,
            version,
            summary,
            api: PACKAGE_API_VERSION,
            enabled_by_default: true,
            powers: Vec::new(),
            settings: Vec::new(),
            depends: Vec::new(),
            provides: Vec::new(),
            formerly: None,
        }
    }

    pub fn setting(&self, name: &str) -> Option<&SettingSpec> {
        self.settings.iter().find(|s| s.name == name)
    }

    /// It asks for `power` ([`Manifest::powers`]).
    pub fn power(mut self, power: Power) -> Manifest {
        if !self.powers.contains(&power) {
            self.powers.push(power);
        }
        self
    }

    /// The programs its powers name by file name, and those they name by absolute path
    /// (run by that path only): what its principal's list of programs starts from.
    pub fn programs(&self) -> (Vec<String>, Vec<String>) {
        let mut names = Vec::new();
        let mut paths = Vec::new();
        for power in &self.powers {
            if let Power::Grant(crate::grants::GrantKind::Process, target) = power {
                let program = crate::grants::ProgramGrant::parse(target)
                    .map_or_else(|| target.clone(), |g| g.program);
                match Path::new(&program).is_absolute() {
                    true => paths.push(program),
                    false => names.push(program),
                }
            }
        }
        (names, paths)
    }

    /// It stands in for `feature` ([`Manifest::provides`]).
    pub fn provides(mut self, feature: Feature) -> Manifest {
        self.provides.push(feature);
        self
    }

    /// Its name before it was `edom-NAME` ([`Manifest::formerly`]).
    pub fn formerly(mut self, name: &'static str) -> Manifest {
        self.formerly = Some(name);
        self
    }

    /// Its own setting that the upstream name `upstream` is an alias of, as `(KEY)`.
    fn upstream_setting(&self, upstream: &str) -> Option<&'static str> {
        self.provides
            .iter()
            .flat_map(|f| f.settings.iter())
            .find(|(up, _)| *up == upstream)
            .and_then(|(_, own)| {
                own.strip_prefix(self.name)
                    .and_then(|rest| rest.strip_prefix('-'))
            })
    }
}

/// A package compiled into edom: a crate under `packages/` hands one of these to
/// [`Editor::register_package`].
#[derive(Clone)]
pub struct NativePackage {
    pub manifest: fn() -> Manifest,
    /// Register commands, layers, hooks and state. Settings set to other than their
    /// defaults are handed over after it, through `on_set`.
    pub enable: EnableFn,
    /// Anything to do before what `enable` registered is removed (optional).
    pub disable: Option<DisableFn>,
    /// A setting changed: its new value (already checked against the manifest) is in the
    /// registry, read with [`Editor::setting`]. Called after `enable` for every setting
    /// set (not nil, which is unset) to a value other than its default, and whenever one changes while enabled. Only for
    /// what must happen at once (a file read, a thread started): a value the package uses
    /// later it reads when it uses it, and keeps no copy (decision 0054). An error refuses
    /// the value and puts the old one back.
    pub on_set: Option<OnSetFn>,
}

/// What a package does when one of its settings, named, changed.
pub type OnSetFn = Arc<dyn Fn(&mut Editor, &str) -> Result<(), WireError> + Send + Sync>;
/// What enabling a package does.
pub type EnableFn = Arc<dyn Fn(&mut Editor) -> Result<(), WireError> + Send + Sync>;
/// What disabling a package does first.
pub type DisableFn = Arc<dyn Fn(&mut Editor) + Send + Sync>;

/// A page a package offers the URL prompt: its name, URL and title (a bookmarked page).
pub type UrlCandidate = (String, String, Option<String>);

/// What a package registered, so that disabling it can take it back.
#[derive(Debug, Default, Clone)]
pub struct Record {
    pub commands: Vec<String>,
    /// The functions it defined (decision 0184).
    pub functions: Vec<String>,
    /// The minor modes it defined (decision 0057).
    pub modes: Vec<&'static str>,
    pub layers: Vec<String>,
    pub bindings: Vec<(String, Vec<KeyChord>, String)>,
    /// Keys it bound to layers: `(layer, keys, keymap)`.
    pub keymaps: Vec<(String, Vec<KeyChord>, String)>,
    /// Remappings it made: `(layer, from, to)`.
    pub remaps: Vec<(String, String, String)>,
    /// Bindings it took away, put back when it is disabled: `(layer, keys, command)`.
    pub unbound: Vec<(String, Vec<KeyChord>, String)>,
    /// Remappings it took away, put back when it is disabled: `(layer, from, to)`.
    pub unremapped: Vec<(String, String, String)>,
    states: Vec<TypeIdName>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TypeIdName(TypeId);

/// The kinds of package (decisions 0039, 0050).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageKind {
    /// A crate under `packages/`, compiled into edom.
    Native,
    /// A `#lang control` file that declares itself with `define-package` (protocol 9).
    Lisp,
    /// An Elisp library loaded through elisp-lite (docs/design/decisions/elisp-lite.md C-15).
    Elisp,
    /// A package in another language: a program its manifest names as its runtime,
    /// speaking the protocol (decision 0193). Only the core says a package is one, from
    /// its manifest; no runtime declares it.
    Program,
}

impl PackageKind {
    pub fn as_str(self) -> &'static str {
        match self {
            PackageKind::Native => "native",
            PackageKind::Lisp => "lisp",
            PackageKind::Elisp => "elisp",
            PackageKind::Program => "program",
        }
    }

    /// The kind named `name` as the protocol writes it (`native`, `lisp`, `elisp`).
    pub fn from_name(name: &str) -> Option<PackageKind> {
        match name {
            "native" => Some(PackageKind::Native),
            "lisp" => Some(PackageKind::Lisp),
            "elisp" => Some(PackageKind::Elisp),
            _ => None,
        }
    }
}

struct Entry {
    package: NativePackage,
    manifest: Manifest,
    enabled: bool,
    record: Record,
    /// Why it is not enabled, if it failed to.
    error: Option<String>,
}

/// One row of [`Editor::packages`].
#[derive(Debug, Clone)]
pub struct PackageInfo {
    pub name: String,
    pub kind: PackageKind,
    pub version: String,
    pub summary: String,
    pub enabled: bool,
    pub error: Option<String>,
    /// Each setting with its value now (the default when not set).
    pub settings: Vec<(String, Value)>,
    pub commands: Vec<String>,
    pub programs: Vec<String>,
    /// What its manifest asks for, as manifests write it (decision 0187).
    pub powers: Vec<String>,
    /// The packages it needs ([`Manifest::depends`]).
    pub depends: Vec<String>,
    /// Where a Lisp package comes from: the file its runtime loaded. `None` for a native
    /// package.
    pub source: Option<String>,
    /// For a package `use-package` fetches: its source, commit, trust and grants.
    pub fetched: Option<FetchedInfo>,
}

/// The packages and what they registered, held by the editor.
#[derive(Default)]
pub(crate) struct Packages {
    entries: BTreeMap<&'static str, Entry>,
    /// Settings by package and name, kept whether or not the package is known yet.
    pub(crate) values: BTreeMap<(String, String), Value>,
    /// Packages the owner disabled before they were registered.
    disabled: Vec<String>,
    /// The package whose code runs now: what is registered is recorded against it.
    running: Vec<&'static str>,
    pub(crate) hooks: Hooks,
    state: HashMap<TypeId, Box<dyn Any + Send + Sync>>,
    /// The packages the Lisp runtime declared (decision 0050), by name.
    pub(crate) lisp: BTreeMap<String, lisp::LispEntry>,
    /// The former names ([`Manifest::formerly`]) and old setting names said to be going
    /// this session, each said once.
    renamed_said: std::collections::BTreeSet<String>,
    /// What each enabled native package may reach through the file and network choke
    /// points ([`Held`], decision 0187), worked out when it is enabled and when a setting
    /// of it changes.
    held: HashMap<&'static str, Arc<Held>>,
}

impl Packages {
    pub(crate) fn recording(&self) -> Option<&'static str> {
        self.running.last().copied()
    }

    fn record_mut(&mut self) -> Option<&mut Record> {
        let name = self.recording()?;
        self.entries.get_mut(name).map(|e| &mut e.record)
    }

    pub(crate) fn note_command(&mut self, name: &str) {
        if let Some(record) = self.record_mut() {
            if !record.commands.iter().any(|c| c == name) {
                record.commands.push(name.to_owned());
            }
        }
    }

    pub(crate) fn note_function(&mut self, name: &str) {
        if let Some(record) = self.record_mut() {
            if !record.functions.iter().any(|f| f == name) {
                record.functions.push(name.to_owned());
            }
        }
    }

    pub(crate) fn note_mode(&mut self, name: &'static str) {
        if let Some(record) = self.record_mut() {
            if !record.modes.contains(&name) {
                record.modes.push(name);
            }
        }
    }

    pub(crate) fn note_layer(&mut self, name: &str) {
        if let Some(record) = self.record_mut() {
            record.layers.push(name.to_owned());
        }
    }

    pub(crate) fn note_binding(&mut self, layer: &str, keys: &[KeyChord], command: &str) {
        if let Some(record) = self.record_mut() {
            record
                .bindings
                .push((layer.to_owned(), keys.to_vec(), command.to_owned()));
        }
    }

    pub(crate) fn note_keymap(&mut self, layer: &str, keys: &[KeyChord], keymap: &str) {
        if let Some(record) = self.record_mut() {
            record
                .keymaps
                .push((layer.to_owned(), keys.to_vec(), keymap.to_owned()));
        }
    }

    pub(crate) fn note_remap(&mut self, layer: &str, from: &str, to: &str) {
        if let Some(record) = self.record_mut() {
            record
                .remaps
                .push((layer.to_owned(), from.to_owned(), to.to_owned()));
        }
    }

    pub(crate) fn note_unbinding(&mut self, layer: &str, keys: &[KeyChord], was: &str) {
        if let Some(record) = self.record_mut() {
            record
                .unbound
                .push((layer.to_owned(), keys.to_vec(), was.to_owned()));
        }
    }

    pub(crate) fn note_unremap(&mut self, layer: &str, from: &str, was: &str) {
        if let Some(record) = self.record_mut() {
            record
                .unremapped
                .push((layer.to_owned(), from.to_owned(), was.to_owned()));
        }
    }

    fn enabled(&self, name: &str) -> bool {
        self.entries.get(name).is_some_and(|e| e.enabled)
            || self.lisp.get(name).is_some_and(|e| e.enabled)
    }
}

impl Editor {
    // ----- registration ----------------------------------------------------------------------

    /// Make a compiled-in package known, and enable it unless its manifest or the owner
    /// says otherwise. A package of another API version is listed with the reason and not
    /// enabled. A package registered already is left as it is.
    pub fn register_package(&mut self, package: NativePackage) {
        let manifest = (package.manifest)();
        let name = manifest.name;
        if self.packages.entries.contains_key(name) {
            return;
        }
        let error = (manifest.api != PACKAGE_API_VERSION).then(|| {
            format!(
                "written for package API {}, this edom has {PACKAGE_API_VERSION}",
                manifest.api
            )
        });
        let enable = error.is_none()
            && manifest.enabled_by_default
            && !self.packages.disabled.iter().any(|d| d == name);
        self.packages.entries.insert(
            name,
            Entry {
                package,
                manifest,
                enabled: false,
                record: Record::default(),
                error,
            },
        );
        if enable {
            if let Err(e) = self.package_enable(name) {
                self.set_message(format!("package {name}: {}", e.message));
            }
        }
    }

    /// Enable `name`: run its `enable`, add its programs to its principal's list and hand
    /// it its settings. Enabling an enabled package does nothing. A package whose
    /// dependencies ([`Manifest::depends`]) are not all enabled is refused, saying which.
    pub fn package_enable(&mut self, name: &str) -> Result<(), WireError> {
        let current = self.package_current_name(name);
        let name = current.as_str();
        self.packages.disabled.retain(|d| d != name);
        if self.packages.lisp.contains_key(name) {
            return self.lisp_package_enable(name);
        }
        let entry = self.package_entry(name)?;
        if entry.enabled {
            return Ok(());
        }
        if entry.manifest.api != PACKAGE_API_VERSION {
            return Err(WireError::new(
                PACKAGE_ERROR,
                format!("{name}: {}", entry.error.clone().unwrap_or_default()),
            ));
        }
        if let Some(message) = self.feature_held_elsewhere(&entry.manifest) {
            return Err(WireError::new(PACKAGE_ERROR, message));
        }
        let missing: Vec<&'static str> = entry
            .manifest
            .depends
            .iter()
            .copied()
            .filter(|dep| !self.packages.enabled(dep))
            .collect();
        if !missing.is_empty() {
            let state = |dep: &str| match self.packages.entries.contains_key(dep) {
                true => "disabled",
                false => "not installed",
            };
            let what = missing
                .iter()
                .map(|dep| format!("{dep}, which is {}", state(dep)))
                .collect::<Vec<_>>()
                .join("; and ");
            let message = format!("{name} needs {what}: enable it first (package-enable)");
            let key = entry.manifest.name;
            if let Some(entry) = self.packages.entries.get_mut(key) {
                entry.error = Some(format!("needs {}", missing.join(", ")));
            }
            return Err(WireError::new(PACKAGE_ERROR, message));
        }
        let (key, package, manifest) = (
            entry.manifest.name,
            entry.package.clone(),
            entry.manifest.clone(),
        );
        if let Some(entry) = self.packages.entries.get_mut(key) {
            entry.enabled = true;
            entry.error = None;
            entry.record = Record::default();
        }
        self.refresh_programs(key);
        for target in self.program_borrowers(key) {
            self.refresh_programs(target);
        }
        let result = self.as_package(key, |ed| (package.enable)(ed));
        let result = result.and_then(|()| {
            for spec in &manifest.settings {
                let value = self
                    .packages
                    .values
                    .get(&(key.to_owned(), spec.name.to_owned()))
                    .cloned();
                let Some(value) = value else {
                    continue;
                };
                let value = spec
                    .check(&value)
                    .map_err(|e| WireError::new(BAD_INPUT, format!("{key}: {e}")))?;
                self.packages
                    .values
                    .insert((key.to_owned(), spec.name.to_owned()), value.clone());
                if !spec.is_unset(&value) && value != spec.default {
                    if let Some(on_set) = package.on_set.clone() {
                        self.as_package(key, |ed| on_set(ed, spec.name))?;
                    }
                }
            }
            Ok(())
        });
        if let Err(e) = &result {
            self.package_take_back(key);
            if let Some(entry) = self.packages.entries.get_mut(key) {
                entry.error = Some(e.message.clone());
            }
        }
        result
    }

    /// Disable `name`: run its `disable`, then remove its commands, layers, bindings,
    /// hooks, state and grants. Remembered for a package not registered yet. Refused,
    /// naming them, while enabled packages depend on it ([`Manifest::depends`]).
    pub fn package_disable(&mut self, name: &str) -> Result<(), WireError> {
        let current = self.package_current_name(name);
        let name = current.as_str();
        if let Some(entry) = self.packages.lisp.get(name) {
            if !entry.enabled {
                return Ok(());
            }
            self.refuse_while_needed(name)?;
            self.lisp_package_disable(name);
            if !self.packages.disabled.iter().any(|d| d == name) {
                self.packages.disabled.push(name.to_owned());
            }
            return Ok(());
        }
        let Some(entry) = self.packages.entries.get(name) else {
            if !self.packages.disabled.iter().any(|d| d == name) {
                self.packages.disabled.push(name.to_owned());
            }
            return Ok(());
        };
        if !entry.enabled {
            return Ok(());
        }
        self.refuse_while_needed(name)?;
        let (key, disable) = (entry.manifest.name, entry.package.disable.clone());
        if let Some(disable) = disable {
            self.as_package(key, |ed| disable(ed));
        }
        self.package_take_back(key);
        if !self.packages.disabled.iter().any(|d| d == name) {
            self.packages.disabled.push(name.to_owned());
        }
        Ok(())
    }

    /// Refuse to disable `name` while enabled packages need it, naming them.
    fn refuse_while_needed(&self, name: &str) -> Result<(), WireError> {
        let dependents = self.package_dependents(name);
        if dependents.is_empty() {
            return Ok(());
        }
        Err(WireError::new(
            PACKAGE_ERROR,
            format!(
                "{name} is needed by {}: disable {} first (package-disable)",
                dependents.join(", "),
                match dependents.len() {
                    1 => "it",
                    _ => "them",
                }
            ),
        ))
    }

    /// Remove what `key` registered and mark it disabled.
    fn package_take_back(&mut self, key: &'static str) {
        let Some(entry) = self.packages.entries.get_mut(key) else {
            return;
        };
        entry.enabled = false;
        let record = std::mem::take(&mut entry.record);
        // Its advice (decision 0185).
        self.native_advice_take_back(key);
        for mode in &record.modes {
            self.remove_mode(mode);
        }
        for command in &record.commands {
            self.remove_command(command);
        }
        // Its functions, unless the owner's init files redefined one (model R7).
        for function in &record.functions {
            let its = self
                .function_info(function)
                .is_some_and(|f| f.owner == crate::function::FunctionOwner::Native(key.to_owned()));
            if its {
                self.remove_function(function);
            }
        }
        for (layer, keys, command) in record.bindings.iter().rev() {
            if record.layers.contains(layer) {
                continue;
            }
            if self.keymaps.lookup_exact(layer, keys).as_deref() == Some(command.as_str()) {
                let _ = self.keymaps.unbind(layer, keys);
            }
        }
        for (layer, keys, keymap) in record.keymaps.iter().rev() {
            if !record.layers.contains(layer)
                && self.keymaps.keymap_exact(layer, keys).as_deref() == Some(keymap.as_str())
            {
                let _ = self.keymaps.unbind(layer, keys);
            }
        }
        for (layer, from, to) in record.remaps.iter().rev() {
            if !record.layers.contains(layer)
                && self.keymaps.remap_exact(layer, from).as_deref() == Some(to.as_str())
            {
                let _ = self.keymaps.unremap(layer, from);
            }
        }
        // What it took away comes back where nothing has taken its place.
        for (layer, keys, command) in record.unbound.iter().rev() {
            let free = self.keymaps.lookup_exact(layer, keys).is_none()
                && self.keymaps.keymap_exact(layer, keys).is_none();
            if free && !record.layers.contains(layer) {
                let _ = self.keymaps.bind(layer, keys, command);
            }
        }
        for (layer, from, to) in record.unremapped.iter().rev() {
            if self.keymaps.remap_exact(layer, from).is_none() && !record.layers.contains(layer) {
                let _ = self.keymaps.remap(layer, from, to);
            }
        }
        for layer in &record.layers {
            self.keymaps.remove_layer(layer);
        }
        self.packages.hooks.forget_package(key);
        self.jobs_forget_package(key);
        self.faces.forget_package(key);
        self.mode_line.segments.forget_package(key);
        self.completion_forget_package(key);
        self.input.forget_package(key);
        for TypeIdName(id) in record.states {
            self.packages.state.remove(&id);
        }
        self.grants().disallow_core(key);
        // What its manifest's powers granted goes with it (decision 0187).
        self.grants().clear_built(key);
        self.packages.held.remove(key);
        // A blanket it held (remote control's `processes`) goes too, whatever its settings
        // still say.
        self.grants()
            .set_blanket(key, std::collections::BTreeSet::new());
        // What it lent through its settings goes with it.
        for target in self.program_borrowers(key) {
            self.refresh_programs(target);
        }
    }

    /// Give package `key`'s principal what it may run, in place of what it had (decision
    /// 0101): its manifest's programs, which registering it with the editor grants (the
    /// builtin list and the front end are the owner's build), and what the settings naming
    /// programs ([`SettingKind::Program`]) of it, or of a package that lends it theirs
    /// ([`SettingSpec::programs_for`]), name as the owner set them. Nothing while it is
    /// disabled.
    fn refresh_programs(&mut self, key: &'static str) {
        self.refresh_powers(key);
        let Some(entry) = self.packages.entries.get(key) else {
            return;
        };
        if !entry.enabled {
            self.grants().disallow_core(key);
            return;
        }
        let (names, paths) = entry.manifest.programs();
        let mut programs: std::collections::BTreeSet<String> = names.into_iter().collect();
        for lender in self.packages.entries.values().filter(|e| e.enabled) {
            for spec in lender
                .manifest
                .settings
                .iter()
                .filter(|s| s.names_programs())
            {
                if lender.manifest.name != key && !spec.programs_for.contains(&key) {
                    continue;
                }
                programs.extend(self.owner_programs(lender.manifest.name, spec));
            }
        }
        self.grants().set_core(key, programs, paths);
    }

    /// Give native package `key` what its manifest's powers grant, in place of what it had
    /// (decision 0187): the registry's kinds as grants of the build, and the files and
    /// servers it may reach ([`Held`]), the setting ones from the owner's values now.
    /// Nothing while it is disabled.
    fn refresh_powers(&mut self, key: &'static str) {
        let Some(entry) = self.packages.entries.get(key) else {
            return;
        };
        if !entry.enabled {
            self.grants().clear_built(key);
            self.packages.held.remove(key);
            return;
        }
        use crate::grants::{Grant, GrantKind};
        let powers = entry.manifest.powers.clone();
        let built: std::collections::BTreeSet<Grant> = powers
            .iter()
            .filter_map(|power| match power {
                Power::Grant(kind, target)
                    if !matches!(kind, GrantKind::Process | GrantKind::Net | GrantKind::File) =>
                {
                    Some(Grant::new(key, *kind, target.clone()))
                }
                _ => None,
            })
            .collect();
        self.grants().set_built(key, built);
        let home = self.broker.files().home_dir();
        let expand = |path: &str| -> PathBuf {
            match (path.strip_prefix("~/"), &home) {
                (Some(rest), Some(home)) => home.join(rest),
                _ if path == "~" => home.clone().unwrap_or_else(|| PathBuf::from(path)),
                _ => PathBuf::from(path),
            }
        };
        let setting = |ed: &Editor, full: &str| -> Option<String> {
            let rest = full.strip_prefix(key)?.strip_prefix('-')?;
            match ed.package_setting(key, rest)? {
                Value::Str(text) if !text.is_empty() => Some(text),
                _ => None,
            }
        };
        let mut files = Vec::new();
        let mut hosts = Vec::new();
        let mut servers = Vec::new();
        for power in &powers {
            match power {
                Power::File(path, access) => files.push((expand(path), *access)),
                Power::FileSetting(name, access) => {
                    if let Some(path) = setting(self, name) {
                        let path = expand(&path);
                        if path.is_absolute() {
                            files.push((path, *access));
                        }
                    }
                }
                Power::DataDir(access) => {
                    if let Some(dir) = self.user_data_dir() {
                        files.push((dir.to_owned(), *access));
                    }
                }
                Power::Grant(GrantKind::Net, host) => hosts.push(host.clone()),
                Power::NetSetting(name) => {
                    if let Some(url) = setting(self, name).and_then(|u| url::Url::parse(&u).ok()) {
                        servers.push(url);
                    }
                }
                _ => {}
            }
        }
        self.packages
            .held
            .insert(key, Arc::new(Held::new(key, files, hosts, servers)));
    }

    /// Work every enabled native package's powers out again: the home directory or the
    /// session's directory they name changed.
    pub(crate) fn refresh_all_powers(&mut self) {
        let keys: Vec<&'static str> = self.packages.entries.keys().copied().collect();
        for key in keys {
            self.refresh_powers(key);
        }
    }

    /// What native package `package` may reach through the file and network choke points
    /// while it is enabled ([`Held`]).
    pub fn package_held(&self, package: &str) -> Option<Arc<Held>> {
        self.packages.held.get(package).cloned()
    }

    /// The manifest of native package `name`, if one is registered.
    pub fn package_manifest(&self, name: &str) -> Option<&Manifest> {
        self.packages.entries.get(name).map(|e| &e.manifest)
    }

    /// The native package whose code runs now: its `enable`, hook, service, setting
    /// handler or job, else the innermost native command running; `None` for the core's
    /// code and for Lisp's (decision 0187).
    pub fn native_package_now(&self) -> Option<&'static str> {
        self.packages.recording().or_else(|| {
            self.native_running
                .iter()
                .rev()
                .find_map(|name| self.package_of_command(name))
        })
    }

    /// The programs setting `spec` of package `package` names: its value if the owner set
    /// it, else its default. A value a package's code set names nothing.
    fn owner_programs(&self, package: &str, spec: &SettingSpec) -> Vec<String> {
        let set = self
            .packages
            .values
            .get(&(package.to_owned(), spec.name.to_owned()))
            .filter(|_| {
                self.setting_origin(package, spec.name)
                    .is_none_or(|origin| origin.is_owners())
            });
        spec.kind.programs(set.unwrap_or(&spec.default))
    }

    /// The packages whose programs `key`'s settings lend ([`SettingSpec::programs_for`]).
    fn program_borrowers(&self, key: &str) -> Vec<&'static str> {
        let Some(entry) = self.packages.entries.get(key) else {
            return Vec::new();
        };
        let mut out: Vec<&'static str> = entry
            .manifest
            .settings
            .iter()
            .filter(|s| s.names_programs())
            .flat_map(|s| s.programs_for.iter().copied())
            .collect();
        out.sort();
        out.dedup();
        out
    }

    /// Refuse a value for a setting naming programs that does not come from the owner
    /// (decision 0101): a fetched Lisp package's code, the remote-control client.
    pub(crate) fn check_program_setting(
        &self,
        what: &str,
        spec: &SettingSpec,
        origin: &crate::settings::SettingOrigin,
    ) -> Result<(), WireError> {
        if origin.is_owners() {
            return Ok(());
        }
        if spec.owner_only {
            return Err(WireError::new(
                crate::grants::NOT_GRANTED,
                format!(
                    "{what} is the owner's to set (in an init file, or with M-x \
                     customize-set-variable): not {origin}"
                ),
            ));
        }
        if !spec.names_programs() {
            return Ok(());
        }
        Err(WireError::new(
            crate::grants::NOT_GRANTED,
            format!(
                "{what} names a program edom runs, which only the owner sets (in an init \
                 file, or with M-x customize-set-variable): not {origin}"
            ),
        ))
    }

    /// Run `f` as package `key`'s code: what it registers is recorded against it.
    pub(crate) fn as_package<R>(
        &mut self,
        key: &'static str,
        f: impl FnOnce(&mut Editor) -> R,
    ) -> R {
        self.packages.running.push(key);
        let out = f(self);
        self.packages.running.pop();
        out
    }

    /// Run `f` as package `key`'s code: a job's closure ([`crate::jobs`]).
    pub(crate) fn run_as_package<R>(
        &mut self,
        key: &'static str,
        f: impl FnOnce(&mut Editor) -> R,
    ) -> R {
        self.as_package(key, f)
    }

    fn package_entry(&self, name: &str) -> Result<&Entry, WireError> {
        self.packages.entries.get(name).ok_or_else(|| {
            WireError::new(
                PACKAGE_ERROR,
                format!("No package named {name} (list-packages)"),
            )
        })
    }

    /// The enabled packages, native or Lisp, that depend on `name`, by name.
    pub fn package_dependents(&self, name: &str) -> Vec<String> {
        let native = self
            .packages
            .entries
            .values()
            .filter(|e| e.enabled && e.manifest.depends.contains(&name))
            .map(|e| e.manifest.name.to_owned());
        let lisp = self
            .packages
            .lisp
            .values()
            .filter(|e| e.enabled && e.manifest.depends.iter().any(|d| d == name))
            .map(|e| e.manifest.name.clone());
        native.chain(lisp).collect()
    }

    /// Register `packages`, each after those it depends on ([`Manifest::depends`]), so
    /// the order they are given in does not matter (spec/packages/model.md R26). A package
    /// whose dependency is neither among them nor registered already is listed with the
    /// error "NAME needs DEP, which is not in this build" and is not enabled.
    pub fn register_packages(&mut self, packages: Vec<NativePackage>) {
        let mut pending: Vec<(NativePackage, Manifest)> = packages
            .into_iter()
            .map(|p| {
                let m = (p.manifest)();
                (p, m)
            })
            .collect();
        // Those that need a package the build lacks, directly or through another of the
        // list, are taken out until none is left to take out.
        let mut missing: Vec<(NativePackage, Manifest, String)> = Vec::new();
        loop {
            let names: Vec<&'static str> = pending.iter().map(|(_, m)| m.name).collect();
            let (keep, lack): (Vec<_>, Vec<_>) = pending.into_iter().partition(|(_, manifest)| {
                manifest
                    .depends
                    .iter()
                    .all(|dep| self.packages.entries.contains_key(dep) || names.contains(dep))
            });
            pending = keep;
            if lack.is_empty() {
                break;
            }
            for (package, manifest) in lack {
                let deps: Vec<&str> = manifest
                    .depends
                    .iter()
                    .copied()
                    .filter(|dep| !self.packages.entries.contains_key(dep) && !names.contains(dep))
                    .collect();
                let deps = if deps.is_empty() {
                    manifest.depends.join(", ")
                } else {
                    deps.join(", ")
                };
                missing.push((package, manifest, deps));
            }
        }
        while !pending.is_empty() {
            let ready = pending.iter().position(|(_, m)| {
                m.depends.iter().all(|dep| {
                    self.packages.entries.contains_key(dep)
                        || !pending.iter().any(|(_, other)| other.name == *dep)
                })
            });
            // A cycle: the rest in the order given, each refused by its dependencies.
            let (package, _) = pending.remove(ready.unwrap_or(0));
            self.register_package(package);
        }
        for (package, manifest, deps) in missing {
            let name = manifest.name;
            if self.packages.entries.contains_key(name) {
                continue;
            }
            let error = format!("{name} needs {deps}, which is not in this build");
            self.packages.entries.insert(
                name,
                Entry {
                    package,
                    manifest,
                    enabled: false,
                    record: Record::default(),
                    error: Some(error),
                },
            );
        }
    }

    /// The name a package goes by now for `name` as written: `name` itself, or the
    /// `edom-NAME` of the native package that was `name` (decision 0182), which is said
    /// once a session.
    pub fn package_current_name(&mut self, name: &str) -> String {
        if self.packages.entries.contains_key(name) || self.packages.lisp.contains_key(name) {
            return name.to_owned();
        }
        let Some(new) = self
            .packages
            .entries
            .values()
            .find(|e| e.manifest.formerly == Some(name))
            .map(|e| e.manifest.name)
        else {
            return name.to_owned();
        };
        self.note_renamed(name, new);
        new.to_owned()
    }

    /// Say once a session that setting `written` is now `package`'s `key`, when it was
    /// written with the package's former name (not an upstream alias, which stays).
    pub(crate) fn note_former_setting_name(&mut self, written: &str, package: &str, key: &str) {
        let full = full_setting_name(package, key);
        if written == full {
            return;
        }
        let upstream = self
            .packages
            .entries
            .get(package)
            .is_some_and(|e| e.manifest.upstream_setting(written).is_some())
            || self.lisp_upstream_setting(written).is_some();
        if !upstream {
            self.note_renamed(written, &full);
        }
    }

    /// Say once a session that `old` is now `new`.
    pub(crate) fn note_renamed(&mut self, old: &str, new: &str) {
        if self.packages.renamed_said.insert(old.to_owned()) {
            self.set_message(format!(
                "{old} is now {new}; the old name works until the next version"
            ));
        }
    }

    /// The native package, enabled, that holds a feature `manifest` provides: the message
    /// refusing the second provider (spec/packages/model.md R23).
    fn feature_held_elsewhere(&self, manifest: &Manifest) -> Option<String> {
        manifest.provides.iter().find_map(|feature| {
            let holder = self.feature_provider(feature.name)?;
            (holder != manifest.name).then(|| feature_taken(feature.name, &holder, manifest.name))
        })
    }

    /// The package that holds `feature` now: an enabled native package that provides it,
    /// else an enabled Lisp or Elisp package of that name.
    pub fn feature_provider(&self, feature: &str) -> Option<String> {
        self.packages
            .entries
            .values()
            .find(|e| e.enabled && e.manifest.provides.iter().any(|f| f.name == feature))
            .map(|e| e.manifest.name.to_owned())
            .or_else(|| self.lisp_feature_holder(feature))
            .or_else(|| {
                self.packages
                    .lisp
                    .get(feature)
                    .filter(|e| e.enabled)
                    .map(|e| e.manifest.name.clone())
            })
    }

    /// Whether `name` is registered and enabled.
    pub fn package_enabled(&self, name: &str) -> bool {
        self.packages.enabled(name)
    }

    /// Whether `name` is a native package (compiled into edom).
    pub(crate) fn is_native_package(&self, name: &str) -> bool {
        self.packages.entries.contains_key(name)
    }

    // ----- settings --------------------------------------------------------------------------

    /// Set `key` of package `name` to `value` (nil puts the default back). Kept whether or
    /// not the package is known; checked against its manifest when it is, and handed to
    /// it at once when it is enabled. The package `""` is the core: `key` is one of its
    /// settings ([`Editor::set_setting`]).
    pub fn package_set(&mut self, name: &str, key: &str, value: Value) -> Result<(), WireError> {
        self.package_set_at(name, key, value, None)
    }

    /// [`Editor::package_set`], saying where in the Lisp it was set (`file:line`), which
    /// the record of where it came from keeps ([`Editor::setting_origin`]).
    pub fn package_set_at(
        &mut self,
        name: &str,
        key: &str,
        value: Value,
        at: Option<String>,
    ) -> Result<(), WireError> {
        // A native package's former name (decision 0182) names it still, with a note.
        let current = self.package_current_name(name);
        let name = current.as_str();
        if name.is_empty() {
            let (package, rest) = self.split_setting_name(key);
            if !package.is_empty() {
                let (package, rest) = (package.to_owned(), rest.to_owned());
                self.note_former_setting_name(key, &package, &rest);
                return self.package_set_at(&package, &rest, value, at);
            }
            let origin = self.setting_origin_now(at);
            return self.set_setting_from(key, value, origin);
        }
        let origin = self.setting_origin_now(at);
        // Remote control's settings (its grants, whether it may read) say what a client
        // may do: the owner's alone, never the client's or a guarded package's, whatever
        // command or prompt carries the value (SEC-0104).
        if name == crate::remote_control::REMOTE_CONTROL && !origin.is_owners() {
            return Err(WireError::new(
                crate::grants::NOT_GRANTED,
                format!(
                    "{} is the owner's to set (in an init file, or with M-x package-set): \
                     not {origin}",
                    full_setting_name(name, key)
                ),
            ));
        }
        // A setting the Lisp defined lives with the core's (decision 0055).
        if let Some(full) = self.lisp_setting_of(name, key) {
            return self.set_setting_from(full, value, origin);
        }
        let spec = self
            .packages
            .entries
            .get(name)
            .and_then(|e| e.manifest.setting(key).cloned());
        let unset = spec
            .as_ref()
            .map_or(value.is_nil(), |spec| spec.is_unset(&value));
        if let Some(spec) = &spec {
            self.check_program_setting(&full_setting_name(name, key), spec, &origin)?;
        }
        self.package_set_value(name, key, value)?;
        self.note_setting_origin(name, key, (!unset).then_some(origin));
        if let Some(spec) = spec.filter(SettingSpec::names_programs) {
            if let Some(owner) = self.packages.entries.get(name).map(|e| e.manifest.name) {
                self.refresh_programs(owner);
                for target in spec.programs_for {
                    self.refresh_programs(target);
                }
            }
        }
        Ok(())
    }

    fn package_set_value(&mut self, name: &str, key: &str, value: Value) -> Result<(), WireError> {
        let found = self
            .packages
            .entries
            .get(name)
            .map(|e| (e.manifest.clone(), e.enabled, e.package.on_set.clone()));
        let Some((manifest, enabled, on_set)) = found else {
            // A package not loaded yet, or a Lisp package whose setting is not defined
            // (yet, or while it is disabled): kept, and checked when it is defined.
            self.packages
                .values
                .insert((name.to_owned(), key.to_owned()), value);
            return Ok(());
        };
        let spec = manifest.setting(key).ok_or_else(|| {
            WireError::new(
                BAD_INPUT,
                format!(
                    "{name} has no setting {key}; it has: {}",
                    manifest
                        .settings
                        .iter()
                        .map(|s| s.name)
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            )
        })?;
        let value = spec
            .check(&value)
            .map_err(|e| WireError::new(BAD_INPUT, format!("{name}: {e}")))?;
        let slot = (name.to_owned(), key.to_owned());
        let old = self.packages.values.insert(slot.clone(), value);
        // A file or server a power names by this setting follows it, before the package
        // hears of the change (decision 0187).
        let full = full_setting_name(manifest.name, key);
        let names_it = manifest
            .powers
            .iter()
            .any(|p| matches!(p, Power::FileSetting(s, _) | Power::NetSetting(s) if *s == full));
        if names_it {
            self.refresh_powers(manifest.name);
        }
        if enabled {
            if let Some(on_set) = on_set {
                let spec_name = spec.name;
                if let Err(e) = self.as_package(manifest.name, |ed| on_set(ed, spec_name)) {
                    // Refused: the old value is put back, as the package last saw it.
                    match old {
                        Some(old) => self.packages.values.insert(slot, old),
                        None => self.packages.values.remove(&slot),
                    };
                    if names_it {
                        self.refresh_powers(manifest.name);
                    }
                    return Err(e);
                }
            }
        }
        Ok(())
    }

    /// Put package `name`'s setting `key` back to its default: what `reload-init` does to
    /// a setting the init files no longer set. For a list setting this is not
    /// [`Editor::package_set`] of `()`, which is the empty list
    /// ([`SettingSpec::is_unset`]).
    pub(crate) fn package_unset(&mut self, name: &str, key: &str) -> Result<(), WireError> {
        let found = self.packages.entries.get(name).map(|e| {
            (
                e.manifest.name,
                e.enabled,
                e.package.on_set.clone(),
                e.manifest.setting(key).map(|s| s.name),
            )
        });
        let slot = (name.to_owned(), key.to_owned());
        let old = self.packages.values.remove(&slot);
        if let Some((package, true, Some(on_set), Some(spec_name))) = found {
            if let Err(e) = self.as_package(package, |ed| on_set(ed, spec_name)) {
                if let Some(old) = old {
                    self.packages.values.insert(slot, old);
                }
                return Err(e);
            }
        }
        self.note_setting_origin(name, key, None);
        Ok(())
    }

    /// Whether package `name`'s native setting `key` takes `()` as the empty list.
    pub(crate) fn package_setting_takes_empty_list(&self, name: &str, key: &str) -> bool {
        self.lisp_setting_of(name, key).is_none()
            && self
                .packages
                .entries
                .get(name)
                .and_then(|e| e.manifest.setting(key))
                .is_some_and(|s| s.kind.takes_empty_list())
    }

    /// The value of `key` of package `name`: what was set, else the manifest's default.
    /// The package `""` is the core ([`Editor::setting_value`]).
    pub fn package_setting(&self, name: &str, key: &str) -> Option<Value> {
        if name.is_empty() {
            let (package, rest) = self.split_setting_name(key);
            if !package.is_empty() {
                return self.package_setting(package, rest);
            }
            return self.setting_value(key);
        }
        if let Some(full) = self.lisp_setting_of(name, key) {
            return self.setting_value(full);
        }
        let entry = self.packages.entries.get(name);
        let spec = entry.and_then(|e| e.manifest.setting(key));
        // A list setting's `()` is the empty list, every other's nil is unset (R12 of
        // spec/packages/remote-control.md).
        let set = self
            .packages
            .values
            .get(&(name.to_owned(), key.to_owned()))
            .filter(|v| spec.map_or(!v.is_nil(), |spec| !spec.is_unset(v)));
        match (set, entry) {
            (Some(value), _) => Some(value.clone()),
            (None, Some(entry)) => entry.manifest.setting(key).map(|s| s.default.clone()),
            (None, None) => None,
        }
    }

    /// What package `name`'s manifest declares about its setting `key`.
    pub fn package_setting_spec(&self, name: &str, key: &str) -> Option<SettingSpec> {
        if name.is_empty() {
            let (package, rest) = self.split_setting_name(key);
            if !package.is_empty() {
                return self.package_setting_spec(package, rest);
            }
            return self.setting_spec(key);
        }
        if let Some(full) = self.lisp_setting_of(name, key) {
            return self.setting_spec(full);
        }
        let entry = self.packages.entries.get(name)?;
        entry.manifest.setting(key).cloned()
    }

    /// The package and key of setting `name` as the Lisp writes it, `PACKAGE-KEY` (Emacs's
    /// names, decision 0133: `helia-author` is helia's `author`): the longest package name
    /// it starts with, native, Lisp or declared with `use-package`, preferring a package
    /// that has the key. `("", name)` for a setting of the core, one the Lisp defined, or
    /// a name of no package.
    pub fn split_setting_name<'a>(&'a self, name: &'a str) -> (&'a str, &'a str) {
        if self.settings.core.contains_key(name) {
            return ("", name);
        }
        // An upstream name a native package maps onto its own setting (design §8.7), or a
        // setting under the package's former name (decision 0182).
        for entry in self.packages.entries.values() {
            if let Some(key) = entry.manifest.upstream_setting(name) {
                return (entry.manifest.name, key);
            }
            let former = entry.manifest.formerly.and_then(|old| {
                name.strip_prefix(old)
                    .and_then(|rest| rest.strip_prefix('-'))
                    .filter(|key| entry.manifest.setting(key).is_some())
            });
            if let Some(key) = former {
                return (entry.manifest.name, key);
            }
        }
        // One a Lisp package's manifest maps onto its own (`#:provides`, decision 0191).
        if let Some((package, own)) = self.lisp_upstream_setting(name) {
            if let Some(key) = own
                .strip_prefix(package)
                .and_then(|rest| rest.strip_prefix('-'))
                .filter(|key| !key.is_empty())
            {
                return (package, key);
            }
        }
        let mut best: Option<(&str, &str, bool)> = None;
        let candidates = self
            .packages
            .entries
            .keys()
            .copied()
            .chain(self.packages.lisp.keys().map(String::as_str))
            .chain(self.use_packages_declared());
        for package in candidates {
            let Some(key) = name
                .strip_prefix(package)
                .and_then(|rest| rest.strip_prefix('-'))
                .filter(|key| !key.is_empty())
            else {
                continue;
            };
            let has = self
                .packages
                .entries
                .get(package)
                .is_some_and(|e| e.manifest.setting(key).is_some());
            let better = match best {
                None => true,
                Some((p, _, had)) => (has && !had) || (has == had && package.len() > p.len()),
            };
            if better {
                best = Some((package, key, has));
            }
        }
        match best {
            Some((package, key, _)) => (package, key),
            None => ("", name),
        }
    }

    /// Every registered package, native and Lisp, by name.
    pub fn packages(&self) -> Vec<PackageInfo> {
        let mut all: Vec<PackageInfo> = self
            .packages
            .entries
            .values()
            .map(|e| PackageInfo {
                name: e.manifest.name.to_owned(),
                kind: PackageKind::Native,
                version: e.manifest.version.to_owned(),
                summary: e.manifest.summary.to_owned(),
                enabled: e.enabled,
                error: e.error.clone(),
                settings: e
                    .manifest
                    .settings
                    .iter()
                    .map(|s| {
                        let value = self
                            .package_setting(e.manifest.name, s.name)
                            .unwrap_or_else(Value::nil);
                        (s.name.to_owned(), value)
                    })
                    .collect(),
                commands: e.record.commands.clone(),
                programs: {
                    let (names, paths) = e.manifest.programs();
                    names.into_iter().chain(paths).collect()
                },
                powers: e.manifest.powers.iter().map(Power::written).collect(),
                depends: e.manifest.depends.iter().map(|d| (*d).to_owned()).collect(),
                source: None,
                fetched: None,
            })
            .collect();
        all.extend(self.packages.lisp.values().map(|e| {
            PackageInfo {
                name: e.manifest.name.clone(),
                kind: e.manifest.kind,
                version: e.manifest.version.clone(),
                summary: e.manifest.summary.clone(),
                enabled: e.enabled,
                error: e.error.clone(),
                settings: self
                    .lisp_settings_of(&e.manifest.name)
                    .into_iter()
                    .map(|full| {
                        let key = lisp_key(&e.manifest.name, full).to_owned();
                        (key, self.setting_value(full).unwrap_or_else(Value::nil))
                    })
                    .collect(),
                commands: e.command_names(self),
                programs: Vec::new(),
                powers: Vec::new(),
                depends: e.manifest.depends.clone(),
                source: Some(e.manifest.source.clone()),
                fetched: self.fetched_info(&e.manifest.name),
            }
        }));
        all.sort_by(|a, b| a.name.cmp(&b.name));
        all
    }

    /// The package that registered `command`, if a package did.
    pub fn package_of_command(&self, command: &str) -> Option<&'static str> {
        self.packages
            .entries
            .values()
            .find(|e| e.record.commands.iter().any(|c| c == command))
            .map(|e| e.manifest.name)
    }

    // ----- hooks and state -------------------------------------------------------------------

    /// Keep `state` for the package whose code runs now, one value per type. It is
    /// dropped when the package is disabled.
    pub fn set_package_state<T: Any + Send + Sync>(&mut self, state: T) {
        let id = TypeId::of::<T>();
        if let Some(record) = self.packages.record_mut() {
            if !record.states.contains(&TypeIdName(id)) {
                record.states.push(TypeIdName(id));
            }
        }
        self.packages.state.insert(id, Box::new(state));
    }

    /// The state of type `T` a package keeps, if any.
    pub fn package_state<T: Any + Send + Sync>(&self) -> Option<&T> {
        self.packages
            .state
            .get(&TypeId::of::<T>())
            .and_then(|b| b.downcast_ref())
    }

    /// The state of type `T` a package keeps, made with its default first if there is none
    /// (spec/packages/model.md#R36).
    pub fn package_state_or_default<T: Any + Send + Sync + Default>(&mut self) -> &mut T {
        if self.package_state::<T>().is_none() {
            self.set_package_state(T::default());
        }
        self.package_state_mut::<T>().expect("just set")
    }

    /// The state of type `T` a package keeps, if any, to change.
    pub fn package_state_mut<T: Any + Send + Sync>(&mut self) -> Option<&mut T> {
        self.packages
            .state
            .get_mut(&TypeId::of::<T>())
            .and_then(|b| b.downcast_mut())
    }

    /// After a command, or a batch of edits outside one. `lisp` says the Lisp made it (a
    /// command a Lisp command or a hook's function ran, a Lisp batch): it is part of what
    /// the Lisp is doing, so Lisp's `post-command-hook` does not hear it; the host runs that
    /// once the Lisp command a key started has ended ([`Editor::lisp_command_ended`]), as
    /// Emacs runs it after each command of the command loop and not after those a hook
    /// function calls (decision 0121).
    pub(crate) fn packages_after_command(&mut self, lisp: bool) {
        // The windows as they are now against what the last command left: a window split
        // off or deleted, another selected.
        let windows = (self.windows(), self.selected_window());
        let seen = std::mem::replace(&mut self.packages.hooks.windows_seen, windows.clone());
        if seen.0 != windows.0 && !seen.0.is_empty() {
            self.window_configuration_changed();
        }
        if seen.1 != windows.1 && !seen.0.is_empty() {
            self.window_selection_changed();
        }
        let typed = self.completion_after_command();
        match lisp {
            false => self.run_hook::<event::PostCommand>(Vec::new(), |ed, f| f(ed)),
            true => {
                for (name, f) in self.hooks_of::<event::PostCommand>() {
                    self.as_package(name, |ed| f(ed));
                }
            }
        }
        self.completion_after_packages(typed);
    }

    /// Before a command the owner runs (a key, `M-x`, a prompt's answer): not one a Lisp
    /// command or a hook's function runs, which is part of that one (decision 0121).
    pub(crate) fn packages_before_command(&mut self) {
        self.run_hook::<event::PreCommand>(Vec::new(), |ed, f| f(ed));
    }

    /// A Lisp command a key or `M-x` ran has ended: Lisp's `post-command-hook` runs.
    pub fn lisp_command_ended(&mut self) {
        self.queue_lisp_hook(<event::PostCommand as Event>::NAME, Vec::new());
    }

    pub(crate) fn packages_after_batch(&mut self) {
        let typed = self.completion_after_command();
        self.run_hook::<event::AfterLispBatch>(Vec::new(), |ed, f| f(ed));
        self.completion_after_packages(typed);
    }

    pub(crate) fn packages_poll(&mut self) -> bool {
        let mut changed = false;
        for (name, f) in self.hooks_of::<event::BackgroundPoll>() {
            changed |= self.as_package(name, |ed| f(ed));
        }
        changed
    }

    pub(crate) fn packages_waker(&mut self, waker: &BackgroundWaker) {
        for (name, f) in self.hooks_of::<event::Waker>() {
            self.as_package(name, |ed| f(ed, waker));
        }
    }

    pub(crate) fn packages_buffer_removed(&mut self, buffer: BufferId) {
        self.run_hook::<event::KillBuffer>(vec![int(buffer)], |ed, f| f(ed, buffer));
    }

    pub(crate) fn packages_file_visited(&mut self, buffer: BufferId) {
        self.run_hook::<event::VisitFile>(vec![int(buffer)], |ed, f| f(ed, buffer));
    }

    pub(crate) fn packages_file_mode(&mut self, buffer: BufferId, path: &Path) {
        let args = vec![int(buffer), Value::Str(path.to_string_lossy().into_owned())];
        self.run_hook::<event::AutoMode>(args, |ed, f| f(ed, buffer, path));
    }

    pub(crate) fn packages_file_opened(&mut self, buffer: BufferId) {
        self.run_hook::<event::FindFile>(vec![int(buffer)], |ed, f| f(ed, buffer));
    }

    pub(crate) fn packages_file_moved(&mut self, buffer: BufferId) {
        self.run_hook::<event::RenameFile>(vec![int(buffer)], |ed, f| f(ed, buffer));
    }

    pub(crate) fn packages_save(&mut self, buffer: BufferId) -> Option<Result<(), WireError>> {
        for (name, f) in self.providers_of::<service::Save>() {
            if let Some(result) = self.as_package(name, |ed| f(ed, buffer)) {
                return Some(result);
            }
        }
        None
    }

    pub(crate) fn packages_written(&mut self, buffer: BufferId) {
        self.run_hook::<event::AfterWrite>(vec![int(buffer)], |ed, f| f(ed, buffer));
    }

    pub(crate) fn packages_after_save(&mut self, buffer: BufferId) {
        self.run_hook::<event::AfterSave>(vec![int(buffer)], |ed, f| f(ed, buffer));
    }

    pub(crate) fn packages_trust_changed(&mut self) {
        self.run_hook::<event::TrustChanged>(Vec::new(), |ed, f| f(ed));
    }

    pub(crate) fn packages_trust_declined(&mut self, root: &Path) {
        let args = vec![Value::Str(root.to_string_lossy().into_owned())];
        self.run_hook::<event::TrustDeclined>(args, |ed, f| f(ed, root));
    }

    /// The project environment provider says the environment of `root` changed
    /// ([`event::ProjectEnvChanged`]).
    pub fn project_env_changed(&mut self, root: &Path) {
        let args = vec![Value::Str(root.to_string_lossy().into_owned())];
        self.run_hook::<event::ProjectEnvChanged>(args, |ed, f| f(ed, root));
    }

    /// The project environment provider finished computing an environment
    /// ([`event::ProjectEnvReady`]).
    pub fn project_env_ready(&mut self) {
        self.run_hook::<event::ProjectEnvReady>(Vec::new(), |ed, f| f(ed));
    }

    pub(crate) fn packages_question_pending(&self) -> bool {
        self.providers_of::<service::Questions>()
            .into_iter()
            .any(|(_, asker)| (asker.pending)(self))
    }

    pub(crate) fn packages_ask_next(&mut self) {
        for (name, asker) in self.providers_of::<service::Questions>() {
            self.as_package(name, |ed| (asker.ask)(ed));
        }
    }

    pub(crate) fn packages_hold_quit(&self) -> bool {
        self.providers_of::<service::HoldQuit>()
            .into_iter()
            .any(|(_, f)| f(self))
            || self.pushed_hold_quit()
    }

    pub(crate) fn packages_buffer_job(&self, buffer: BufferId) -> Option<ModeLineJob> {
        self.providers_of::<service::BufferJob>()
            .into_iter()
            .find_map(|(_, f)| f(self, buffer))
    }

    pub(crate) fn packages_mode_name(&self, buffer: BufferId) -> Option<&'static str> {
        self.providers_of::<service::ModeName>()
            .into_iter()
            .find_map(|(_, f)| f(self, buffer))
    }

    /// Whether a package's context layer `base` applies in `buffer`: `None` when no
    /// package owns the layer.
    pub(crate) fn packages_focus_layer(&self, base: &str, buffer: BufferId) -> Option<bool> {
        self.providers_of::<service::FocusLayer>()
            .into_iter()
            .find_map(|(_, f)| f(self, base, buffer))
    }

    /// The directory `buffer` shows, when a package's buffer shows one (a dired listing).
    pub fn directory_shown(&self, buffer: BufferId) -> Option<PathBuf> {
        self.providers_of::<service::Directory>()
            .into_iter()
            .find_map(|(_, f)| f(self, buffer))
    }

    /// A buffer of workspace `workspace` showing directory `dir`, made or listed again by
    /// the package that shows directories (dired). It does not become current.
    pub(crate) fn directory_buffer_in(
        &mut self,
        workspace: NodeId,
        dir: &Path,
    ) -> Result<BufferId, WireError> {
        // A directory on a host is listed over its connection, by the core
        // (spec/platform/remote-files.md#R83); no package sees its name as a path.
        if let Some(name) = self.remote_target(dir)? {
            return self.remote_dired_in(workspace, &name, None);
        }
        for (name, f) in self.providers_of::<service::OpenDirectory>() {
            if let Some(result) = self.as_package(name, |ed| f(ed, workspace, dir)) {
                return result;
            }
        }
        Err(WireError::new(
            crate::files::FILE_ERROR,
            format!(
                "{} is a directory, and no package shows directories",
                self.abbreviate_path(dir)
            ),
        ))
    }

    /// Show directory `dir` in the current workspace, made current: what find-file does
    /// with a directory. The package that shows directories (dired) lists it.
    pub fn open_directory(&mut self, dir: &Path) -> Result<BufferId, WireError> {
        let id = self.directory_buffer_in(self.current_workspace(), dir)?;
        self.switch_to_buffer(id)?;
        Ok(id)
    }

    pub(crate) fn packages_revert(&mut self, buffer: BufferId) -> Option<Result<(), WireError>> {
        for (name, f) in self.providers_of::<service::Revert>() {
            if let Some(result) = self.as_package(name, |ed| f(ed, buffer)) {
                return Some(result);
            }
        }
        None
    }

    /// Whether a package watches the file `buffer` visits itself (helia's sync replica,
    /// [`service::WatchesFile`]).
    /// The file of `buffer`, which a package watches, changed on disk (`Some`: what it
    /// holds now) or is gone ([`event::FileChangedOnDisk`]).
    pub(crate) fn packages_file_changed(&mut self, buffer: BufferId, text: Option<&str>) {
        self.run_hook::<event::FileChangedOnDisk>(vec![int(buffer)], |ed, f| f(ed, buffer, text));
    }

    pub(crate) fn packages_watches_file(&self, buffer: BufferId) -> bool {
        self.providers_of::<service::WatchesFile>()
            .into_iter()
            .any(|(_, f)| f(self, buffer))
    }

    pub(crate) fn packages_exported(&mut self, buffer: BufferId) {
        self.run_hook::<event::AfterExport>(vec![int(buffer)], |ed, f| f(ed, buffer));
    }

    pub(crate) fn packages_export_busy(&self, buffer: BufferId) -> Option<String> {
        self.providers_of::<service::ExportBusy>()
            .into_iter()
            .find_map(|(_, f)| f(self, buffer))
    }

    /// Say that a command moved, copied, made or deleted files: views of directories
    /// (dired's) read them again.
    pub fn files_changed(&mut self) {
        self.run_hook::<event::FilesChanged>(Vec::new(), |ed, f| f(ed));
    }

    /// The windows of a workspace changed: `window-configuration-change-hook`.
    pub(crate) fn window_configuration_changed(&mut self) {
        self.run_hook::<event::WindowConfigurationChange>(Vec::new(), |ed, f| f(ed));
    }

    /// Another window was selected: `window-selection-change-functions`.
    pub(crate) fn window_selection_changed(&mut self) {
        self.run_hook::<event::WindowSelectionChange>(Vec::new(), |ed, f| f(ed));
    }

    /// A frame got the focus: `focus-in-hook`.
    /// The host gave the keyboard back to the frame that was focused already (edom became
    /// the active application again): `focus-in-hook` runs and files are looked at, as when
    /// another frame is focused (spec/input/settings-hooks-modes.md#R86).
    pub fn focus_returned(&mut self) {
        self.frame_focused();
    }

    pub(crate) fn frame_focused(&mut self) {
        // Files edited elsewhere while edom was in the background are looked at now, not
        // at the next interval (FILES-0016).
        self.auto_revert_check_soon();
        self.run_hook::<event::FocusIn>(Vec::new(), |ed, f| f(ed));
    }

    /// The default directory of `buffer` as the package whose buffer it is says
    /// ([`service::DefaultDirectory`]).
    pub(crate) fn packages_default_directory(&self, buffer: BufferId) -> Option<PathBuf> {
        self.providers_of::<service::DefaultDirectory>()
            .into_iter()
            .find_map(|(_, f)| f(self, buffer))
            .or_else(|| self.pushed_default_directory(buffer))
    }

    /// Whether sessions keep `buffer`, as the package whose buffer it is says
    /// ([`service::KeepInSession`]): `None` when no package says.
    pub(crate) fn packages_keep_in_session(&self, buffer: BufferId) -> Option<bool> {
        self.providers_of::<service::KeepInSession>()
            .into_iter()
            .find_map(|(_, f)| f(self, buffer))
            .or_else(|| self.pushed_flag("keep-in-session", Some(buffer)))
    }

    /// The shape of the icon of `buffer`, as the package whose buffer it is says
    /// ([`service::BufferIcon`]).
    pub fn buffer_icon(&self, buffer: BufferId) -> Option<&'static str> {
        self.providers_of::<service::BufferIcon>()
            .into_iter()
            .find_map(|(_, f)| f(self, buffer))
            .or_else(|| self.pushed_text("buffer-icon", buffer))
    }

    /// The URL keywords packages give ([`service::UrlKeywords`]), in their order.
    pub fn url_keywords(&self) -> Vec<(String, String)> {
        let mut all: Vec<(String, String)> = self
            .providers_of::<service::UrlKeywords>()
            .into_iter()
            .flat_map(|(_, f)| f(self))
            .collect();
        all.extend(self.pushed_url_keywords());
        all
    }

    /// The pages packages offer the URL prompt ([`service::UrlCandidates`]).
    pub fn url_candidates(&self) -> Vec<UrlCandidate> {
        let mut all: Vec<UrlCandidate> = self
            .providers_of::<service::UrlCandidates>()
            .into_iter()
            .flat_map(|(_, f)| f(self))
            .collect();
        all.extend(self.pushed_url_candidates());
        all
    }

    /// Where a candidate named `name` of a prompt of `category` goes, for its preview, as
    /// a package says ([`service::PreviewPlace`]).
    pub fn preview_place(
        &self,
        category: crate::minibuffer::Category,
        name: &str,
    ) -> Option<(PathBuf, usize)> {
        self.providers_of::<service::PreviewPlace>()
            .into_iter()
            .find_map(|(_, f)| f(self, &category, name))
    }

    /// Keep the owner's secrets in `secrets` from now on ([`crate::secrets`]).
    pub fn set_secrets(&mut self, secrets: std::sync::Arc<dyn crate::secrets::Secrets>) {
        self.broker.set_secrets(secrets);
    }

    pub(crate) fn packages_terminal_command_ended(&mut self, buffer: BufferId) {
        self.run_hook::<event::TerminalCommandEnd>(vec![int(buffer)], |ed, f| f(ed, buffer));
    }

    /// Whether some package owns the context layer `base`.
    pub(crate) fn packages_own_layer(&self, base: &str) -> bool {
        self.packages_focus_layer(base, BufferId::MAX).is_some()
    }

    // ----- services packages use ---------------------------------------------------------------

    /// The capability broker ([`crate::broker`]): every file, fetch, program and secret
    /// goes through it, the core's and the packages' alike.
    pub fn broker(&self) -> &crate::broker::Broker {
        &self.broker
    }

    /// Every buffer of the tree, in tree order.
    pub fn tree_buffers(&self) -> impl Iterator<Item = &crate::Buffer> {
        self.tree.buffers()
    }

    /// A buffer to change outside the transaction log: only for buffers a package draws
    /// itself (a list, a reader, a log), which keep no undo, and for a visited buffer's
    /// saved state. Call [`Editor::note_buffer_text`] after changing its text. Text the
    /// owner edits goes through transactions ([`Editor::apply_ops`]) instead.
    pub fn buffer_raw_mut(&mut self, buffer: BufferId) -> Option<&mut crate::Buffer> {
        self.tree.buffer_mut(buffer)
    }

    /// Say that the text of `buffer` was changed through [`Editor::buffer_raw_mut`]: the
    /// projections and the windows showing it are brought up to date.
    pub fn note_buffer_text(&mut self, buffer: BufferId) {
        self.tree.note_text(buffer);
    }

    /// Give every program the core starts the environment `provider` computes for its
    /// directory (`Some`), or stop (`None`): the envrc package's direnv.
    pub fn set_project_env_provider(&mut self, provider: Option<Arc<dyn ProjectEnv>>) {
        self.broker.set_project_envs(provider);
    }

    /// Whether a package gives project environments ([`Editor::set_project_env_provider`]).
    pub fn project_env_on(&self) -> bool {
        self.broker.processes().project_envs().is_some()
    }

    /// The state of the environment of `buffer`'s directory, for its mode line: `None`
    /// when project environments are off, no `.envrc` governs the directory, direnv is not
    /// installed or nothing has asked for it yet.
    pub fn project_env_status(&self, buffer: BufferId) -> Option<ProjectEnvStatus> {
        self.project_env_status_in(&self.default_directory(buffer))
    }

    /// The state of the environment of `dir` ([`Editor::project_env_status`]).
    pub fn project_env_status_in(&self, dir: &Path) -> Option<ProjectEnvStatus> {
        self.broker.processes().project_envs()?.status(dir)
    }

    /// Have the environment of `dir` computed in the background if it is not known or is
    /// out of date. Returns at once.
    pub fn prepare_project_env(&self, dir: &Path) {
        let access = self.broker.processes();
        if let Some(envs) = access.project_envs() {
            let _ = envs.env_for(dir, None, &access.bare());
        }
    }

    /// Whether the environment of `dir` is being computed: a program started there now
    /// from the editor's thread would not get it.
    pub fn project_env_loading(&self, dir: &Path) -> bool {
        self.broker
            .processes()
            .project_envs()
            .is_some_and(|envs| envs.loading(dir))
    }

    // ----- list-packages ---------------------------------------------------------------------

    /// What `list-packages` shows.
    pub fn packages_text(&self) -> String {
        let mut text = String::from("Packages (package-enable, package-disable, package-set)\n\n");
        for p in self.packages() {
            let state = match (&p.error, p.enabled) {
                (_, true) => "enabled".to_owned(),
                (Some(e), false) => format!("disabled: {e}"),
                (None, false) => "disabled".to_owned(),
            };
            text.push_str(&format!(
                "{:<10} {:<8} {:<7} {}  [{state}]\n",
                p.name,
                p.version,
                p.kind.as_str(),
                p.summary
            ));
            for (name, value) in &p.settings {
                text.push_str(&format!("    {name} = {}\n", show(value)));
            }
            if !p.depends.is_empty() {
                text.push_str(&format!("    needs: {}\n", p.depends.join(", ")));
            }
            if !p.programs.is_empty() {
                text.push_str(&format!("    runs: {}\n", p.programs.join(", ")));
            }
            if !p.powers.is_empty() {
                text.push_str(&format!("    powers: {}\n", p.powers.join(" ")));
            }
            match &p.fetched {
                Some(f) => {
                    let short = |c: &str| c[..c.len().min(12)].to_owned();
                    let at = match (&f.pin, &f.commit) {
                        (_, Some(c)) if c == store::LOCAL => " (a local directory)".to_owned(),
                        (Some(pin), Some(c)) => format!(" at {pin} = {}", short(c)),
                        (None, Some(c)) => format!(" at {}", short(c)),
                        (Some(pin), None) => format!(" at {pin}"),
                        (None, None) => String::new(),
                    };
                    text.push_str(&format!("    source: {}{at}\n", f.source));
                    if let Some(content) = &f.content {
                        text.push_str(&format!("    content: {}\n", store::short_hash(content)));
                    }
                    text.push_str(&format!("    trust: {}\n", f.trust));
                    text.push_str(&format!("    state: {}\n", f.state));
                    if !f.grants.is_empty() {
                        text.push_str(&format!("    grants: {}\n", f.grants.join("; ")));
                    }
                    if !f.triggers.is_empty() {
                        text.push_str(&format!("    loads on: {}\n", f.triggers.join(", ")));
                    }
                    if let Some(after) = &f.after {
                        text.push_str(&format!("    after: {after}\n"));
                    }
                    if !f.needs.is_empty() {
                        text.push_str(&format!("    needs packages: {}\n", f.needs.join(", ")));
                    }
                    if !f.needed_by.is_empty() {
                        text.push_str(&format!("    needed by: {}\n", f.needed_by.join(", ")));
                    }
                }
                None => {
                    if let Some(source) = &p.source {
                        text.push_str(&format!("    from: {source}\n"));
                    }
                }
            }
            if !p.commands.is_empty() {
                text.push_str(&format!("    commands: {}\n", p.commands.len()));
            }
            let (events, services) = self.package_hook_names(&p.name);
            if !events.is_empty() {
                text.push_str(&format!("    hooks: {}\n", events.join(", ")));
            }
            if !services.is_empty() {
                text.push_str(&format!("    provides: {}\n", services.join(", ")));
            }
        }
        text
    }

    /// Read the name of a package, enabled or not as `enabled` says, and run `command` with
    /// it (`M-x package-enable` without an argument).
    fn prompt_for_package(
        &mut self,
        prompt: &str,
        command: &str,
        enabled: bool,
    ) -> Result<(), WireError> {
        let candidates: Vec<crate::minibuffer::Candidate> = self
            .packages()
            .into_iter()
            .filter(|p| p.enabled == enabled)
            .map(|p| crate::minibuffer::Candidate::new(p.name))
            .collect();
        self.prompt(
            crate::minibuffer::Prompt::new(
                prompt,
                crate::minibuffer::PromptAction::Command(command.to_owned()),
            )
            .candidates(candidates)
            .require_match(true)
            .category(crate::minibuffer::Category::Packages),
        )
    }

    fn list_packages(&mut self) -> Result<(), WireError> {
        let text = self.packages_text();
        let id = match self.find_buffer(PACKAGES_BUFFER) {
            Some(id) => id,
            None => {
                let id = self.create_text_node(self.workspace, PACKAGES_BUFFER, "")?;
                self.set_buffer_read_only(id, true)?;
                self.give_major_mode(id, "package-menu-mode");
                id
            }
        };
        self.replace_buffer_text(id, &text, 0);
        self.switch_to_buffer(id)
    }
}

/// The name a command was given as its first argument, a string or symbol name.
fn name_arg(inv: &crate::command::Invocation, i: usize, what: &str) -> Result<String, WireError> {
    match inv.args.get(i) {
        Some(Value::Str(s)) if !s.is_empty() => Ok(s.clone()),
        _ => Err(WireError::new(
            BAD_INPUT,
            format!("{} takes {what}", inv.command),
        )),
    }
}

pub(crate) fn install(ed: &mut Editor) {
    ed.define_command(
        Command::new(
            "list-packages",
            Effect::Local,
            "Show *Packages*: every package edom knows, whether it is enabled, its settings with \
             their values, the programs it may run and how many commands it defines.",
            here!(),
        )
        .run(|ed, _| ed.list_packages()),
    );
    ed.define_command(
        Command::new(
            "package-enable",
            Effect::External,
            "Enable the package named by the argument, or read one of the disabled packages in \
             the minibuffer: its commands, keys and hooks come back and its settings are applied \
             (decision 0039).",
            here!(),
        )
        .run(|ed, inv| {
            if inv.args.is_empty() {
                return ed.prompt_for_package("Enable package: ", "package-enable", false);
            }
            let name = name_arg(inv, 0, "a package name")?;
            ed.package_enable(&name)?;
            ed.set_message(format!("Package {name} enabled"));
            Ok(())
        }),
    );
    ed.define_command(Command::new("package-disable", Effect::External, "Disable the package named by the argument, or read one in the minibuffer: its commands, keymap layers, the keys \
         it bound, its hooks and what it keeps go, and its programs may no longer run.", here!()).run(|ed, inv| {
            if inv.args.is_empty() {
                return ed.prompt_for_package("Disable package: ", "package-disable", true);
            }
            let name = name_arg(inv, 0, "a package name")?;
            ed.package_disable(&name)?;
            ed.set_message(format!("Package {name} disabled"));
            Ok(())
        }));
    ed.define_command(
        Command::new(
            "package-set",
            Effect::External,
            "Set a package's setting: M-x package-set with PACKAGE KEY VALUE, as (setopt \
             PACKAGE-KEY VALUE) does in Lisp, which runs this. Kept whether or not the package is \
             loaded yet; checked against its manifest once it is. The package \"\" is edom \
             itself: KEY is one of the core's settings. A fourth argument, FILE:LINE, says where \
             in the Lisp it was set.",
            here!(),
        )
        .run(|ed, inv| {
            let usage = "a package name, a key and a value";
            let name = match inv.args.first() {
                Some(Value::Str(s)) => s.clone(),
                _ => {
                    return Err(WireError::new(
                        BAD_INPUT,
                        format!("package-set takes {usage}"),
                    ))
                }
            };
            let key = name_arg(inv, 1, usage)?;
            let value = inv.args.get(2).cloned().unwrap_or_else(Value::nil);
            let at = match inv.args.get(3) {
                Some(Value::Str(at)) if !at.is_empty() => Some(at.clone()),
                _ => None,
            };
            ed.package_set_at(&name, &key, value, at)
        }),
    );
}

/// The packages as a list value, for the `packages` query: one list per package,
/// `(name kind version enabled ((key value) ...))`.
pub(crate) fn packages_value(ed: &Editor) -> Value {
    Value::List(
        ed.packages()
            .into_iter()
            .map(|p| {
                Value::List(vec![
                    Value::Str(p.name),
                    Value::Str(p.kind.as_str().to_owned()),
                    Value::Str(p.version),
                    Value::Bool(p.enabled),
                    Value::List(
                        p.settings
                            .into_iter()
                            .map(|(k, v)| Value::List(vec![Value::Str(k), v]))
                            .collect(),
                    ),
                ])
            })
            .collect(),
    )
}

/// A buffer id as a value for Lisp.
fn int(buffer: BufferId) -> Value {
    Value::Int(i64::try_from(buffer).unwrap_or(i64::MAX))
}

#[cfg(test)]
mod show_tests {
    use super::*;

    // A setting's value in a message and in `describe-package` is written as the protocol's
    // writer writes it (docs/reference/protocol.md §3), which the control Lisp reads back:
    // a control character as `\U` and eight hex digits, never Rust's `\u{1b}`.
    #[test]
    fn a_value_is_written_as_the_protocol_writes_it() {
        assert_eq!(show(&Value::Str("a\"b\\c\nd".into())), r#""a\"b\\c\nd""#);
        assert_eq!(show(&Value::Str("\u{1b}é".into())), r#""\U0000001Bé""#);
        assert_eq!(
            show(&Value::List(vec![Value::Int(1), Value::Bool(false)])),
            "(1 #f)"
        );
    }
}
