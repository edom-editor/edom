//! Whom a native command runs for, and what a principal other than the owner may run
//! (docs/design/decisions/security.md SEC-0091).
//!
//! A native command does what its code does with the owner's rights: it writes files, reads
//! them into buffers, starts programs, accepts prompts. Code that is not the owner's (a
//! guarded Lisp or Elisp package, the remote-control client) runs native commands through
//! `run-command`, a hook's run, a timer, keys or a prompt; whatever the class of the command
//! that asks, it is the *acting principal* while that command runs ([`Editor::acting_principal`]),
//! and every native command that runs then, however deep (one command runs another: `:w`,
//! `M-x`, a prompt's action), is checked for it in [`Editor::principal_may_run`]:
//!
//! - a command that evaluates code given to it is refused (SEC-0088);
//! - a command that accepts a prompt, only on a prompt that principal opened;
//! - a command that reads or writes a file, only in a directory the owner granted it
//!   ([`GrantKind::File`]); the owner is asked, as for the runtime's guard;
//! - otherwise only a command of [`EDITS_ONLY`]: what edits the buffer, moves in it, selects,
//!   searches, and the dispatchers whose dispatched commands are checked in turn. Remote
//!   control may run more with the owner's yes for the request, an `external` grant or a
//!   command grant.
//!
//! Programs are held at the process choke point: a program started while a principal acts,
//! by whichever core feature, needs that principal's process grant
//! ([`crate::process::ProcessAccess::set_on_behalf`]). The owner's code (the init files and
//! edom's own Lisp) is not checked here.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use edom_protocol::{error_kind, Value, WireError};

use crate::editor::Editor;
use crate::grants::{Grant, GrantKind, UNKNOWN_PACKAGE};
use crate::remote_control::REMOTE_CONTROL;

mod decide;
mod who;
pub use decide::{Decision, Refusal, Request, RequestKind};
pub use who::{is_reserved_name, InputEvent, OwnerProof, Principal};

