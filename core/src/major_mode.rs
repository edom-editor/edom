//! Major modes (decision 0061): what kind of buffer a buffer is, with parents, as Emacs's
//! `define-derived-mode` makes them.
//!
//! A buffer has at most one major mode. A mode derives from a parent (`helia-mode` from
//! `typst-ts-mode` from `text-mode` from `fundamental-mode`), and what it brings, it brings
//! with its parents':
//!
//! - **a keymap layer** of its own, if it names one; the layers of the mode and of every
//!   mode it derives from are on in the buffer, the mode's own above its parents' (Emacs's
//!   keymap parents). With the layer `L` come `L/normal`, `L/visual`, `L/insert`,
//!   `L/operator` and `L/emacs`, each on only in that input state, as evil's
//!   `(evil-define-key 'normal L ...)` (decision 0096): the evil states' above evil's own
//!   keys ([`MODE_STATE_PRECEDENCE`]), so that `q` in `special-mode` quits rather than
//!   records a macro, and `L/emacs` with `L`;
//! - **a language** for syntax highlighting and indentation: the nearest one in the chain
//!   (helia-mode highlights as Typst);
//! - **its name for the mode line** (Emacs's `mode-name`);
//! - **hooks**: turning a buffer to a mode runs `PARENT-hook` for each mode it derives from,
//!   the farthest first, then `NAME-hook`, then `after-change-major-mode-hook`, as Emacs's
//!   `run-mode-hooks` does. Each is called with the buffer.
//!
//! Defining a mode makes the command `NAME`, which turns the current buffer to it, and the
//! hook `NAME-hook` (Lisp's `add-hook`). A file's buffer gets its mode when the file is
//! visited: the first entry of the setting `auto-mode-alist` whose regular expression (Emacs's
//! syntax) matches the file's name, else edom's own mapping of file names to languages
//! ([`Language::for_path`]), each language being a built-in mode's.
//!
//! The built-in modes are `fundamental-mode`, `text-mode` and `prog-mode`, and one for each
//! language edom highlights, under Emacs's names (`rust-mode`, `emacs-lisp-mode`,
//! `markdown-mode`, `typst-ts-mode`, ...). Packages add theirs (`helia-mode`), and Lisp
//! does with `define-derived-mode` (protocol 13's `define-derived-mode`). A package's modes
//! go when it is disabled; the Lisp's go with the runtime at `reload-init`. A buffer whose
//! mode goes has none until it is given another.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use edom_protocol::{BufferId, Effect, SourceLoc, Value, WireError};
use edom_syntax::Language;

use crate::command::Command;
use crate::editor::Editor;
use crate::lisp_settings::intern;
use crate::minibuffer::BAD_INPUT;
use crate::package::{event, EventInfo, SettingKind};

/// The setting that maps file names to modes, before edom's own mapping.
pub const AUTO_MODE_ALIST: &str = "auto-mode-alist";

/// The root of the built-in modes.
pub const FUNDAMENTAL_MODE: &str = "fundamental-mode";

/// The longest chain of a major mode and its parents (R65).
pub const MAJOR_MODE_CHAIN_MAX: usize = 32;

/// The parent of the modes of prose: a buffer whose mode derives from it is prose
/// (auto-fill and visual lines, decision 0045).
pub const TEXT_MODE: &str = "text-mode";

/// The parent of the modes of buffers edom writes for you to read (Emacs's `special-mode`).
pub const SPECIAL_MODE: &str = "special-mode";

/// `special-mode`'s layer (Emacs's `special-mode-map`): `q`, `g`, `SPC`, ... with evil off.
pub const SPECIAL_MODE_MAP: &str = "special-mode-map";

/// The precedence of a mode's layers for evil's states (`special-mode-map/normal`): above
/// evil's states and below its leader, as evil's keymaps for a mode and a state are above
/// the state's own.
pub const MODE_STATE_PRECEDENCE: i32 = crate::evil::EVIL_STATE_PRECEDENCE + 40;

/// The layers a mode's layer `layer` brings: itself and one for each input state.
fn layer_with_states(layer: &str) -> impl Iterator<Item = String> + '_ {
    std::iter::once(layer.to_owned()).chain(
        crate::focus::INPUT_STATES
            .iter()
            .map(move |state| format!("{layer}/{state}")),
    )
}

/// What a mode's [`MajorMode::file_language`] is: for a file's name, `Some` of the language
/// to highlight it as (`Some(None)`: none), or `None` for the mode's own.
pub type FileLanguage = fn(&Path) -> Option<Option<Language>>;

/// A major mode, to define with [`Editor::define_major_mode`].
#[derive(Debug, Clone)]
pub struct MajorMode {
    name: &'static str,
    parent: Option<&'static str>,
    doc: &'static str,
    mode_name: &'static str,
    layer: Option<&'static str>,
    language: Option<Language>,
    /// The language a file's buffer is highlighted as where it depends on the file: a
    /// literate program is highlighted as the text it is written in.
    file_language: Option<FileLanguage>,
    source: SourceLoc,
    /// The Lisp file that defined it, for a mode the Lisp defined.
    package: Option<String>,
    /// It has a Lisp body (decision 0078): turning a buffer to it runs `run-mode-body`.
    body: bool,
}

/// The Lisp command that runs the bodies of a buffer's Lisp major modes, parents first, in
/// the buffer (decision 0078): `(run-mode-body MODE BUFFER)`.
pub const RUN_MODE_BODY: &str = "run-mode-body";

impl MajorMode {
    /// A mode named `name` (`rust-mode`), documented by `doc`, deriving from nothing until
    /// [`MajorMode::parent`] says otherwise. The mode line calls it after its name
    /// (`Rust` for `rust-mode`) until [`MajorMode::mode_name`] says otherwise.
    pub fn new(name: &'static str, doc: &'static str, source: SourceLoc) -> MajorMode {
        MajorMode {
            name,
            parent: None,
            doc,
            mode_name: intern(&pretty(name)),
            layer: None,
            language: None,
            file_language: None,
            source,
            package: None,
            body: false,
        }
    }

