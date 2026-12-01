//! Commands, prompts and minor modes as a package defines them: the core's builders, with
//! handlers that are lent an [`Ed`].

use std::sync::Arc;

use edom_core::{
    AfterPrompt, BufferId, Candidate, Category, Editor, Effect, Invocation, PathCompletion,
    SourceLoc, Value, WireError,
};

use crate::Ed;

/// A native command, to define with [`Ed::define_command`] (decision 0059): its name,
/// effect class, docstring and source, the keys it is bound to by default, and what it
/// runs.
///
/// ```ignore
/// ed.define_command(
///     Command::new("helia-notes-find", Effect::External, "Find a note.", here!())
///         .keys(&[(GLOBAL_LAYER, "C-c n f")])
///         .run(|ed, inv| ed.helia_notes_find(inv.buffer)),
/// );
/// ```
pub struct Command {
    inner: edom_core::Command,
}

impl Command {
    pub fn new(
        name: impl Into<String>,
        effect: Effect,
        doc: impl Into<String>,
        source: SourceLoc,
    ) -> Command {
        Command {
            inner: edom_core::Command::new(name, effect, doc, source),
        }
    }

    /// Bind it by default to each `(layer, key)` given (keys as `"C-c u"`), besides those
    /// given already.
    pub fn keys(self, keys: &[(&str, &str)]) -> Command {
        Command {
            inner: self.inner.keys(keys),
        }
    }