/// Native commands that only edit the buffer, move point, select or search in it, and the
/// dispatchers whose dispatched commands are checked as they run. Evil's motions, text
/// objects and character readers are added where they are defined
/// ([`Editor::mark_edits_only`]). Yanks, pastes and copies are not here: the kill ring holds
/// what the owner copied from the pasteboard, a password manager's passwords among it.
pub(crate) const EDITS_ONLY: &[&str] = &[
    // Typing and deleting.
    "self-insert-command",
    "newline",
    "open-line",
    "delete-backward-char",
    "delete-char",
    "kill-line",
    "kill-word",
    "backward-kill-word",
    "kill-region",
    "evil-delete-backward-word",
    "just-one-space",
    "delete-horizontal-space",
    "transpose-chars",
    "transpose-words",
    "zap-to-char",
    "insert-char",
    "upcase-word",
    "downcase-word",
    "capitalize-word",
    "upcase-region",
    "downcase-region",
    "capitalize-region",
    "comment-dwim",
    "fill-paragraph",
    "fill-region",
    "indent-region",
    "replace-string",
    "replace-regexp",
    "query-replace",
    "query-replace-regexp",
    "undo",
    "redo",
    // Moving, selecting, searching.
    "forward-char",
    "backward-char",
    "next-line",
    "previous-line",
    "move-beginning-of-line",
    "move-end-of-line",
    "beginning-of-buffer",
    "end-of-buffer",
    "forward-word",
    "backward-word",
    "forward-paragraph",
    "backward-paragraph",
    "forward-sexp",
    "backward-sexp",
    "back-to-indentation",
    "beginning-of-visual-line",
    "end-of-visual-line",
    "set-mark-command",
    "exchange-point-and-mark",
    "mark-whole-buffer",
    "mark-word",
    "select-whole-buffer",
    "search-forward",
    "search-backward",
    "search-next",
    "search-previous",
    "scroll-up-command",
    "scroll-down-command",
    "keyboard-quit",
    "universal-argument",
    "digit-argument",
    "negative-argument",
    // Evil's states and operators.
    "evil-normal-state",
    "evil-insert",
    "evil-append",
    "evil-insert-line",
    "evil-append-line",
    "evil-open-above",
    "evil-open-below",
    "evil-visual-char",
    "evil-visual-line",
    "evil-visual-block",
    "evil-visual-exchange-corners",
    "evil-visual-exchange-ends",
    "evil-delete",
    "evil-delete-char",
    "evil-delete-backward-char",
    "evil-delete-line",
    "evil-change",
    "evil-change-line",
    "evil-change-whole-line",
    "evil-substitute",
    "evil-join",
    "evil-invert-case",
    "evil-invert-char",
    "evil-downcase",
    "evil-upcase",
    "evil-shift-left",
    "evil-shift-right",
    "evil-fill",
    "evil-fill-and-move",
    "evil-indent",
    "evil-undo",
    "evil-redo",
    "evil-commentary",
    "evil-commentary-line",
    "evil-surround-edit",
    "evil-Surround-edit",
    "evil-surround-region",
    "evil-Surround-region",
    "evil-scroll-down",
    "evil-scroll-up",
    "evil-scroll-line-down",
    "evil-scroll-line-up",
    "evil-repeat-find-char",
    "evil-repeat-find-char-reverse",
    "evil-goto-line",
    // The ex command line's editing commands; `:g` runs commands, checked. Not `:normal`,
    // whose keys are typed after the command, as the owner's.
    "evil-ex-substitute",
    "evil-ex-repeat-substitute",
    "evil-ex-global",
    "evil-ex-global-inverted",
    "evil-ex-nohighlight",
    "evil-ex-sort",
    "evil-ex-delete",
    "evil-ex-join",
    "evil-ex-move",
    "evil-ex-copy",
    "evil-ex-shift-right",
    "evil-ex-shift-left",
    // Dispatchers: what they run is checked as it runs, and a prompt they open is the
    // principal's own.
    "evil-ex",
    "evil-ex-delete-backward-char",
    "evil-ex-previous-history",
    "evil-ex-next-history",
    "execute-extended-command",
    // A buffer's own value of a setting; settings naming programs stay the owner's.
    "setq-local",
    // Its own timers: only its own functions run (crate::timers, SEC-0094).
    "timer-start",
    "timer-cancel",
    // Editing a prompt's input; accepting it is checked apart ([`ACCEPTS_PROMPT`]).
    "minibuffer-keyboard-quit",
    "minibuffer-complete",
    "minibuffer-next-candidate",
    "minibuffer-previous-candidate",
    "previous-history-element",
    "next-history-element",
];

/// Native commands that accept the open prompt, so that what it was opened for runs: only
/// the principal that opened it may run them ([`Editor::prompt_opener`]).
pub(crate) const ACCEPTS_PROMPT: &[&str] = &[
    crate::minibuffer::EXIT_MINIBUFFER,
    "exit-minibuffer-with-input",
    "y-or-n-p-insert-y",
    "y-or-n-p-insert-n",
];

/// Native commands that change the open prompt without accepting it (its input, its
/// selection, its completion) or close it: while a prompt is open only its opener runs them
/// (spec/security/principals.md#R24, spec/input/minibuffer.md#R85).
const ACTS_ON_PROMPT: &[&str] = &[
    "keyboard-quit",
    "minibuffer-keyboard-quit",
    "minibuffer-complete",
    "minibuffer-next-candidate",
    "minibuffer-previous-candidate",
    "previous-history-element",
    "next-history-element",
];

/// The command `setopt` runs for a package's setting.
const PACKAGE_SET: &str = "package-set";

/// Where a file command's file comes from.
#[derive(Clone, Copy)]
enum PathFrom {
    /// Its string argument; without one it prompts.
    Arg,
    /// The buffer's file; without one it prompts.
    BufferFile,
    /// The ex command line's argument, else the buffer's file (`:w`, `:w FILE`).
    ExArgOrBufferFile,
    /// The ex command line's argument (`:e FILE`, `:r FILE`).
    ExArg,
}

/// The native commands that read or write a file the owner may grant a principal, and
/// whether they write.
const FILE_COMMANDS: &[(&str, PathFrom, bool)] = &[
    ("find-file", PathFrom::Arg, false),
    ("find-file-other-window", PathFrom::Arg, false),
    ("save-buffer", PathFrom::BufferFile, true),
    ("write-file", PathFrom::Arg, true),
    ("revert-buffer", PathFrom::BufferFile, false),
    ("evil-write", PathFrom::ExArgOrBufferFile, true),
    ("evil-update", PathFrom::BufferFile, true),
    ("evil-edit", PathFrom::ExArg, false),
    ("evil-ex-read", PathFrom::ExArg, false),
    // The control Lisp's library (decision 0191, crate::lisp_library).
    ("find-file-noselect", PathFrom::Arg, false),
];