    /// The mode it derives from, which must be defined first.
    pub fn parent(mut self, parent: &'static str) -> MajorMode {
        self.parent = Some(parent);
        self
    }

    /// What the mode line says for it (Emacs's `mode-name`).
    pub fn mode_name(mut self, mode_name: &'static str) -> MajorMode {
        self.mode_name = mode_name;
        self
    }

    /// A keymap layer on in the buffers of this mode and of the modes derived from it. It
    /// is defined if it is not yet.
    pub fn layer(mut self, layer: &'static str) -> MajorMode {
        self.layer = Some(layer);
        self
    }

    /// The language its buffers are highlighted and indented as, for it and the modes
    /// derived from it that name none.
    pub fn language(mut self, language: Language) -> MajorMode {
        self.language = Some(language);
        self
    }

    /// The language a buffer of this mode that visits a file is highlighted and indented as,
    /// where it depends on the file: `agda2-mode` highlights a literate `.lagda.md` file as
    /// Markdown. Where `f` gives `None`, [`MajorMode::language`] holds; `Some(None)` is no
    /// language.
    pub fn file_language(mut self, f: FileLanguage) -> MajorMode {
        self.file_language = Some(f);
        self
    }

    pub fn name(&self) -> &'static str {
        self.name
    }
}

/// A major mode as `describe-mode` and Lisp see it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MajorModeInfo {
    pub name: &'static str,
    pub parent: Option<&'static str>,
    pub doc: &'static str,
    pub mode_name: &'static str,
    pub layer: Option<&'static str>,
    pub language: Option<Language>,
    pub source: SourceLoc,
    /// The package that defined it, if one did (a Lisp one by its source).
    pub package: Option<String>,
}

/// The major modes and each buffer's.
#[derive(Default)]
pub(crate) struct MajorModes {
    defs: BTreeMap<&'static str, MajorMode>,
    /// The native package whose code defined each mode.
    owners: BTreeMap<&'static str, &'static str>,
    /// Each buffer's mode.
    of: HashMap<BufferId, &'static str>,
    /// Buffers turned to a mode with a Lisp body whose body has not run yet, each with
    /// the request that turned it (its principal read again, and its chain): the body
    /// runs for it (spec/security/principals.md#R49.4, R76, R88).
    due: Vec<(BufferId, &'static str, crate::principal::Request)>,
}

/// "Emacs-Lisp" for `emacs-lisp-mode`, as Emacs's `define-derived-mode` names a mode.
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

/// The built-in mode of each language, under Emacs's name, what it derives from and what the
/// mode line calls it (as it did before major modes, for the languages it named).
fn language_mode(language: Language) -> (&'static str, &'static str, &'static str) {
    match language {
        Language::Rust => ("rust-mode", "prog-mode", "Rust"),
        Language::Nix => ("nix-mode", "prog-mode", "Nix"),
        Language::Agda => ("agda2-mode", "prog-mode", "Agda"),
        Language::Lean => ("lean4-mode", "prog-mode", "Lean 4"),
        Language::Typst => ("typst-ts-mode", "text-mode", "Typst"),
        Language::Latex => ("latex-mode", "text-mode", "LaTeX"),
        Language::Elisp => ("emacs-lisp-mode", "prog-mode", "Emacs-Lisp"),
        Language::Markdown => ("markdown-mode", "text-mode", "Markdown"),
        Language::Racket => ("racket-mode", "prog-mode", "Racket"),
        Language::Scheme => ("scheme-mode", "prog-mode", "Scheme"),
        Language::Toml => ("toml-ts-mode", "prog-mode", "TOML"),
        Language::Json => ("json-ts-mode", "prog-mode", "JSON"),
        Language::Bash => ("sh-mode", "prog-mode", "Shell"),
        Language::Python => ("python-mode", "prog-mode", "Python"),
        Language::Yaml => ("yaml-ts-mode", "prog-mode", "YAML"),
        // Emacs's tree-sitter modes, each from the older mode of its language where Emacs
        // has one (Emacs 30 makes `js-ts-mode` a `js-mode` for `derived-mode-p` too), so
        // that hooks and language servers named by either reach them (SYN-0006).
        Language::JavaScript => ("js-ts-mode", "js-mode", "JavaScript"),
        Language::TypeScript => ("typescript-ts-mode", "prog-mode", "TypeScript"),
        Language::Tsx => ("tsx-ts-mode", "prog-mode", "TSX"),
        Language::Go => ("go-ts-mode", "prog-mode", "Go"),
        Language::C => ("c-ts-mode", "c-mode", "C"),
        Language::Cpp => ("c++-ts-mode", "c++-mode", "C++"),
        Language::Html => ("html-ts-mode", "html-mode", "HTML"),
        Language::Css => ("css-ts-mode", "css-mode", "CSS"),
        Language::Lua => ("lua-ts-mode", "prog-mode", "Lua"),
        // The name of lamd-mode.el's tree-sitter mode; the edom-lamd package's `lamd-mode`
        // derives from it (SYN-0010).
        Language::Lamd => ("lamd-ts-mode", "prog-mode", "LambekD"),
        // AnTT's (SYN-0012); the edom-antt package's `antt-mode` derives from it.
        Language::Antt => ("antt-ts-mode", "prog-mode", "AnTT"),
    }
}

/// The older modes of languages, under Emacs's names, the parents of their tree-sitter modes
/// ([`language_mode`]): a file of the language gets the tree-sitter mode, and `js-mode`,
/// `c-mode` and the rest stay names to derive from, hook and give a language server to.
/// `html-mode` derives from `prog-mode`, not from `text-mode` as Emacs's does through
/// `sgml-mode`: a buffer of a mode from `text-mode` is prose, filled as it is typed.
const OLDER_MODES: [(&str, Language, &str); 5] = [
    ("js-mode", Language::JavaScript, "JavaScript"),
    ("c-mode", Language::C, "C"),
    ("c++-mode", Language::Cpp, "C++"),
    ("html-mode", Language::Html, "HTML"),
    ("css-mode", Language::Css, "CSS"),
];

/// Modes for languages edom has no grammar for, so that their files have a mode their
/// language servers are named by (`lsp-server-programs`): the mode and its files'
/// extensions.
const PLAIN_MODES: [(&str, &str, &[&str]); 2] = [
    ("zig-mode", "Zig", &["zig", "zon"]),
    ("haskell-mode", "Haskell", &["hs"]),
];

/// The built-in mode of `language`.
pub fn mode_of_language(language: Language) -> &'static str {
    language_mode(language).0
}