    /// What it runs: the handler, called with the editor and how it was invoked.
    pub fn run(
        self,
        run: impl Fn(&mut Ed<'_>, &Invocation) -> Result<(), WireError> + Send + Sync + 'static,
    ) -> Command {
        Command {
            inner: self
                .inner
                .run(move |editor: &mut Editor, inv: &Invocation| run(&mut Ed::new(editor), inv)),
        }
    }

    /// What it runs, as [`Command::run`], and the value it returns: what `run-command`
    /// answers, from any language (decision 0184).
    pub fn returns(
        self,
        run: impl Fn(&mut Ed<'_>, &Invocation) -> Result<Value, WireError> + Send + Sync + 'static,
    ) -> Command {
        Command {
            inner: self
                .inner
                .returns(move |editor: &mut Editor, inv: &Invocation| {
                    run(&mut Ed::new(editor), inv)
                }),
        }
    }

    /// Its name.
    pub fn name(&self) -> &str {
        self.inner.name()
    }

    pub(crate) fn into_core(self) -> edom_core::Command {
        self.inner
    }
}

/// A function of the export registry, to define with [`Ed::define_function`] (decision
/// 0184): its name, docstring and source, and what it runs. Other packages and the Lisp
/// call it by name with [`Ed::call`], `(NAME ARG ...)` in the control Lisp, or `funcall`
/// in Elisp; another principal than its package needs a `function` grant.
///
/// ```ignore
/// ed.define_function(
///     Function::new("edom-tally-count", "How many were counted.", here!())
///         .run(|ed, _args| Ok(Value::Int(ed.package_state::<Tally>().map_or(0, |t| t.n)))),
/// )?;
/// ```
pub struct Function {
    inner: edom_core::Function,
}

impl Function {
    /// A function answered at once, declared `reversible` until [`Function::effect`] says
    /// otherwise.
    pub fn new(name: impl Into<String>, doc: impl Into<String>, source: SourceLoc) -> Function {
        Function {
            inner: edom_core::Function::new(name, doc, source),
        }
    }

    /// The class of what it does: code held to a weaker class does not call it.
    pub fn effect(self, effect: Effect) -> Function {
        Function {
            inner: self.inner.effect(effect),
        }
    }

    /// Only the owner's own code calls it, never another principal, granted or not.
    pub fn owner_only(self) -> Function {
        Function {
            inner: self.inner.owner_only(),
        }
    }

    /// What it runs: the editor and the arguments, to its value.
    pub fn run(
        self,
        run: impl Fn(&mut Ed<'_>, &[Value]) -> Result<Value, WireError> + Send + Sync + 'static,
    ) -> Function {
        Function {
            inner: self
                .inner
                .run(move |editor: &mut Editor, args: &[Value]| run(&mut Ed::new(editor), args)),
        }
    }

    /// Its name.
    pub fn name(&self) -> &str {
        self.inner.name()
    }

    pub(crate) fn into_core(self) -> edom_core::Function {
        self.inner
    }
}

/// What happens with the string a prompt was answered with.
#[derive(Clone)]
pub enum PromptAction {
    /// Run the named command with the string as its one argument ([`Invocation::args`], or
    /// the `args` of the `invoke` for a Lisp command).
    Command(String),
    /// Call a function with the string.
    Call(PromptFn),
}

/// A function a prompt calls with the accepted string, after the minibuffer was left.
pub type PromptFn = Arc<dyn Fn(&mut Ed<'_>, &str) -> Result<AfterPrompt, WireError> + Send + Sync>;

/// A request to read a string in the minibuffer, to open with [`Ed::prompt`].
#[derive(Clone)]
pub struct Prompt {
    inner: edom_core::Prompt,
}

impl Prompt {
    /// A prompt with no candidates that accepts any input.
    pub fn new(prompt: impl Into<String>, action: PromptAction) -> Prompt {
        let action =
            match action {
                PromptAction::Command(name) => edom_core::PromptAction::Command(name),
                PromptAction::Call(call) => edom_core::PromptAction::Call(Arc::new(
                    move |editor: &mut Editor, answer: &str| call(&mut Ed::new(editor), answer),
                )),
            };
        Prompt {
            inner: edom_core::Prompt::new(prompt, action),
        }
    }

    /// A prompt whose answer is given to `action`.
    pub fn call(
        prompt: impl Into<String>,
        action: impl Fn(&mut Ed<'_>, &str) -> Result<AfterPrompt, WireError> + Send + Sync + 'static,
    ) -> Prompt {
        Prompt::new(prompt, PromptAction::Call(Arc::new(action)))
    }

    fn with(self, f: impl FnOnce(edom_core::Prompt) -> edom_core::Prompt) -> Prompt {
        Prompt {
            inner: f(self.inner),
        }
    }

    /// Remember what is picked from this prompt under the list name `list`, and offer the
    /// candidates picked most recently first (decisions 0049, 0200). A prompt that names
    /// none has its category's list, or, unless it keeps its order, its history's.
    pub fn sorted_by_use(self, list: impl Into<String>) -> Prompt {
        self.with(|p| p.sorted_by_use(list))
    }

    /// Keep the candidates in the order given within each tier of match: for lists whose
    /// order means something, such as places, a log, choices or the most recent first. Only
    /// a list named with [`Prompt::sorted_by_use`] goes before that order; a file prompt's
    /// recently opened files always do (decision 0200).
    pub fn keep_order(self) -> Prompt {
        self.with(|p| p.keep_order())
    }

    /// A prompt for a secret (a password, SEC-0078): the input is drawn as bullets, kept in
    /// no history, only a key the owner pressed accepts it, and when the prompt closes the
    /// input is cleared and the transaction log's record of the typing is blanked.
    pub fn secret(self) -> Prompt {
        self.with(|p| p.secret())
    }

    /// Keep accepted answers in the history `name`, which `M-p` and `M-n` walk.
    pub fn history(self, name: impl Into<String>) -> Prompt {
        self.with(|p| p.history(name))
    }

    /// `RET` accepts the input as typed, whatever candidate is selected: the candidates are
    /// completions that `TAB` puts into the input, as on vim's command line.
    pub fn takes_input(self, on: bool) -> Prompt {
        self.with(|p| p.takes_input(on))
    }

    /// A keymap layer that is on in the minibuffer while this prompt is open, above the
    /// minibuffer's own.
    pub fn layer(self, layer: impl Into<String>) -> Prompt {
        self.with(|p| p.layer(layer))
    }

    /// What the candidates stand for.
    pub fn category(self, category: Category) -> Prompt {
        self.with(|p| p.category(category))
    }

    /// Show the selected candidate's place in the window the prompt is opened from while
    /// the prompt is open (docs/design/decisions/pickers.md PICK-0006, PICK-0010).
    pub fn preview(self, on: bool) -> Prompt {
        self.with(|p| p.preview(on))
    }

    /// A prompt that only a key the owner pressed can accept: `exit-minibuffer` run by Lisp
    /// (`run-command`) is refused. For the questions that grant something outside the
    /// editor (SEC-0059).
    pub fn owner_only(self) -> Prompt {
        self.with(|p| p.owner_only())
    }

    /// The candidates: what the input is matched against, in the order to offer them.
    pub fn candidates(self, candidates: Vec<Candidate>) -> Prompt {
        self.with(|p| p.candidates(candidates))
    }

    /// Complete paths under a directory: the candidates are the entries of the directory
    /// the input names so far. It replaces [`Prompt::candidates`].
    pub fn completion(self, paths: PathCompletion) -> Prompt {
        self.with(|p| p.completion(paths))
    }

    /// Whether the answer must be one of the candidates.
    pub fn require_match(self, on: bool) -> Prompt {
        self.with(|p| p.require_match(on))
    }

    /// The input the prompt opens with.
    pub fn initial_input(self, input: impl Into<String>) -> Prompt {
        self.with(|p| p.initial_input(input))
    }

    pub(crate) fn into_core(self) -> edom_core::Prompt {
        self.inner
    }
}

/// A minor mode, to define with [`Ed::define_mode`] (decision 0057): its command, setting,
/// hook and `describe-mode` entry.
#[derive(Clone)]
pub struct Mode {
    inner: edom_core::package::Mode,
}

impl Mode {
    /// A buffer's mode named `name` (`auto-fill-mode`), documented by `doc` (what turning it
    /// on does), kept by the core until [`Mode::buffer_state`] or [`Mode::global_state`]
    /// says otherwise.
    pub fn new(name: &'static str, doc: &'static str, source: SourceLoc) -> Mode {
        Mode {
            inner: edom_core::package::Mode::new(name, doc, source),
        }
    }

    fn with(self, f: impl FnOnce(edom_core::package::Mode) -> edom_core::package::Mode) -> Mode {
        Mode {
            inner: f(self.inner),
        }
    }

    /// A global mode: on or off for every buffer at once (`which-key-mode`).
    pub fn global(self) -> Mode {
        self.with(|m| m.global())
    }

    /// The package keeps whether the mode is on in each buffer: `get` says, `set` turns it
    /// on or off.
    pub fn buffer_state(
        self,
        get: impl Fn(&Ed<'_>, BufferId) -> bool + Send + Sync + 'static,
        set: impl Fn(&mut Ed<'_>, BufferId, bool) -> Result<(), WireError> + Send + Sync + 'static,
    ) -> Mode {
        self.with(|m| {
            m.buffer_state(
                move |editor: &Editor, buffer| get(&Ed::shared(editor), buffer),
                move |editor: &mut Editor, buffer, on| set(&mut Ed::new(editor), buffer, on),
            )
        })
    }

    /// The package keeps whether the global mode is on. Makes the mode global.
    pub fn global_state(
        self,
        get: impl Fn(&Ed<'_>) -> bool + Send + Sync + 'static,
        set: impl Fn(&mut Ed<'_>, bool) -> Result<(), WireError> + Send + Sync + 'static,
    ) -> Mode {
        self.with(|m| {
            m.global_state(
                move |editor: &Editor| get(&Ed::shared(editor)),
                move |editor: &mut Editor, on| set(&mut Ed::new(editor), on),
            )
        })
    }

    /// `global-NAME` too, documented by `doc`: the mode in every buffer of text and in those
    /// made while it is on, as `get` and `set` say.
    pub fn globalized(
        self,
        doc: &'static str,
        get: impl Fn(&Ed<'_>) -> bool + Send + Sync + 'static,
        set: impl Fn(&mut Ed<'_>, bool) -> Result<(), WireError> + Send + Sync + 'static,
    ) -> Mode {
        self.with(|m| {
            m.globalized(
                doc,
                move |editor: &Editor| get(&Ed::shared(editor)),
                move |editor: &mut Editor, on| set(&mut Ed::new(editor), on),
            )
        })
    }

    /// What `describe-mode` and the mode line show while it is on (" Fill").
    pub fn lighter(self, lighter: &'static str) -> Mode {
        self.with(|m| m.lighter(lighter))
    }

    /// A keymap layer that is on wherever the mode is (in the buffer, or everywhere for a
    /// global mode). It is defined if it is not yet.
    pub fn layer(self, layer: &'static str) -> Mode {
        self.with(|m| m.layer(layer))
    }

    /// The effect class of its command (local unless said).
    pub fn effect(self, effect: Effect) -> Mode {
        self.with(|m| m.effect(effect))
    }

    /// Keys bound to its command: `(layer, key)`.
    pub fn keys(self, keys: &[(&'static str, &'static str)]) -> Mode {
        self.with(|m| m.keys(keys))
    }

    /// What its command says, in place of the usual "NAME mode enabled in current buffer".
    pub fn message(
        self,
        message: impl Fn(&Ed<'_>, BufferId, bool) -> String + Send + Sync + 'static,
    ) -> Mode {
        self.with(|m| {
            m.message(move |editor: &Editor, buffer, on| message(&Ed::shared(editor), buffer, on))
        })
    }

    pub fn name(&self) -> &'static str {
        self.inner.name()
    }

    pub(crate) fn into_core(self) -> edom_core::package::Mode {
        self.inner
    }
}