fn edits_only_names() -> &'static HashSet<&'static str> {
    static NAMES: OnceLock<HashSet<&'static str>> = OnceLock::new();
    NAMES.get_or_init(|| EDITS_ONLY.iter().copied().collect())
}

/// The commands that change what the owner allowed: only the owner runs them, whatever
/// else a principal was granted (spec/security/grants-trust.md#R37).
/// `use-package-declare` and `package-trust` are among them: a declaration names code to fetch
/// and the grants it asks for, and trust is the owner's yes (packages.md R111).
const OWNER_ONLY_GRANTS: &[&str] = &[
    "trust-directory",
    "untrust-directory",
    "revoke-grant",
    "use-package-declare",
    "package-trust",
    "approve-library",
    "unapprove-library",
];

/// The commands that quit or restart edom or reload the owner's init files: the owner's
/// alone too (spec/input/commands.md#R88).
const OWNER_ONLY_LIFE: &[&str] = &[
    "save-buffers-kill-terminal",
    "save-buffers-kill-emacs",
    "kill-emacs",
    "restart-edom",
    "save-buffers-restart-edom",
    "reload-init",
];

/// The commands that put an earlier copy of what edom keeps for the owner back: the
/// owner's alone too (spec/security/principals.md#R56).
const OWNER_ONLY_RESTORE: &[&str] = &["web-restore-site-data", "history-restore-backup"];

/// The commands that remove what edom keeps for the owner together with its earlier
/// copies, which nothing restores: the owner's alone, as their inverse is
/// (spec/web/browser.md#R206). `web-clear-site-data` of one site is not among them
/// ([`clears_every_site`]).
const OWNER_ONLY_CLEAR: &[&str] = &["web-clear-profile", "clear-history"];

/// The command that hands a page's address to another application: the owner's alone
/// (spec/web/browser-security.md#R103).
const OWNER_ONLY_EXTERNAL: &[&str] = &["web-browse-with-external-browser"];

/// Whether `web-clear-site-data` with `args` would clear every site of a profile: a site
/// that is not named (R206).
fn clears_every_site(name: &str, args: &[Value]) -> bool {
    name == "web-clear-site-data"
        && args.len() >= 2
        && !matches!(args.get(1), Some(Value::Str(site)) if !site.trim().is_empty())
}

/// Whether only the owner runs `name`, whatever a principal was granted.
pub(crate) fn owner_only_command(name: &str) -> bool {
    OWNER_ONLY_GRANTS.contains(&name)
        || OWNER_ONLY_LIFE.contains(&name)
        || OWNER_ONLY_RESTORE.contains(&name)
        || OWNER_ONLY_CLEAR.contains(&name)
        || OWNER_ONLY_EXTERNAL.contains(&name)
        || crate::kmacro::MACRO_COMMANDS.contains(&name)
}

/// The keys and commands that answer or refuse a question only the owner answers: no
/// guarded package binds or remaps them, in any layer (spec/input/keymaps.md#R91).
const ANSWER_KEYS: &[&str] = &["C-g", "y", "n", "RET", "ESC"];
const ANSWER_COMMANDS: &[&str] = &[
    "keyboard-quit",
    "exit-minibuffer",
    "minibuffer-keyboard-quit",
];

/// The layers no guarded package binds in, whoever defined a mode with that layer: edom's
/// own and the owner's (spec/input/keymaps.md#R90).
fn reserved_layer(layer: &str) -> bool {
    matches!(
        layer,
        "global"
            | "override-global-map"
            | "universal-argument"
            | "transient"
            | "page"
            | "ctl-x-map"
    ) || [
        "evil-",
        "minibuffer",
        "buffer:",
        "role:",
        "context",
        "transient",
    ]
    .iter()
    .any(|prefix| layer.starts_with(prefix))
}