/// Whether `name` (a file's, in lower case) is a literate Agda file: `.lagda`, or
/// `.lagda.` and the format of its text (`.lagda.md`, `.lagda.tex`, `.lagda.typ`, ...).
fn is_literate_agda(name: &str) -> bool {
    name.ends_with(".lagda") || name.contains(".lagda.")
}

/// agda2-mode's language for a file: a literate one is highlighted as its text is
/// (`.lagda.md` as Markdown, `.lagda.tex` and `.lagda` as LaTeX, `.lagda.org` as nothing),
/// Agda's code in it being Agda's to colour (the agda package); a `.agda` file as Agda.
fn agda_file_language(path: &Path) -> Option<Option<Language>> {
    let name = path.file_name()?.to_str()?.to_ascii_lowercase();
    if name.ends_with(".lagda") {
        return Some(Some(Language::Latex));
    }
    is_literate_agda(&name).then(|| Language::for_path(path))
}

/// The mode edom gives a file by its name when `auto-mode-alist` gives none: agda2-mode for
/// Agda's files, literate ones too, as Agda's own `agda2-mode` is; the built-in mode of the
/// language the name says; `text-mode` for `.txt` and `org-mode` for `.org`.
fn builtin_mode_for_path(path: &Path) -> Option<&'static str> {
    let name = path.file_name()?.to_str()?.to_ascii_lowercase();
    if is_literate_agda(&name) {
        return Some(mode_of_language(Language::Agda));
    }
    // As Emacs's `auto-mode-case-fold` (on by default): the name as it is, then lowercased
    // (`MAIN.RS` is Rust).
    if let Some(language) =
        Language::for_path(path).or_else(|| Language::for_path(Path::new(&name)))
    {
        return Some(mode_of_language(language));
    }
    match name.rsplit_once('.')?.1 {
        "txt" | "text" => Some(TEXT_MODE),
        "org" => Some("org-mode"),
        extension => PLAIN_MODES
            .iter()
            .find(|(_, _, extensions)| extensions.contains(&extension))
            .map(|(mode, _, _)| *mode),
    }
}

impl Editor {
    /// Define `mode`: its command `NAME` and its hook `NAME-hook`. Defining a mode again
    /// replaces it (the buffers in it keep it). Refused when its parent is not a mode, when
    /// it would derive from itself, or when its name is a command or a minor mode already.
    pub fn define_major_mode(&mut self, mode: MajorMode) -> Result<(), WireError> {
        let name = mode.name;
        if !name.ends_with("-mode") || name.contains(char::is_whitespace) {
            return Err(WireError::new(
                BAD_INPUT,
                format!("a mode's name ends in -mode: {name:?}"),
            ));
        }
        if let Some(parent) = mode.parent {
            if !self.major_modes.defs.contains_key(parent) {
                return Err(WireError::new(
                    BAD_INPUT,
                    format!("{name} derives from {parent}, which is not a major mode"),
                ));
            }
            let chain = self.major_mode_chain_of(parent);
            if chain.contains(&name) {
                return Err(WireError::new(
                    BAD_INPUT,
                    format!("{name} cannot derive from {parent}, which derives from {name}"),
                ));
            }
            // A chain of at most MAJOR_MODE_CHAIN_MAX, this mode included
            // (spec/input/settings-hooks-modes.md#R65).
            if chain.len() >= MAJOR_MODE_CHAIN_MAX {
                return Err(WireError::new(
                    BAD_INPUT,
                    format!("{name} derives through more than {MAJOR_MODE_CHAIN_MAX} modes"),
                ));
            }
        }
        let redefining = self.major_modes.defs.contains_key(name);
        if !redefining && self.command(name).is_some() && !self.is_lazy_stub(name) {
            return Err(WireError::new(
                BAD_INPUT,
                format!("{name} is a command already"),
            ));
        }
        // A use-package stub for it gives way, as a minor mode's does (decision 0065).
        self.lazy_stub_replaced(name);
        if let Some(layer) = mode.layer {
            if !self.has_layer(layer) {
                self.define_layer(layer, crate::keymap::BUFFER_PRECEDENCE);
            }
            for state in crate::focus::INPUT_STATES {
                let name = format!("{layer}/{state}");
                if !self.has_layer(&name) {
                    let precedence = match state {
                        "emacs" => crate::keymap::BUFFER_PRECEDENCE,
                        _ => MODE_STATE_PRECEDENCE,
                    };
                    self.define_layer(&name, precedence);
                }
            }
            // Emacs's name of the mode's keymap names it (decision 0125).
            self.alias_layer(&format!("{name}-map"), layer);
        }
        let doc = match mode.parent {
            Some(parent) => format!(
                "{} A major mode, derived from {parent}: turn the current buffer to it. Its \
                 hook is {name}-hook.",
                mode.doc.trim_end()
            ),
            None => format!(
                "{} A major mode: turn the current buffer to it. Its hook is {name}-hook.",
                mode.doc.trim_end()
            ),
        };
        self.define_command(
            Command::new(name, Effect::Local, doc.trim_start(), mode.source.clone())
                .run(move |ed, inv| ed.set_major_mode(inv.buffer, name)),
        );
        if let Some(package) = &mode.package {
            if let Some(command) = self.commands.get_mut(name) {
                command.package = Some(package.clone());
            }
        }
        if let Some(package) = self.packages.recording() {
            self.major_modes.owners.insert(name, package);
            self.packages.note_mode(name);
        }
        self.major_modes.defs.insert(name, mode);
        Ok(())
    }

    /// Whether `name` is a major mode.
    pub fn is_major_mode(&self, name: &str) -> bool {
        self.major_modes.defs.contains_key(name)
    }