/// The refusal of an [`owner_only_command`] to `principal`.
pub(crate) fn owner_only_refusal(principal: &str, name: &str) -> String {
    let what = if OWNER_ONLY_GRANTS.contains(&name) {
        "changes what is trusted and granted"
    } else if crate::kmacro::MACRO_COMMANDS.contains(&name) {
        "records and plays keyboard macros"
    } else if OWNER_ONLY_CLEAR.contains(&name) || name == "web-clear-site-data" {
        "clears what nothing restores (a profile, the history, every site's data)"
    } else if OWNER_ONLY_RESTORE.contains(&name) {
        "puts back earlier copies of what edom keeps"
    } else if OWNER_ONLY_EXTERNAL.contains(&name) {
        "opens pages in other applications"
    } else {
        "quits, restarts and reloads edom"
    };
    format!("{principal} may not run {name}: only the owner {what}")
}

fn denied(message: String) -> WireError {
    WireError::new(error_kind::EFFECT_DENIED, message)
}

/// `path` with every link in it followed, as far as it exists (`canonicalize` of the
/// editor's file system): what a grant is compared with, as the runtime's guard compares
/// it (SEC-0089).
fn real_path(canonicalize: impl Fn(&Path) -> Option<PathBuf>, path: &Path) -> PathBuf {
    let mut rest = Vec::new();
    let mut at = path.to_path_buf();
    loop {
        if let Some(real) = canonicalize(&at) {
            return rest.iter().rev().fold(real, |p, part| p.join(part));
        }
        match (at.parent(), at.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_owned());
                at = parent.to_path_buf();
            }
            _ => return path.to_path_buf(),
        }
    }
}

impl Editor {
    /// Say which Lisp packages are the owner's: the init files' (the host knows them,
    /// SEC-0071). Every other package is guarded, and so is the remote-control client.
    /// Until this is said no package is the owner's: an unset set fails closed
    /// (spec/security/principals.md#R39).
    pub fn set_owner_packages(&mut self, names: impl IntoIterator<Item = String>) {
        self.owner_packages = Some(names.into_iter().collect());
    }

    /// For a host over a fake peer in tests only (`LispHost::from_stream`): every package
    /// is the owner's but those `use-package` fetched and remote control. A host over a
    /// real runtime says which are with [`Editor::set_owner_packages`].
    pub fn set_every_package_owner_for_tests(&mut self) {
        self.every_package_owner = true;
    }

    /// Whether Lisp package `name` is the owner's code, which runs with the owner's rights.
    pub fn is_owner_package(&self, name: &str) -> bool {
        if name == REMOTE_CONTROL {
            return false;
        }
        // A package whose content the owner approved runs as him (R72).
        if name != UNKNOWN_PACKAGE && self.is_owner_library(name) {
            return true;
        }
        if self.use_package_is_declared(name) {
            return false;
        }
        match &self.owner_packages {
            Some(owners) => owners.contains(name) && name != UNKNOWN_PACKAGE,
            None => self.every_package_owner,
        }
    }

    /// The principal of package `name` when it is not the owner: what it acts as.
    pub fn principal_of_package(&self, name: &str) -> Option<String> {
        (!self.is_owner_package(name)).then(|| name.to_owned())
    }

    /// The principal of the request being served now: what a piece of work queued now
    /// records and runs under (spec/security/principals.md#R76).
    pub fn principal(&self) -> &Principal {
        &self.acting
    }

    /// Make `principal` the request's and return the one before: for the session, which
    /// runs deferred work for the principal that queued it and hands its Lisp command to
    /// the host while it still acts (R49). Pair every call with one that puts the
    /// returned value back.
    pub fn set_acting_principal(&mut self, principal: Principal) -> Principal {
        let behalf = principal.guarded_name();
        let saved = std::mem::replace(&mut self.acting, principal);
        self.broker.set_on_behalf(behalf);
        saved
    }

    /// Run `f` as `principal`'s request. The programs started meanwhile need its process
    /// grant; what a guarded principal kills stays off the pasteboard (R33).
    pub fn with_principal<T>(
        &mut self,
        principal: Principal,
        f: impl FnOnce(&mut Editor) -> T,
    ) -> T {
        let guarded = principal.is_guarded();
        let saved = self.set_acting_principal(principal);
        // What it kills, however it reaches the kill ring, stays off the pasteboard (R33).
        let kills = guarded.then(|| self.kills_mark());
        let out = f(self);
        if let Some(kills) = kills {
            self.kills_off_pasteboard_since(kills);
        }
        self.set_acting_principal(saved);
        out
    }

    /// Run `f` as `principal`'s request in a chain with the principals `chain` (each a
    /// guarded principal's name): every native command that starts meanwhile, every
    /// program, is held to what each of them may do as well as `principal`
    /// (spec/security/principals.md#R62). Neither borrows another's grants.
    pub fn with_chain<T>(
        &mut self,
        principal: Principal,
        chain: Vec<String>,
        f: impl FnOnce(&mut Editor) -> T,
    ) -> T {
        let own = principal.guarded_name();
        let chain: Vec<String> = chain
            .into_iter()
            .filter(|link| own.as_deref() != Some(link.as_str()))
            .collect();
        if chain.is_empty() {
            return self.with_principal(principal, f);
        }
        let mut links = self.acting_chain.clone();
        for link in chain {
            if !links.contains(&link) {
                links.push(link);
            }
        }
        let saved = std::mem::replace(&mut self.acting_chain, links.clone());
        let saved_chain = self.broker.set_chain(links);
        let out = self.with_principal(principal, f);
        self.broker.set_chain(saved_chain);
        self.acting_chain = saved;
        out
    }

    /// Say that `name` only edits the buffer, as [`EDITS_ONLY`] says of others: evil's
    /// generated motions and text objects.
    pub fn mark_edits_only(&mut self, name: &str) {
        self.edits_only.insert(name.to_owned());
    }

    /// Whether `name` is one of the commands any principal may run ([`EDITS_ONLY`]).
    pub fn command_edits_only(&self, name: &str) -> bool {
        edits_only_names().contains(name) || self.edits_only.contains(name)
    }

    /// Whether `package` (a package's name) is `principal`'s own: the principal itself, or
    /// the Lisp package it defined.
    pub(crate) fn package_is_principals(&self, package: &str, principal: &str) -> bool {
        // Remote control's own settings (its grants) are the owner's.
        principal != REMOTE_CONTROL
            && (package == principal
                || self
                    .packages
                    .lisp
                    .values()
                    .any(|e| e.manifest.name == package && e.manifest.source == principal))
    }

    /// Whether the setting `name` is `principal`'s own: one its code defined
    /// (`define-setting`, a `defcustom`), or one of the Lisp package it defined.
    pub(crate) fn setting_is_principals(&self, name: &str, principal: &str) -> bool {
        // A buffer mode it defined: the mode's switch.
        if self.minor_mode_package(name) == Some(principal) {
            return true;
        }
        self.settings
            .core
            .get(name)
            .and_then(|setting| setting.definer.as_ref())
            .is_some_and(|definer| {
                definer.source == principal
                    || definer
                        .package
                        .as_deref()
                        .is_some_and(|package| self.package_is_principals(package, principal))
            })
    }

    /// May `principal` (a guarded package) bind, unbind, label or remap `key` in `layer`, to
    /// `command` when it binds? Only in a layer of a mode it defined (and that layer's
    /// `/STATE` and `/localleader` layers), only to a command it defined, and never the keys
    /// and commands that answer the owner's questions (spec/input/keymaps.md#R90, R91).
    pub fn package_may_bind(
        &self,
        principal: &str,
        layer: &str,
        key: &str,
        command: Option<&str>,
    ) -> Result<(), WireError> {
        let refused = || {
            WireError::new(
                crate::remote_control::error::NOT_ALLOWED,
                format!("{principal} may bind keys only in its own keymaps"),
            )
        };
        // By the layer it names (`global-map` is `global`, decision 0125).
        let layer = self.resolve_layer(layer);
        let base = layer.split('/').next().unwrap_or(&layer);
        if reserved_layer(base) || !self.layer_is_packages(base, principal) {
            return Err(refused());
        }
        if let Some(command) = command {
            if self.command_package(command) != Some(principal) {
                return Err(refused());
            }
        }
        // Judged on the key as it parses, however it is spelled (R96): a remapping names
        // only a command of the package's own (R97), and no sequence is an answer key.
        match crate::keymap::KeyTarget::parse(key) {
            Ok(crate::keymap::KeyTarget::Remap(from)) => {
                if ANSWER_COMMANDS.contains(&from.as_str())
                    || self.command_package(&from) != Some(principal)
                {
                    return Err(refused());
                }
            }
            Ok(crate::keymap::KeyTarget::Keys(seq)) => {
                let answers = ANSWER_KEYS.iter().any(|answer| {
                    answer
                        .parse::<edom_protocol::KeySeq>()
                        .is_ok_and(|answer| answer == seq)
                });
                if answers {
                    return Err(refused());
                }
            }
            // What does not parse is refused too: nothing is let through unjudged.
            Err(_) => return Err(refused()),
        }
        Ok(())
    }