    /// `name` and the modes it derives from, nearest first. Empty for no mode.
    fn major_mode_chain_of(&self, name: &str) -> Vec<&'static str> {
        let mut chain = Vec::new();
        let mut next = self.major_modes.defs.get(name).map(|m| m.name);
        while let Some(m) = next {
            if chain.contains(&m) {
                break;
            }
            chain.push(m);
            next = self.major_modes.defs.get(m).and_then(|d| d.parent);
        }
        chain
    }

    /// The major mode of `buffer`, if it has one.
    pub fn major_mode(&self, buffer: BufferId) -> Option<&'static str> {
        self.major_modes.of.get(&buffer).copied()
    }

    /// The major mode of `buffer` and the modes it derives from, nearest first (what the
    /// Lisp's `major-mode` query answers).
    pub fn major_mode_chain(&self, buffer: BufferId) -> Vec<&'static str> {
        self.major_mode(buffer)
            .map(|m| self.major_mode_chain_of(m))
            .unwrap_or_default()
    }

    /// Whether `buffer`'s major mode is `mode` or derives from it (Emacs's
    /// `derived-mode-p`).
    pub fn derived_mode_p(&self, buffer: BufferId, mode: &str) -> bool {
        self.major_mode_chain(buffer).contains(&mode)
    }

    /// What the mode line calls `buffer`'s major mode, if it has one.
    pub fn major_mode_name(&self, buffer: BufferId) -> Option<&'static str> {
        let mode = self.major_mode(buffer)?;
        self.major_modes.defs.get(mode).map(|m| m.mode_name)
    }

    /// Every major mode, by name.
    pub fn major_modes(&self) -> Vec<MajorModeInfo> {
        self.major_modes
            .defs
            .values()
            .map(|m| MajorModeInfo {
                name: m.name,
                parent: m.parent,
                doc: m.doc,
                mode_name: m.mode_name,
                layer: m.layer,
                language: m.language,
                source: m.source.clone(),
                package: m
                    .package
                    .clone()
                    .or_else(|| self.major_modes.owners.get(m.name).map(|p| (*p).to_owned())),
            })
            .collect()
    }

    /// The layers a chain of modes brings, the farthest parent's first: each mode's layer
    /// and its layers for the input states.
    fn chain_layers(&self, chain: &[&'static str]) -> Vec<String> {
        chain
            .iter()
            .rev()
            .filter_map(|m| self.major_modes.defs.get(m).and_then(|d| d.layer))
            .flat_map(layer_with_states)
            .collect()
    }

    /// Turn `buffer` to major mode `name`: the old mode's layers go, the new one's and its
    /// parents' come, the buffer takes the nearest language of the chain, and the hooks run
    /// (each parent's, the farthest first, then the mode's own, then
    /// `after-change-major-mode-hook`). Turning a buffer to the mode it has runs them again,
    /// as Emacs does.
    pub fn set_major_mode(&mut self, buffer: BufferId, name: &str) -> Result<(), WireError> {
        let file = self.buffer_file(buffer).map(Path::to_owned);
        self.set_major_mode_for(buffer, name, file.as_deref())
    }

    /// Turn `buffer` to mode `name` unless it has that mode already, without running its
    /// hooks again: what the core does when it makes a buffer of a kind (a terminal, a
    /// help buffer, a web page) or turns one into another kind.
    pub(crate) fn give_major_mode(&mut self, buffer: BufferId, name: &str) {
        if self.major_mode(buffer) != Some(name) {
            let _ = self.set_major_mode(buffer, name);
        }
    }

    /// How far along the chain of `buffer`'s major mode the mode is whose layer `layer` is
    /// (or is one of the state layers of, `L/normal`): 0 for the buffer's mode, 1 for its
    /// parent, and so on. `None` for a layer no mode of the chain brings. Does not allocate.
    pub(crate) fn mode_layer_distance(&self, buffer: BufferId, layer: &str) -> Option<usize> {
        let base = match layer.rsplit_once('/') {
            Some((base, state)) if crate::focus::INPUT_STATES.contains(&state) => base,
            _ => layer,
        };
        let mut next = self.major_mode(buffer);
        let mut distance = 0;
        while let Some(m) = next {
            let def = self.major_modes.defs.get(m)?;
            if def.layer.is_some_and(|l| l == base) {
                return Some(distance);
            }
            distance += 1;
            if distance > self.major_modes.defs.len() {
                return None;
            }
            next = def.parent;
        }
        None
    }

    /// Whether mode `mode` is `ancestor` or derives from it.
    pub(crate) fn mode_derives_from(&self, mode: &str, ancestor: &str) -> bool {
        self.major_mode_chain_of(mode).contains(&ancestor)
    }

    /// [`Editor::set_major_mode`] of a buffer that visits `file`, which it may not have
    /// been told yet (a file being visited).
    fn set_major_mode_for(
        &mut self,
        buffer: BufferId,
        name: &str,
        file: Option<&Path>,
    ) -> Result<(), WireError> {
        self.buf(buffer)?;
        let chain = self.major_mode_chain_of(name);
        let Some(&mode) = chain.first() else {
            return Err(WireError::new(BAD_INPUT, format!("no major mode {name}")));
        };
        let old = self.major_mode_chain(buffer);
        for layer in self.chain_layers(&old) {
            if self.has_layer(&layer) {
                self.set_layer_enabled_in(&layer, buffer, false)?;
            }
        }
        for layer in self.chain_layers(&chain) {
            if self.has_layer(&layer) {
                self.set_layer_enabled_in(&layer, buffer, true)?;
            }
        }
        self.major_modes.of.insert(buffer, mode);
        let language = chain
            .iter()
            .filter_map(|m| self.major_modes.defs.get(m))
            .find_map(|d| {
                let by_file = file.zip(d.file_language).and_then(|(path, f)| f(path));
                by_file.or(d.language.map(Some))
            })
            .flatten();
        if language.is_some() || self.buffer_language(buffer).is_some() {
            self.set_buffer_language(buffer, language)?;
        }
        let args = vec![Value::Int(i64::try_from(buffer).unwrap_or(i64::MAX))];
        // The bodies run before the hooks, as part of the command that turned the mode on
        // (decision 0078): the Lisp is handed `run-mode-body` when that command returns.
        if chain
            .iter()
            .any(|m| self.major_modes.defs.get(m).is_some_and(|d| d.body))
        {
            let defs = &self.major_modes.defs;
            self.major_modes
                .due
                .retain(|(b, m, _)| *b != buffer || !defs.contains_key(m));
            let request = self.deferred_request();
            self.major_modes.due.push((buffer, mode, request));
        }
        for m in chain.iter().rev() {
            self.queue_lisp_hook(&format!("{m}-hook"), args.clone());
        }
        self.run_hook::<event::AfterChangeMajorMode>(args, |ed, f| f(ed, buffer));
        Ok(())
    }

    /// Give the buffer that visits `path` its major mode: the first entry of
    /// `auto-mode-alist` that matches the file's name and names a mode, else the built-in
    /// mode of the language the name says. As Emacs's `set-auto-mode`, a backup or version
    /// suffix (`~`, `.~3~`) is taken off the name first, and the entries are tried again
    /// ignoring case when none matched with it (`auto-mode-case-fold`). An entry that names
    /// the stub of a package not loaded yet (use-package's `#:mode`) loads the package and
    /// turns the buffer to the mode once it has, as Emacs's autoload; meanwhile the buffer
    /// has the built-in mode its name says, if any. Returns the mode given now, if one was.
    pub fn set_auto_mode(
        &mut self,
        buffer: BufferId,
        path: &std::path::Path,
    ) -> Option<&'static str> {
        let whole = path.to_string_lossy();
        let name = sans_versions(&whole);
        let entries = self.auto_mode_entries();
        let listed = [false, true].into_iter().find_map(|fold| {
            entries.iter().find_map(|(regexp, mode)| {
                let matches = auto_mode_regexp(regexp, fold).is_some_and(|re| re.is_match(name));
                matches
                    .then_some(mode)
                    .filter(|m| self.mode_usable(m) || self.auto_mode_stub(m))
            })
        });
        let defined = listed.and_then(|m| self.major_modes.defs.get(m.as_str()).map(|d| d.name));
        if let (Some(stub), None) = (listed, defined) {
            if let Err(e) = self.use_package_auto_mode(buffer, stub) {
                self.set_message(e.message);
            }
        }
        let mode = defined.or_else(|| builtin_mode_for_path(Path::new(name)))?;
        self.set_major_mode_for(buffer, mode, Some(path)).ok()?;
        Some(mode)
    }

    /// Whether mode `name` exists and its package (a Lisp one) is not disabled.
    fn mode_usable(&self, name: &str) -> bool {
        let Some(mode) = self.major_modes.defs.get(name) else {
            return false;
        };
        mode.package
            .as_deref()
            .is_none_or(|source| self.disabled_lisp_package_of(source).is_none())
    }

    /// `auto-mode-alist` as (regexp, mode) pairs.
    fn auto_mode_entries(&self) -> Vec<(String, String)> {
        let Some(Value::List(entries)) = self.setting_value(AUTO_MODE_ALIST) else {
            return Vec::new();
        };
        entries
            .iter()
            .filter_map(|entry| match entry {
                Value::List(pair) => match pair.as_slice() {
                    [Value::Str(regexp), Value::Str(mode)] => Some((regexp.clone(), mode.clone())),
                    _ => None,
                },
                _ => None,
            })
            .collect()
    }

    /// Each major mode's hook, as events Lisp can name.
    pub(crate) fn major_mode_hook_infos(&self) -> Vec<EventInfo> {
        self.major_modes
            .defs
            .values()
            .map(|m| EventInfo {
                name: intern(&format!("{}-hook", m.name)),
                doc: intern(&format!(
                    "Run after a buffer was turned to {} or to a mode derived from it, with the \
                     buffer.\n",
                    m.name
                )),
                args: &["buffer"],
                lisp: true,
                owner_only: false,
            })
            .collect()
    }

    /// Take away major mode `name` and the modes derived from it: their commands, and the
    /// mode of the buffers in them, which have none after.
    pub(crate) fn remove_major_mode(&mut self, name: &str) {
        let gone: Vec<&'static str> = self
            .major_modes
            .defs
            .keys()
            .copied()
            .filter(|m| self.major_mode_chain_of(m).contains(&name))
            .collect();
        let buffers: Vec<BufferId> = self
            .major_modes
            .of
            .iter()
            .filter(|(_, m)| gone.contains(m))
            .map(|(b, _)| *b)
            .collect();
        for buffer in buffers {
            for layer in self.chain_layers(&self.major_mode_chain(buffer)) {
                if self.has_layer(&layer) {
                    let _ = self.set_layer_enabled_in(&layer, buffer, false);
                }
            }
            self.major_modes.of.remove(&buffer);
        }
        for mode in gone {
            self.major_modes.defs.remove(mode);
            self.major_modes.owners.remove(mode);
            self.remove_command(mode);
        }
    }

    /// A buffer that is gone takes its mode with it.
    pub(crate) fn major_modes_forget_buffer(&mut self, buffer: BufferId) {
        self.major_modes.of.remove(&buffer);
        self.major_modes.due.retain(|(b, _, _)| *b != buffer);
    }

    /// A minor mode with a Lisp body was turned on or off in `buffer` (decision 0123): its
    /// body runs as the rest of the command, as a major mode's does.
    pub(crate) fn mode_body_due(&mut self, buffer: BufferId, mode: &'static str) {
        self.major_modes
            .due
            .retain(|(b, m, _)| !(*b == buffer && *m == mode));
        let request = self.deferred_request();
        self.major_modes.due.push((buffer, mode, request));
    }

    /// The next mode body due, as the arguments of `run-mode-body`: the mode and the
    /// buffer.
    pub(crate) fn next_mode_body(&mut self) -> Option<Vec<Value>> {
        if self.major_modes.due.is_empty() {
            return None;
        }
        let (buffer, mode, _) = self.major_modes.due.remove(0);
        Some(vec![
            Value::Str(mode.to_owned()),
            Value::Int(i64::try_from(buffer).unwrap_or(i64::MAX)),
        ])
    }

    /// The mode bodies due that no command ran: a buffer given its mode outside one (a
    /// file visited from outside). The front end runs each as `run-mode-body` with these
    /// arguments, as a command of its own, for the principal given with it, the one that
    /// acted when the buffer was given its mode (remote control's `open`), read again,
    /// in the chain it acted in, not the mode's definer (spec/security/principals.md#R49.4,
    /// R76, R88).
    pub fn take_mode_bodies(&mut self) -> Vec<(Vec<Value>, crate::principal::Request)> {
        let mut out = Vec::new();
        while let Some((_, _, request)) = self.major_modes.due.first() {
            let request = request.clone();
            let Some(args) = self.next_mode_body() else {
                break;
            };
            out.push((args, request));
        }
        out
    }

    /// The request served now, as work it defers keeps it: its principal read again
    /// (R81) and its chain (R88).
    pub(crate) fn deferred_request(&self) -> crate::principal::Request {
        crate::principal::Request {
            principal: self.acting.replayed(),
            chain: self.acting_chain.clone(),
        }
    }

    /// Define a major mode for the Lisp runtime's file `package` (`define-derived-mode`).
    /// The core's and the native packages' modes cannot be redefined.
    #[allow(clippy::too_many_arguments)]
    pub fn define_lisp_major_mode(
        &mut self,
        name: &str,
        parent: Option<&str>,
        doc: &str,
        mode_name: &str,
        layer: Option<&str>,
        source: SourceLoc,
        package: Option<String>,
        body: bool,
    ) -> Result<(), WireError> {
        match self.major_modes.defs.get(name) {
            Some(m) if m.package.is_none() => {
                return Err(WireError::new(
                    BAD_INPUT,
                    format!("{name} is edom's mode, or a native package's"),
                ));
            }
            // At most LISP_MODES_MAX from Lisp (R66); defining one again is allowed.
            None if self
                .major_modes
                .defs
                .values()
                .filter(|m| m.package.is_some())
                .count()
                >= crate::mode::LISP_MODES_MAX =>
            {
                return Err(WireError::new(
                    BAD_INPUT,
                    format!(
                        "{name}: {} major modes are defined from Lisp already",
                        crate::mode::LISP_MODES_MAX
                    ),
                ));
            }
            // A guarded package takes over no other principal's mode (control-library.md
            // R119); the owner's code may.
            Some(m) if m.package.as_deref() != package.as_deref() => {
                if let Some(principal) = package
                    .as_deref()
                    .and_then(|p| self.principal_of_package(p))
                {
                    return Err(crate::editor::redefinition_refused(
                        &principal,
                        name,
                        m.package.as_deref().unwrap_or(""),
                    ));
                }
            }
            _ => {}
        }
        // Nor borrows a layer that is not its own (keymaps.md R95).
        if let (Some(layer), Some(principal)) = (
            layer,
            package
                .as_deref()
                .and_then(|p| self.principal_of_package(p)),
        ) {
            self.package_may_own_layer(&principal, layer)?;
        }
        let mut mode = MajorMode::new(intern(name), intern(doc), source);
        if !mode_name.is_empty() {
            mode = mode.mode_name(intern(mode_name));
        }
        mode.parent = parent.map(intern);
        mode.layer = layer.map(intern);
        mode.package = Some(package.unwrap_or_default());
        mode.body = body;
        self.define_major_mode(mode)?;
        // Its body may edit: the command that runs it is held to what the body may do.
        if body {
            if let Some(command) = self.commands.get_mut(name) {
                command.spec.effect = Effect::Reversible;
            }
        }
        Ok(())
    }

    /// The Lisp package that defined major mode `name`, if one did.
    pub(crate) fn major_mode_package(&self, name: &str) -> Option<&str> {
        self.major_modes
            .defs
            .get(name)
            .and_then(|m| m.package.as_deref())
    }

    /// Whether `layer` is the layer of a major mode a guarded package defined.
    pub(crate) fn major_mode_layer_guarded(&self, layer: &str) -> bool {
        self.major_modes.defs.values().any(|m| {
            m.layer == Some(layer)
                && m.package
                    .as_deref()
                    .is_some_and(|p| !self.is_owner_package(p))
        })
    }

    /// Whether `layer` is the layer of a major mode `package` defined.
    pub(crate) fn major_mode_layer_of(&self, layer: &str, package: &str) -> bool {
        self.major_modes
            .defs
            .values()
            .any(|m| m.layer == Some(layer) && m.package.as_deref() == Some(package))
    }

    /// `reload-init`: the major modes the old runtime defined go with it.
    pub(crate) fn forget_lisp_major_modes(&mut self) {
        let lisp: Vec<&'static str> = self
            .major_modes
            .defs
            .values()
            .filter(|m| m.package.is_some())
            .map(|m| m.name)
            .collect();
        for name in lisp {
            self.remove_major_mode(name);
        }
    }
}

/// `name` without a backup or version suffix, as Emacs's `file-name-sans-versions`: a final
/// `~`, and before it `.~` and a version (letters, digits and `-:#@^._`).
fn sans_versions(name: &str) -> &str {
    let Some(rest) = name.strip_suffix('~') else {
        return name;
    };
    if let Some(at) = rest.rfind(".~") {
        let version = &rest[at + 2..];
        if !version.is_empty()
            && version
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-:#@^._".contains(c))
        {
            return &rest[..at];
        }
    }
    rest
}

/// The most compiled entries [`auto_mode_regexp`] keeps; past it the cache starts again.
const AUTO_MODE_CACHE: usize = 4096;

// See spec/engine/syntax#R47.
/// An entry's regular expression, compiled once per text and case and kept: visiting a
/// file costs matches, not compilations.
fn auto_mode_regexp(regexp: &str, fold: bool) -> Option<regex::Regex> {
    type Cache = std::collections::HashMap<(String, bool), Option<regex::Regex>>;
    static COMPILED: std::sync::OnceLock<std::sync::Mutex<Cache>> = std::sync::OnceLock::new();
    let cache = COMPILED.get_or_init(Default::default);
    let key = (regexp.to_owned(), fold);
    if let Some(found) = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&key)
    {
        return found.clone();
    }
    let compiled = compile_auto_mode_regexp(regexp, fold);
    let mut cache = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if cache.len() >= AUTO_MODE_CACHE {
        cache.clear();
    }
    cache.insert(key, compiled.clone());
    compiled
}