    /// May `principal` (a guarded package) give a mode it defines the layer `layer`? Only a
    /// layer that does not exist yet or that a mode of its own already has, never edom's,
    /// the owner's or another package's (spec/input/keymaps.md#R95): turning its mode on or
    /// off then enables and disables only what is its own.
    pub fn package_may_own_layer(&self, principal: &str, layer: &str) -> Result<(), WireError> {
        let layer = self.resolve_layer(layer);
        let base = layer.split('/').next().unwrap_or(&layer);
        if reserved_layer(base)
            || (self.has_layer(base) && !self.layer_is_packages(base, principal))
        {
            return Err(WireError::new(
                crate::remote_control::error::NOT_ALLOWED,
                format!(
                    "{} may make keymaps only of its own",
                    crate::unicode::shown_name(principal, 200)
                ),
            ));
        }
        Ok(())
    }

    /// Whether `layer` is one of `principal`'s modes' layers.
    fn layer_is_packages(&self, layer: &str, principal: &str) -> bool {
        self.minor_mode_layer_of(layer, principal) || self.major_mode_layer_of(layer, principal)
    }

    /// The principal that opened the prompt open now: `None` for the owner.
    pub(crate) fn prompt_opener(&self) -> Option<&str> {
        self.minibuffer
            .opened_by
            .as_ref()
            .and_then(Principal::guarded_str)
    }

    /// Whether the open prompt's opener may read the file at `path` without being asked:
    /// the owner, any; another principal, only under a file grant of its own that covers
    /// it, which is looked at and not used up (spec/security/principals.md#R58). A preview
    /// of the prompt's selection reads only such a file: it is the opener's reading, before
    /// any accepted action is checked.
    ///
    /// Returns the path to read: `path` itself for the owner; for another principal the
    /// resolved path its grant was checked on, which must then be read without following a
    /// link in its last component (R67), or `None` when it may not.
    pub(crate) fn prompt_opener_may_read(
        &mut self,
        opener: &Principal,
        chain: &[String],
        path: &Path,
    ) -> Option<PathBuf> {
        if !opener.is_guarded() {
            return Some(path.to_path_buf());
        }
        let real = real_path(|p| self.broker.files().canonicalize(p).ok(), path);
        // Decided for the opener's whole request (R88).
        let request = Request {
            principal: opener.clone(),
            chain: chain.to_vec(),
        };
        self.decide(&request, RequestKind::PreviewFile { path: &real })
            .ok()
            .map(|()| real)
    }

    /// May `principal` run native command `name`, about to run with `args`, now? Called for
    /// every native command that runs while a principal other than the owner acts.
    pub(crate) fn principal_may_run(
        &mut self,
        principal: &str,
        name: &str,
        args: &[Value],
    ) -> Result<(), WireError> {
        if owner_only_command(name) || clears_every_site(name, args) {
            return Err(denied(owner_only_refusal(principal, name)));
        }
        if self.command_evaluates(name) {
            return Err(denied(format!(
                "{principal} may not run {name}: it evaluates code with the owner's rights"
            )));
        }
        if ACCEPTS_PROMPT.contains(&name) && self.minibuffer().is_some() {
            return match self.prompt_opener() {
                Some(opener) if opener == principal => Ok(()),
                _ => Err(denied(format!(
                    "{principal} may not run {name}: it accepts a prompt {principal} did not open"
                ))),
            };
        }
        if ACTS_ON_PROMPT.contains(&name)
            && self.minibuffer().is_some()
            && self.prompt_opener() != Some(principal)
        {
            return Err(denied(format!(
                "{principal} may not run {name}: it changes a prompt {principal} did not open"
            )));
        }
        if let Some(&(_, from, writes)) = FILE_COMMANDS.iter().find(|(n, _, _)| *n == name) {
            return self.principal_may_use_file(principal, name, from, writes, args);
        }
        // Its own package's settings (setopt); those naming programs stay the owner's
        // ([`Editor::check_program_setting`]).
        if name == PACKAGE_SET {
            return match args.first() {
                Some(Value::Str(package)) if self.package_is_principals(package, principal) => {
                    Ok(())
                }
                _ => Err(WireError::new(
                    crate::grants::NOT_GRANTED,
                    format!(
                        "{name}: only the owner sets the settings of a package other than the code's own: not package {principal}"
                    ),
                )),
            };
        }
        // The control Lisp's library: each holds the principal to its own runs, lists and
        // buffers (crate::lisp_library, control-library R146).
        if crate::lisp_library::LIBRARY_COMMANDS.contains(&name) {
            return Ok(());
        }
        // A command of its own: a minor mode it defined.
        if self.command_package(name) == Some(principal) || self.command_edits_only(name) {
            return Ok(());
        }
        if principal == REMOTE_CONTROL && self.remote_control_may_run_more(name) {
            return Ok(());
        }
        Err(denied(format!(
            "{principal} may not run {name}: code that is not the owner's runs only the \
             commands that edit the buffer, and those the owner granted it"
        )))
    }

    /// May `principal` (not the owner) run Lisp command `name` now? Called for every Lisp
    /// command that starts while a principal other than the owner acts, before its invoke
    /// is sent (spec/security/principals.md#R61): its body runs in the owner's runtime with
    /// his package's Racket rights when it is his, which nothing the core checks takes back.
    /// - A command that evaluates code (edom's evaluators): refused, whatever is granted.
    /// - The owner's own (its package is an owner package): only with a `command` grant
    ///   (`use-package`'s `#:grants ((command "NAME"))`, or the owner's answer to the
    ///   question a refusal asks), or for remote control, which R20 holds.
    /// - Any other package's: allowed; its requests are held to the whole chain (R62).
    pub(crate) fn principal_may_run_lisp(
        &mut self,
        principal: &str,
        name: &str,
    ) -> Result<(), WireError> {
        // Remote control's own `eval` is the owner's plumbing for its client, whose code
        // runs as remote control in it (remote-control R41).
        let remote_eval = principal == REMOTE_CONTROL && name == crate::remote_control::REMOTE_EVAL;
        if self.command_evaluates(name) && !remote_eval {
            return Err(denied(format!(
                "{principal} may not run {name}: it evaluates code with the owner's rights"
            )));
        }
        let owners = self
            .command_package(name)
            .is_some_and(|package| self.is_owner_package(package));
        if !owners || principal == REMOTE_CONTROL {
            return Ok(());
        }
        let grant = Grant::new(principal, GrantKind::Command, name);
        if self.grants().allows(&grant) {
            // The grant is a handle on the command as the owner's file defined it when it
            // was first used (R85, P8): a command of that name another file defines later
            // is not what the owner allowed, and he is asked again.
            let definer = self.command_package(name).unwrap_or_default().to_owned();
            return match self.grants().command_handle(&grant, &definer) {
                true => Ok(()),
                false => {
                    self.grants().forget_command_handle(&grant);
                    self.revoke_grant(&grant);
                    self.ask_for_grant(grant, format!("Lisp package {principal}"));
                    Err(denied(format!(
                        "{principal} may not run {name}: the command you allowed it is now \
                         defined by {definer}, a file other than the one you allowed (the \
                         owner was asked)"
                    )))
                }
            };
        }
        self.ask_for_grant(grant, format!("Lisp package {principal}"));
        Err(denied(format!(
            "{principal} may not run {name}: it is the owner's Lisp command, which runs with \
             the owner's rights, and {principal} is not allowed to run it (the owner was asked)"
        )))
    }