#[cfg(test)]
static COMPILED_TIMES: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// [`auto_mode_regexp`], compiled now.
fn compile_auto_mode_regexp(regexp: &str, fold: bool) -> Option<regex::Regex> {
    #[cfg(test)]
    COMPILED_TIMES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(regexp.to_owned());
    if !fold {
        return crate::evil::align::emacs_regexp(regexp).ok();
    }
    let source = crate::evil::align::emacs_regexp_source(regexp).ok()?;
    regex::RegexBuilder::new(&source)
        .case_insensitive(true)
        .build()
        .ok()
}

/// `auto-mode-alist` takes pairs of a regular expression that compiles and a mode's name.
fn check_auto_mode_alist(ed: &mut Editor, _buffer: Option<BufferId>) -> Result<(), WireError> {
    let Some(Value::List(entries)) = ed.setting_value(AUTO_MODE_ALIST) else {
        return Ok(());
    };
    for entry in &entries {
        let Value::List(pair) = entry else {
            return Err(bad_entry(entry));
        };
        let [Value::Str(regexp), Value::Str(_mode)] = pair.as_slice() else {
            return Err(bad_entry(entry));
        };
        crate::evil::align::emacs_regexp(regexp).map_err(|why| {
            WireError::new(BAD_INPUT, format!("auto-mode-alist: {regexp:?}: {why}"))
        })?;
    }
    Ok(())
}