    /// A file command run for `principal`: allowed in a directory the owner granted it.
    /// Remote control's are held by the owner's yes for the request, as any external
    /// command of its.
    fn principal_may_use_file(
        &mut self,
        principal: &str,
        name: &str,
        from: PathFrom,
        writes: bool,
        args: &[Value],
    ) -> Result<(), WireError> {
        if principal == REMOTE_CONTROL {
            return match self.remote_control_may_run_more(name) {
                true => Ok(()),
                false => Err(denied(format!(
                    "remote control may not run {name} without your yes for it"
                ))),
            };
        }
        let buffer = self.current_buffer();
        let string_arg = || match args.first() {
            Some(Value::Str(s)) if !s.is_empty() => Some(s.clone()),
            _ => None,
        };
        let ex_arg = || {
            self.evil
                .ex
                .call
                .as_ref()
                .map(|call| call.arg.trim().to_owned())
                .filter(|arg| !arg.is_empty())
                .or_else(string_arg)
        };
        let typed = match from {
            PathFrom::Arg => string_arg(),
            PathFrom::ExArg => ex_arg(),
            PathFrom::BufferFile => None,
            PathFrom::ExArgOrBufferFile => ex_arg(),
        };
        // `:w !cmd` and `:r !cmd` run a program, which the choke point holds.
        if typed.as_deref().is_some_and(|t| t.starts_with('!')) {
            return Ok(());
        }
        let dir = self.default_directory(buffer);
        let path = match (typed, from) {
            (Some(t), _) => self.expand_path(&t, &dir),
            (None, PathFrom::BufferFile | PathFrom::ExArgOrBufferFile) => {
                match self.buffer_file(buffer) {
                    Some(file) => file.to_path_buf(),
                    // It prompts: the prompt is the principal's, and its answer is checked.
                    None => return Ok(()),
                }
            }
            (None, _) => return Ok(()),
        };
        let real = real_path(|p| self.broker.files().canonicalize(p).ok(), &path);
        let wanted = Grant::new(principal, GrantKind::File, real.to_string_lossy());
        // Taken, not looked at: a `once` grant is one run of one file command
        // (grants-trust R7), as it is one start of a program.
        if self.grants().take(&wanted) {
            return Ok(());
        }
        let asked = real
            .parent()
            .unwrap_or(&real)
            .to_string_lossy()
            .into_owned();
        self.ask_for_grant(
            Grant::new(principal, GrantKind::File, asked.clone()),
            format!("Lisp package {principal}"),
        );
        Err(WireError::new(
            crate::grants::NOT_GRANTED,
            format!(
                "{principal} may not run {name} on {}: the owner has not allowed it to {} \
                 files in {asked} (the owner was asked)",
                path.display(),
                if writes { "write" } else { "read" },
            ),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use edom_protocol::Effect;

    // spec: security/principals#R18
    #[test]
    fn every_command_that_only_edits_is_defined_and_not_external() {
        let ed = Editor::new();
        for name in EDITS_ONLY.iter().chain(ACCEPTS_PROMPT) {
            let spec = ed
                .command(name)
                .unwrap_or_else(|| panic!("{name} is listed but not defined"));
            assert_ne!(spec.effect, Effect::External, "{name} is external");
            assert_eq!(
                ed.command_kind(name),
                Some(crate::command::HandlerKind::Native),
                "{name}"
            );
        }
        for (name, _, _) in FILE_COMMANDS {
            assert!(ed.command(name).is_some(), "{name} is not defined");
        }
    }

    // spec: security/principals#R18
    #[test]
    fn no_command_that_only_edits_yanks_pastes_or_copies() {
        // `:copy` (`:t`) copies lines within the buffer and leaves the kill ring alone.
        let within_the_buffer = ["evil-ex-copy"];
        for name in EDITS_ONLY {
            if within_the_buffer.contains(name) {
                continue;
            }
            for word in [
                "yank",
                "paste",
                "copy",
                "kill-ring-save",
                "pasteboard",
                "clipboard",
            ] {
                assert!(
                    !name.contains(word),
                    "{name} reads the kill ring or the pasteboard"
                );
            }
        }
    }

    // spec: security/principals#R19
    #[test]
    fn a_link_is_followed_as_far_as_the_path_exists() {
        let dir = std::env::temp_dir().join(format!("edom-real-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("a")).unwrap();
        let link = dir.join("l");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(dir.join("a"), &link).unwrap();
        let real = real_path(|p| std::fs::canonicalize(p).ok(), &link.join("new/file"));
        assert_eq!(
            real,
            std::fs::canonicalize(dir.join("a"))
                .unwrap()
                .join("new/file")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