fn bad_entry(entry: &Value) -> WireError {
    WireError::new(
        BAD_INPUT,
        format!(
            "auto-mode-alist takes pairs of a regular expression and a mode, as \
             (\"\\\\.foo\\\\'\" . foo-mode), not {entry:?}"
        ),
    )
}

static PAIR: SettingKind = SettingKind::ListOf(&SettingKind::Str);

/// The built-in modes, and `auto-mode-alist`.
pub(crate) fn install(ed: &mut Editor) {
    ed.define_core_setting(
        crate::settings::spec(
            AUTO_MODE_ALIST,
            SettingKind::ListOf(&PAIR),
            Value::List(Vec::new()),
            "Which major mode a visited file's buffer gets, by its name: pairs of an Emacs \
             regular expression searched in the file's whole path as the visit named it \
             (without a backup suffix such as ~) and a mode, the first that matches winning, \
             then the first that matches ignoring case, as (add-to-list 'auto-mode-alist \
             '(\"\\\\.foo\\\\'\" . foo-mode)). A file no pair matches gets the mode of \
             its language, as edom names languages by file names (rust-mode for .rs, \
             markdown-mode for .md, ...).",
        ),
        Some(check_auto_mode_alist),
    );
    let builtin = |name: &'static str, doc: &'static str| MajorMode::new(name, doc, crate::here!());
    let modes = [
        builtin(
            FUNDAMENTAL_MODE,
            "The mode that is no particular mode: every major mode derives from it.",
        ),
        builtin(
            TEXT_MODE,
            "A mode for writing text meant for people to read.",
        )
        .parent(FUNDAMENTAL_MODE),
        builtin(
            "prog-mode",
            "A mode for editing programs: the parent of the languages' modes.",
        )
        .parent(FUNDAMENTAL_MODE),
    ];
    for mode in modes {
        ed.define_major_mode(mode).expect("a built-in mode");
    }
    for (name, language, mode_name) in OLDER_MODES {
        let doc = intern(&format!(
            "A mode for {} files, highlighted and indented as {}; its files get its \
             tree-sitter mode, {}, which derives from it.",
            language.name(),
            language.name(),
            mode_of_language(language)
        ));
        let mode = MajorMode::new(name, doc, crate::here!())
            .parent("prog-mode")
            .mode_name(mode_name)
            .language(language);
        ed.define_major_mode(mode).expect("a built-in mode");
    }
    for (name, mode_name, _) in PLAIN_MODES {
        let doc = intern(&format!(
            "A mode for {mode_name} files, which edom does not highlight: it has no grammar \
             for them."
        ));
        let mode = MajorMode::new(name, doc, crate::here!())
            .parent("prog-mode")
            .mode_name(mode_name);
        ed.define_major_mode(mode).expect("a built-in mode");
    }
    for language in Language::ALL {
        let (name, parent, mode_name) = language_mode(language);
        let doc = intern(&format!(
            "A mode for {} files, highlighted and indented as {}.",
            language.name(),
            language.name()
        ));
        let mut mode = MajorMode::new(name, doc, crate::here!())
            .parent(parent)
            .mode_name(mode_name)
            .language(language);
        if language == Language::Agda {
            mode = mode.file_language(agda_file_language);
        }
        ed.define_major_mode(mode).expect("a built-in mode");
    }
    // The modes of the buffers edom makes of a kind, under Emacs's names; each derives from
    // special-mode where Emacs's does. Their mode line names are what the mode line called
    // these buffers before they had modes.
    let special = |name: &'static str, mode_name: &'static str, doc: &'static str| {
        MajorMode::new(name, doc, crate::here!())
            .parent(SPECIAL_MODE)
            .mode_name(mode_name)
    };
    let kinds = [
        builtin(
            "org-mode",
            "A mode for Org files: text, with headings edom's outline knows.",
        )
        .parent(TEXT_MODE),
        builtin(
            SPECIAL_MODE,
            "The parent of the modes of buffers edom writes for you to read rather than \
             edit: help, lists, logs, pages. Its keys (special-mode-map): q quit-window, \
             g revert-buffer, SPC and S-SPC (DEL) scroll, < and > to the ends, h and ? \
             describe-mode; in evil's normal state q and g r.",
        )
        .parent(FUNDAMENTAL_MODE)
        .layer(SPECIAL_MODE_MAP),
        // Emacs's vterm-mode derives from fundamental-mode, as term-mode does.
        builtin(
            TERMINAL_MODE,
            "The mode of terminals: a program's screen in a buffer, its keys sent to the \
             program (as Emacs's vterm-mode).",
        )
        .parent(FUNDAMENTAL_MODE)
        .mode_name("Terminal"),
        special(
            WEB_MODE,
            "Web",
            "The mode of web pages shown by the system's web view (as Emacs's \
             xwidget-webkit-mode, which shows them with WebKit too).",
        ),
        special(
            EWW_MODE,
            "Page",
            "The mode of web pages edom fetched and rendered itself (as Emacs's eww-mode).",
        ),
        special(
            PDF_MODE,
            "PDFView",
            "The mode of PDF documents, shown a page at a time (as pdf-tools' pdf-view-mode).",
        ),
        special(
            IMAGE_MODE,
            "Image",
            "The mode of image files, shown as a page (as Emacs's image-mode).",
        ),
        special(
            HELP_MODE,
            "Help",
            "The mode of *Help*: what describe-key, describe-function, describe-variable and \
             describe-mode say.",
        ),
        special(
            "messages-buffer-mode",
            "Messages",
            "The mode of *Messages*, the log of what the echo area said.",
        ),
        special(
            TABULATED_LIST_MODE,
            "Tabulated",
            "The parent of the modes of lists of things, a row each (bookmarks, packages).",
        ),
        special(
            "package-menu-mode",
            "Package Menu",
            "The mode of *Packages*, the list of edom's packages (list-packages).",
        )
        .parent(TABULATED_LIST_MODE),
        special(
            "Custom-mode",
            "Settings",
            "The mode of *Settings*, the list of settings (list-settings).",
        ),
        special(
            "undo-tree-visualizer-mode",
            "undo-tree-visualizer",
            "The mode of *undo-tree*, the tree of a buffer's undo history.",
        ),
    ];
    for mode in kinds {
        ed.define_major_mode(mode).expect("a built-in mode");
    }
    // special-mode-map's keys, Emacs's; evil-collection's in normal state.
    let normal = format!("{SPECIAL_MODE_MAP}/normal");
    for (layer, key, command) in [
        (SPECIAL_MODE_MAP, "q", "quit-window"),
        (SPECIAL_MODE_MAP, "g", "revert-buffer"),
        (SPECIAL_MODE_MAP, "SPC", "scroll-up-command"),
        (SPECIAL_MODE_MAP, "S-SPC", "scroll-down-command"),
        (SPECIAL_MODE_MAP, "DEL", "scroll-down-command"),
        (SPECIAL_MODE_MAP, "<", "beginning-of-buffer"),
        (SPECIAL_MODE_MAP, ">", "end-of-buffer"),
        (SPECIAL_MODE_MAP, "h", "describe-mode"),
        (SPECIAL_MODE_MAP, "?", "describe-mode"),
        (normal.as_str(), "q", "quit-window"),
        (normal.as_str(), "g r", "revert-buffer"),
    ] {
        ed.bind_key_str(layer, key, command)
            .expect("special-mode-map's keys");
    }
}

/// The mode of terminal buffers.
pub const TERMINAL_MODE: &str = "vterm-mode";
/// The mode of web pages in the system's web view.
pub const WEB_MODE: &str = "xwidget-webkit-mode";
/// The mode of pages edom renders itself.
pub const EWW_MODE: &str = "eww-mode";
/// The mode of PDF buffers.
pub const PDF_MODE: &str = "pdf-view-mode";
/// The mode of image files, in PDF buffers too.
pub const IMAGE_MODE: &str = "image-mode";
/// The mode of `*Help*`.
pub const HELP_MODE: &str = "help-mode";
/// The parent of the modes of lists, a row each.
pub const TABULATED_LIST_MODE: &str = "tabulated-list-mode";

#[cfg(test)]
mod tests {
    // spec: engine/syntax#R47
    #[test]
    fn an_auto_mode_regexp_is_compiled_once() {
        let regexp = "\\.only-in-this-test-[0-9]+\\'";
        for _ in 0..5 {
            assert!(super::auto_mode_regexp(regexp, false).is_some());
            assert!(super::auto_mode_regexp(regexp, true).is_some());
        }
        let times = super::COMPILED_TIMES
            .lock()
            .unwrap()
            .iter()
            .filter(|r| *r == regexp)
            .count();
        assert_eq!(times, 2, "once per case");
    }

    use super::*;

    // spec: engine/syntax#R33
    #[test]
    fn modes_are_named_as_emacs_names_them() {
        assert_eq!(pretty("emacs-lisp-mode"), "Emacs-Lisp");
        assert_eq!(pretty("toy-mode"), "Toy");
        assert_eq!(mode_of_language(Language::Elisp), "emacs-lisp-mode");
        assert_eq!(mode_of_language(Language::Markdown), "markdown-mode");
        assert_eq!(mode_of_language(Language::Cpp), "c++-ts-mode");
    }

    // spec: engine/syntax#R33, engine/syntax#R35
    #[test]
    fn files_get_the_modes_of_their_languages() {
        let of = |name: &str| builtin_mode_for_path(Path::new(name));
        for (file, mode) in [
            ("app.js", "js-ts-mode"),
            ("index.ts", "typescript-ts-mode"),
            ("App.tsx", "tsx-ts-mode"),
            ("main.go", "go-ts-mode"),
            ("main.c", "c-ts-mode"),
            ("main.cpp", "c++-ts-mode"),
            ("index.html", "html-ts-mode"),
            ("site.css", "css-ts-mode"),
            ("init.lua", "lua-ts-mode"),
            ("Section2.lamd", "lamd-ts-mode"),
            ("Base.antt", "antt-ts-mode"),
            ("build.zig", "zig-mode"),
            ("Main.hs", "haskell-mode"),
            ("main.rs", "rust-mode"),
        ] {
            assert_eq!(of(file), Some(mode), "{file}");
        }
        assert_eq!(of("LICENSE"), None);
    }
}
