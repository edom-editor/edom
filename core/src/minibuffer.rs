//! The minibuffer: prompts with completion.
//!
//! The minibuffer is a text node of the tree like any other buffer. A [`Prompt`] makes it the
//! current buffer, so the ordinary commands edit the input; accepting or aborting makes the
//! buffer that was current before current again. Its keys are bindings in keymap layers that
//! are on only in that buffer, so `describe-key` explains them. See
//! docs/design/decisions/minibuffer.md.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use edom_protocol::{BufferId, Effect, TxnSource, Value, WireError};

use crate::command::Command;
use crate::command::Invocation;
use crate::editor::{Editor, GLOBAL_LAYER};
use crate::evil::{EvilState, EVIL_LEADER_LAYER};
use crate::here;
use crate::txn::{Group, UndoTree};

/// The minibuffer's keys: accept, complete, abort, and moving through the candidates. On in the
/// minibuffer while a prompt is active.
pub const MINIBUFFER_LAYER: &str = "minibuffer";
/// `j`, `k` and `ESC` in evil normal state. On in the minibuffer in that state.
pub const MINIBUFFER_NORMAL_LAYER: &str = "minibuffer-normal";
/// `ESC` aborts. On in the minibuffer when evil is off.
pub const MINIBUFFER_EMACS_LAYER: &str = "minibuffer-emacs";
/// The minibuffer layers sit above the evil layers (at most 300) and below the prefix-argument
/// layer (1000).
pub const MINIBUFFER_PRECEDENCE: i32 = 400;
/// The name of the minibuffer's node.
pub const MINIBUFFER_NAME: &str = " *minibuffer*";

/// Error kind: a prompt is active and what was asked for cannot be done meanwhile.
pub const MINIBUFFER_ACTIVE: &str = "minibuffer-active";
/// Error kind: a minibuffer command ran with no prompt active.
pub const NO_MINIBUFFER: &str = "no-minibuffer";

/// Error kind: a prompt's action cannot use the string it was given.
pub const BAD_INPUT: &str = "bad-input";

/// The command `RET` runs in the minibuffer.
pub(crate) const EXIT_MINIBUFFER: &str = "exit-minibuffer";

impl Editor {
    /// `M-x`: read a command name and run it with `prefix_arg`.
    pub(crate) fn execute_extended_command(
        &mut self,
        prefix_arg: Option<i64>,
    ) -> Result<(), WireError> {
        let prompt = match prefix_arg {
            Some(n) => format!("{n} M-x "),
            None => "M-x ".to_owned(),
        };
        self.prompt_for_command(&prompt, "commands", move |_, name| {
            Ok(AfterPrompt::Run {
                command: name.to_owned(),
                prefix_arg,
                args: Vec::new(),
            })
        })
    }

    /// Refuse a Lisp batch that would change the minibuffer while it holds a question only
    /// the owner may answer ([`Prompt::owner_only`]): Lisp could otherwise type `always`
    /// for the owner, who then presses `RET` (SEC-0059's residual, SEC-0069).
    pub(crate) fn refuse_owner_prompt_edit(
        &self,
        principal: &crate::principal::Principal,
        buffer: BufferId,
        ops: &[edom_protocol::Op],
    ) -> Result<(), WireError> {
        // A question only the owner answers is nobody's to change; any other prompt only
        // its opener's (spec/security/principals.md#R24, minibuffer.md R85).
        let acting = principal.guarded_str();
        let not_theirs = |active: &&Minibuffer| {
            active.owner_only || acting.is_some_and(|who| self.prompt_opener() != Some(who))
        };
        let Some(active) = self.minibuffer().filter(not_theirs) else {
            return Ok(());
        };
        let minibuffer = active.buffer;
        let touches = |node: edom_protocol::NodeId| {
            self.tree.is_within(node, minibuffer) || self.tree.is_within(minibuffer, node)
        };
        let nodes = ops.iter().filter_map(|op| match op {
            edom_protocol::Op::SetPosition { node, .. }
            | edom_protocol::Op::RemoveNode { node }
            | edom_protocol::Op::SetAttr { node, .. } => Some(node),
            edom_protocol::Op::InsertNode { parent, .. } => Some(parent),
            edom_protocol::Op::MoveNode { node, .. } => Some(node),
            _ => None,
        });
        let moved_into = ops.iter().filter_map(|op| match op {
            edom_protocol::Op::MoveNode { parent, .. } => Some(parent),
            _ => None,
        });
        let tree_hit = nodes
            .chain(moved_into)
            .any(|node| matches!(node, edom_protocol::NodeRef::Id(id) if touches(*id)));
        if buffer == minibuffer || tree_hit {
            return Err(WireError::new(
                edom_protocol::error_kind::EFFECT_DENIED,
                "The minibuffer holds a question only the owner answers: Lisp may not change it",
            ));
        }
        Ok(())
    }
}

/// Refuse to accept a prompt that only the owner may answer unless the accepting command
/// ran from a key ([`Prompt::owner_only`]).
///
/// A key alone does not say the owner typed it: one fed by remote control (`keys`) runs
/// while remote control acts, and does not answer either (spec/security/grants-trust.md#R47).
fn refuse_unless_owner(ed: &mut Editor, inv: &crate::command::Invocation) -> Result<(), WireError> {
    let owner_only = ed.minibuffer().ok_or_else(not_active)?.owner_only;
    if owner_only {
        ed.decide_now(crate::principal::RequestKind::AnswerOwnerQuestion {
            by_key: inv.last_key.is_some(),
        })?;
    }
    Ok(())
}

/// One thing a prompt can complete to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// What is matched against the input and returned when the candidate is accepted.
    pub text: String,
    /// Shown next to the text. Not matched.
    pub annotation: Option<String>,
}

impl Candidate {
    pub fn new(text: impl Into<String>) -> Candidate {
        Candidate {
            text: text.into(),
            annotation: None,
        }
    }

    pub fn annotated(text: impl Into<String>, annotation: impl Into<String>) -> Candidate {
        Candidate {
            text: text.into(),
            annotation: Some(annotation.into()),
        }
    }
}

/// What a [`PromptFn`] wants done next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AfterPrompt {
    /// Nothing more.
    Done,
    /// Run this command as the outcome of the key that accepted the prompt. A Lisp command is
    /// handed back to the caller of [`Editor::handle_key`] as [`crate::KeyOutcome::Remote`].
    Run {
        command: String,
        prefix_arg: Option<i64>,
        args: Vec<Value>,
    },
}

/// A closure run with the accepted string, after the minibuffer has been left.
pub type PromptFn = Arc<dyn Fn(&mut Editor, &str) -> Result<AfterPrompt, WireError> + Send + Sync>;

/// What happens with the string a prompt was answered with.
#[derive(Clone)]
pub enum PromptAction {
    /// Run the named command with the string as its one argument ([`Invocation::args`], or the
    /// `args` of the `invoke` for a Lisp command).
    Command(String),
    /// Call a closure with the string.
    Call(PromptFn),
}

/// A completion source whose candidates depend on the input, such as the entries of the
/// directory a path names so far.
///
/// The input is split in two. The first [`CompletionSource::base_len`] bytes (`~/src/` of
/// `~/src/ma`) select the candidates; the rest is matched against them like the input of any
/// prompt. A candidate stands for the base followed by its text.
pub trait CompletionSource: Send + Sync {
    /// How many bytes at the start of `input` select the candidates. Must be at a character
    /// boundary.
    fn base_len(&self, input: &str) -> usize;

    /// The candidates for `base`, in the order to offer them. Called when a prompt opens and
    /// whenever the base changes, not for every key.
    fn candidates(&self, editor: &Editor, base: &str) -> Vec<Candidate>;

    /// Whether accepting this candidate should put it into the input and keep the prompt
    /// open, as for a directory.
    fn enters(&self, _candidate: &str) -> bool {
        false
    }

    /// What its candidates stand for, given to a prompt that says nothing else
    /// ([`Prompt::completion`]): a path completion's are files, so every prompt that
    /// completes paths is annotated and sorted as a file prompt (decision 0200).
    fn category(&self) -> Option<Category> {
        None
    }
}

/// A request to read a string in the minibuffer.
#[derive(Clone)]
pub struct Prompt {
    prompt: String,
    candidates: Vec<Candidate>,
    source: Option<Arc<dyn CompletionSource>>,
    require_match: bool,
    initial_input: String,
    action: PromptAction,
    dynamic: bool,
    category: Option<Category>,
    preview: bool,
    owner_only: bool,
    /// [`Prompt::typed_at_once`].
    typed_at_once: bool,
    history: Option<String>,
    takes_input: bool,
    layer: Option<String>,
    secret: bool,
    sorted_by_use: Option<String>,
    order: Order,
}

/// What a prompt's candidates stand for, so that a preview can show them and actions
/// ([`crate::pickers`], embark) can act on them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Category {
    /// A picker's candidates: what each stands for is the picker's to say.
    Picker,
    /// Each candidate, after the input's base, is a path; a relative one is relative to
    /// `dir`.
    Files { dir: PathBuf },
    /// Each candidate is the name of a buffer of the current workspace.
    Buffers,
    /// Each candidate is the name of a bookmark (the bookmarks package).
    Bookmarks,
    /// A URL prompt's candidates: the input, open pages, bookmarks and the history
    /// ([`crate::history`]).
    Urls,
    /// Each candidate is a buffer named `workspace/buffer`, or its name alone for one in no
    /// workspace (the buffers of every workspace).
    QualifiedBuffers,
    /// Each candidate is a command's name (M-x).
    Commands,
    /// Each candidate is a setting's name (`font`, `helia-author`), a hook's or a Lisp
    /// variable's (describe-variable, setopt).
    Variables,
    /// Each candidate is a package's name.
    Packages,
    /// Each candidate is a theme's name, or `auto`.
    Themes,
    /// Each candidate is a workspace's name.
    Workspaces,
    /// Each candidate is a project's directory, abbreviated (`~/src/edom`).
    Projects,
    /// Each candidate is an entry of the kill ring on one line
    /// ([`Editor::kill_ring_entry`]).
    KillRing,
    /// Each candidate is a face's name ([`Editor::face`]).
    Faces,
    /// Each candidate is a character's Unicode name (`insert-char`).
    Characters,
}

impl Category {
    /// Its name, as marginalia names a completion category: `file`, `buffer`, `command`.
    pub fn name(&self) -> &'static str {
        match self {
            Category::Picker => "picker",
            Category::Files { .. } => "file",
            Category::Buffers | Category::QualifiedBuffers => "buffer",
            Category::Bookmarks => "bookmark",
            Category::Urls => "url",
            Category::Commands => "command",
            Category::Variables => "variable",
            Category::Packages => "package",
            Category::Themes => "theme",
            Category::Workspaces => "workspace",
            Category::Projects => "project",
            Category::KillRing => "kill-ring",
            Category::Faces => "face",
            Category::Characters => "unicode-name",
        }
    }

    /// The list of picks a prompt of this category records its answers in and is ordered by,
    /// when the prompt names none ([`Prompt::sorted_by_use`], decision 0200): `file` for
    /// every file prompt, and lists by the category's name. None for buffers and projects,
    /// whose lists are the most recently used first already, nor for a picker, a URL prompt
    /// or the kill ring, which keep their own ranking or order.
    pub fn picks_list(&self) -> Option<&'static str> {
        match self {
            Category::Files { .. } => Some(crate::picks::FILES),
            Category::Commands => Some("commands"),
            Category::Themes => Some("themes"),
            Category::Workspaces => Some("workspaces"),
            Category::Bookmarks => Some("bookmarks"),
            Category::Variables | Category::Packages | Category::Faces | Category::Characters => {
                Some(self.name())
            }
            Category::Buffers
            | Category::QualifiedBuffers
            | Category::Projects
            | Category::Picker
            | Category::Urls
            | Category::KillRing => None,
        }
    }

    /// Whether annotators annotate its candidates ([`crate::package::service::Annotate`],
    /// the marginalia package). A picker's and a URL prompt's notes are their own lines'
    /// content (where a match is, a page's title), and stay.
    pub fn annotated(&self) -> bool {
        !matches!(self, Category::Picker | Category::Urls)
    }
}

/// What an annotator is asked about (decision 0058): one candidate of an open prompt.
#[derive(Debug, Clone, Copy)]
pub struct AnnotationRequest<'a> {
    pub category: &'a Category,
    /// The start of the input that selected the candidates (`~/src/` for a path).
    pub base: &'a str,
    pub text: &'a str,
    /// What the prompt itself said of the candidate, if anything (a Lisp variable's file and
    /// line, from describe-variable's Lisp half): an annotator may show it.
    pub note: Option<&'a str>,
}

/// How far a prompt has got whose candidates are found in the background
/// ([`Minibuffer::progress`]): a picker over a project's files or over search results.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Progress {
    /// How many candidates match the input. [`Minibuffer::candidates`] holds the best of
    /// them, not all.
    pub matched: usize,
    /// How many candidates there are to match, as far as they have been found.
    pub total: usize,
    /// Whether candidates are still being found.
    pub running: bool,
    /// Something to say in place of candidates, such as why there are none.
    pub note: Option<String>,
}

impl Prompt {
    /// A prompt with no candidates that accepts any input.
    pub fn new(prompt: impl Into<String>, action: PromptAction) -> Prompt {
        Prompt {
            prompt: prompt.into(),
            candidates: Vec::new(),
            source: None,
            require_match: false,
            initial_input: String::new(),
            action,
            dynamic: false,
            category: None,
            preview: false,
            owner_only: false,
            typed_at_once: false,
            history: None,
            takes_input: false,
            layer: None,
            secret: false,
            sorted_by_use: None,
            order: Order::Best,
        }
    }

    /// Remember what is picked from this prompt under the list name `list`, and offer the
    /// candidates picked most recently first (decisions 0049, 0200). A prompt that names
    /// none has the list of its category ([`Category::picks_list`]) or, unless it keeps its
    /// order, of its history (`history:NAME`).
    pub fn sorted_by_use(mut self, list: impl Into<String>) -> Prompt {
        self.sorted_by_use = Some(list.into());
        self
    }

    /// Keep the candidates in the order given within each tier of match: for lists whose
    /// order means something, such as places, a log, choices or the most recent first. Such
    /// a prompt is not ordered by its category's or history's picks, only by a list it names
    /// with [`Prompt::sorted_by_use`]; a file prompt is still ordered by the files picked
    /// and opened last, then the directory's order (decision 0200).
    pub fn keep_order(mut self) -> Prompt {
        self.order = Order::Source;
        self
    }

    /// A prompt for a secret (a password, SEC-0078): the input is drawn as bullets, kept in
    /// no history, only a key the owner pressed accepts it, and when the prompt closes the
    /// input is cleared and the transaction log's record of the typing is blanked.
    pub fn secret(mut self) -> Prompt {
        self.secret = true;
        self.owner_only = true;
        self.history = None;
        self
    }

    /// Keep accepted answers in the history `name`, which `M-p` and `M-n` walk. A secret
    /// prompt keeps none, whichever was said first.
    pub fn history(mut self, name: impl Into<String>) -> Prompt {
        if !self.secret {
            self.history = Some(name.into());
        }
        self
    }

    /// `RET` accepts the input as typed, whatever candidate is selected: the candidates
    /// are completions that `TAB` puts into the input, as on vim's command line.
    pub fn takes_input(mut self, on: bool) -> Prompt {
        self.takes_input = on;
        self
    }

    /// A keymap layer that is on in the minibuffer while this prompt is open, above the
    /// minibuffer's own (precedence above [`MINIBUFFER_PRECEDENCE`]).
    pub fn layer(mut self, layer: impl Into<String>) -> Prompt {
        self.layer = Some(layer.into());
        self
    }

    /// What the candidates stand for.
    pub fn category(mut self, category: Category) -> Prompt {
        self.category = Some(category);
        self
    }

    /// Show the selected candidate's place in the window the prompt is opened from while
    /// the prompt is open (docs/design/decisions/pickers.md PICK-0006, PICK-0010).
    pub fn preview(mut self, on: bool) -> Prompt {
        self.preview = on;
        self
    }

    /// A prompt whose candidates are matched elsewhere and handed over already matched
    /// ([`Editor::minibuffer_set_results`]): the input is not matched against them here,
    /// so the editor's thread does no work that grows with their number.
    pub(crate) fn dynamic(mut self) -> Prompt {
        self.dynamic = true;
        self
    }

    /// A prompt that only a key the owner pressed can accept: `exit-minibuffer` run by
    /// Lisp (`run-command`) is refused. For the questions that grant something outside
    /// the editor, such as a web extension's permissions (SEC-0059).
    pub fn owner_only(mut self) -> Prompt {
        self.owner_only = true;
        self
    }

    /// An owner-only prompt that the owner's own key opened for him to type in at once
    /// (the expression register's `=`): keys typed just after it opened are not ignored, as
    /// they are for a question (spec/input/minibuffer.md#R76). It stays owner-only.
    pub(crate) fn typed_at_once(mut self) -> Prompt {
        self.typed_at_once = true;
        self
    }

    /// A prompt whose answer is given to a closure.
    pub fn call(
        prompt: impl Into<String>,
        action: impl Fn(&mut Editor, &str) -> Result<AfterPrompt, WireError> + Send + Sync + 'static,
    ) -> Prompt {
        Prompt::new(prompt, PromptAction::Call(Arc::new(action)))
    }

    /// The completion source: what the input is matched against, in the order to offer it.
    pub fn candidates(mut self, candidates: Vec<Candidate>) -> Prompt {
        self.candidates = candidates;
        self
    }

    /// A completion source that depends on the input. It replaces [`Prompt::candidates`].
    /// While the part of the input that is matched is empty, the input itself is selected, so
    /// `RET` accepts what is typed and not the first entry of a directory. The prompt's
    /// category is the source's ([`CompletionSource::category`]) unless it says another.
    pub fn completion(mut self, source: impl CompletionSource + 'static) -> Prompt {
        if self.category.is_none() {
            self.category = source.category();
        }
        self.source = Some(Arc::new(source));
        self
    }

    /// Whether only a candidate can be accepted. Off by default.
    pub fn require_match(mut self, on: bool) -> Prompt {
        self.require_match = on;
        self
    }

    /// Text the input starts with.
    pub fn initial_input(mut self, input: impl Into<String>) -> Prompt {
        self.initial_input = input.into();
        self
    }
}

/// What the editor was doing when the prompt opened.
struct Saved {
    /// The undo history of everything outside the minibuffer.
    history: UndoTree,
    /// The undo group the buffer below held in insert state. It is taken up again if the
    /// prompt closes over the same buffer.
    held_group: Option<Group>,
}

/// The active prompt. The input is the text of [`Minibuffer::buffer`].
pub struct Minibuffer {
    buffer: BufferId,
    origin: BufferId,
    serial: u64,
    prompt: String,
    candidates: Vec<Candidate>,
    /// The candidates' texts in lower case, for matching.
    folded: Vec<String>,
    source: Option<Arc<dyn CompletionSource>>,
    /// The start of the input that `candidates` were computed for. Empty without a source.
    base: String,
    /// Whether `source` has been asked yet.
    loaded: bool,
    require_match: bool,
    action: PromptAction,
    /// The input `matches` was computed for, and the buffer revision it was read at.
    input: String,
    rev: u64,
    matches: Vec<usize>,
    selected: Option<usize>,
    saved: Saved,
    /// The candidates come matched from elsewhere.
    dynamic: bool,
    category: Option<Category>,
    progress: Progress,
    /// Counts the times the candidates were replaced from elsewhere.
    results: u64,
    /// Only a key the owner pressed accepts it ([`Prompt::owner_only`]).
    owner_only: bool,
    /// Whether keys typed just after it opened are ignored: it is owner-only, or it did not
    /// open as the direct effect of the owner's key (spec/input/minibuffer.md#R76).
    guarded: bool,
    /// When it opened, on the editor's monotonic clock: keys typed just after are ignored
    /// if it is owner-only (SEC-0086).
    opened: std::time::Instant,
    /// When the owner could last first see it: its opening, or later when edom became the
    /// active application or its window got the keyboard or was shown again while it was
    /// open (spec/input/keymaps.md#R102). The typed-ahead delay counts from here.
    seen: std::time::Instant,
    /// The history accepted answers go to ([`Prompt::history`]).
    history: Option<String>,
    /// Which entry of the history the input shows, counting from the oldest, and the
    /// input as typed before the history was walked.
    history_at: Option<usize>,
    history_stash: String,
    takes_input: bool,
    layer: Option<String>,
    /// A secret is typed ([`Prompt::secret`]); the log's entries from `log_start` on are
    /// blanked when it closes.
    secret: bool,
    /// How many marked pasteboard items had been put when it opened: an answer accepted
    /// after another was put holds a password manager's item (spec/input/minibuffer.md#R99).
    secret_puts: u64,
    log_start: usize,
    /// The list the picks are remembered under ([`Prompt::sorted_by_use`]).
    sorted_by_use: Option<String>,
    order: Order,
    /// Each candidate's place among the picks, or empty.
    used: Vec<u32>,
    /// The annotations worked out so far, by the base and the candidate's text: only for
    /// the candidates shown, when they are first shown (decision 0058).
    annotations: std::sync::Mutex<HashMap<(String, String), Option<String>>>,
    /// The candidates drawn without the annotation Lisp gives later, not yet asked for,
    /// and those asked for (decision 0186).
    lisp_annotations: std::sync::Mutex<LispAnnotations>,
}

/// The candidates drawn without their Lisp annotation, not yet asked for, and the keys of
/// every candidate asked for (base, text).
type LispAnnotations = (
    Vec<LispAnnotation>,
    std::collections::HashSet<(String, String)>,
);

/// A candidate a Lisp annotator is asked about (decision 0186).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LispAnnotation {
    pub base: String,
    pub text: String,
    /// Its prompt's category, as marginalia names it.
    pub category: &'static str,
    /// The candidate's own note, shown when no annotator answers.
    pub note: Option<String>,
}

impl Minibuffer {
    /// The candidates drawn without their Lisp annotation since the last call, taken.
    pub(crate) fn take_lisp_wanted(&self) -> Vec<LispAnnotation> {
        let mut state = self
            .lisp_annotations
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut state.0)
    }

    /// Keep what the Lisp annotators said of a candidate, for the rest of the prompt.
    pub(crate) fn keep_annotation(&self, want: LispAnnotation, annotation: Option<String>) {
        self.annotations
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert((want.base, want.text), annotation);
    }

    /// The text node that holds the input.
    pub fn buffer(&self) -> BufferId {
        self.buffer
    }

    /// The buffer that was current when the prompt opened and will be again when it closes.
    pub fn origin(&self) -> BufferId {
        self.origin
    }

    /// A number that differs for every prompt opened.
    pub fn serial(&self) -> u64 {
        self.serial
    }

    pub fn prompt(&self) -> &str {
        &self.prompt
    }

    /// Whether only a key the owner typed answers it ([`Prompt::owner_only`]).
    pub fn owner_only(&self) -> bool {
        self.owner_only
    }

    /// Whether a secret is typed into it ([`Prompt::secret`]): the shell turns on the
    /// system's secure event input while it has the keyboard (spec/shell/app.md#R110).
    pub fn is_secret(&self) -> bool {
        self.secret
    }

    /// Whether keys typed as it appeared are ignored ([`Editor::set_owner_key_effect`]).
    pub fn guards_typed_ahead(&self) -> bool {
        self.guarded
    }

    /// When it opened, on the editor's monotonic clock.
    pub fn opened(&self) -> std::time::Instant {
        self.opened
    }

    /// When the owner could last first see it ([`Editor::question_became_visible`]).
    pub fn seen_at(&self) -> std::time::Instant {
        self.seen
    }

    /// What is typed so far.
    pub(crate) fn input_text(&self) -> &str {
        &self.input
    }

    pub fn require_match(&self) -> bool {
        self.require_match
    }

    /// What happens with the answer.
    pub(crate) fn action(&self) -> &PromptAction {
        &self.action
    }

    /// The whole completion source, in its original order. With a
    /// [`CompletionSource`], the candidates for the current [`Minibuffer::base`].
    pub fn candidates(&self) -> &[Candidate] {
        &self.candidates
    }

    /// The start of the input that the candidates continue: a candidate stands for the base
    /// followed by its text. Empty unless the prompt has a [`CompletionSource`].
    pub fn base(&self) -> &str {
        &self.base
    }

    /// What the candidates stand for, if the prompt says.
    pub fn category(&self) -> Option<&Category> {
        self.category.as_ref()
    }

    /// The input a candidate stands for.
    pub(crate) fn full(&self, candidate: &Candidate) -> String {
        format!("{}{}", self.base, candidate.text)
    }

    /// Whether `input` is what some candidate stands for: its full form, the base followed
    /// by its text (a path in a file prompt), which is its text when there is no base.
    pub(crate) fn is_candidate(&self, input: &str) -> bool {
        input
            .strip_prefix(self.base.as_str())
            .is_some_and(|rest| self.candidates.iter().any(|c| c.text == rest))
    }

    /// Indices into [`Minibuffer::candidates`] of the candidates that match the input, best
    /// first.
    pub fn matches(&self) -> &[usize] {
        &self.matches
    }

    /// The `i`th matching candidate.
    pub fn matched(&self, i: usize) -> Option<&Candidate> {
        self.candidates.get(*self.matches.get(i)?)
    }

    /// The selected position in [`Minibuffer::matches`]. `None` means the input itself is
    /// selected: nothing matches, or the selection was moved off the list.
    pub fn selected(&self) -> Option<usize> {
        self.selected
    }

    pub fn selected_candidate(&self) -> Option<&Candidate> {
        self.matched(self.selected?)
    }

    /// For a prompt whose candidates are found and matched in the background: how many
    /// there are and whether more are coming. `None` for every other prompt.
    pub fn progress(&self) -> Option<&Progress> {
        self.dynamic.then_some(&self.progress)
    }

    /// A number that changes whenever the candidates are replaced from the background.
    pub fn results_revision(&self) -> u64 {
        self.results
    }

    fn refilter(&mut self, input: String) {
        if self.dynamic {
            // What is shown was matched against the input before; the matches for this
            // one are on their way.
            self.input = input;
            return;
        }
        let pattern = input.get(self.base.len()..).unwrap_or("");
        self.matches = rank(&self.folded, pattern, &self.used, self.order);
        let input_first = self.source.is_some() && pattern.trim().is_empty();
        self.selected = (!self.matches.is_empty() && !input_first).then_some(0);
        self.input = input;
    }

    /// Move the selection by `by` places, wrapping. When any input is acceptable, the input
    /// itself is one more place after the last candidate.
    fn move_selection(&mut self, by: i64) {
        let n = self.matches.len();
        if n == 0 {
            return;
        }
        let places = (n + usize::from(!self.require_match)) as i64;
        let at = self.selected.unwrap_or(n) as i64;
        let next = at.saturating_add(by).rem_euclid(places) as usize;
        self.selected = (next < n).then_some(next);
    }
}

/// The editor's minibuffer state.
#[derive(Default)]
pub(crate) struct MinibufferState {
    /// The minibuffer's node, once the first prompt has created it.
    buffer: Option<BufferId>,
    active: Option<Box<Minibuffer>>,
    serial: u64,
    /// An accepted prompt whose action has not run yet. The editor runs it when the command
    /// that accepted (`exit-minibuffer`) has finished.
    pub(crate) accepted: Option<(PromptAction, String)>,
    /// The principal that opened the prompt open now (SEC-0091), set as it opens: a
    /// guarded one alone accepts the prompt, and the prompt's action runs as it
    /// (spec/security/principals.md#R76). `None` while none is open.
    pub(crate) opened_by: Option<crate::principal::Principal>,
    /// The prompt (its serial) whose candidates the Lisp that opened it gives as its input
    /// changes ([`Editor::minibuffer_set_live`]).
    lisp_live: Option<u64>,
    /// [`MinibufferState::opened_by`] of the prompt `accepted` holds.
    pub(crate) accepted_opener: Option<crate::principal::Principal>,
    /// The chain of the request that opened the prompt (principals R88): its action, its
    /// preview and a pick in it are held to every principal of it.
    pub(crate) opened_chain: Vec<String>,
    /// [`MinibufferState::opened_chain`] of the prompt `accepted` holds.
    pub(crate) accepted_chain: Vec<String>,
    /// The answer `accepted` holds has a marked pasteboard item in it: no history, pick,
    /// last search or `:` register keeps it (spec/input/minibuffer.md#R99).
    pub(crate) accepted_pasted_secret: bool,
    /// Accepted answers by history name, oldest first.
    histories: std::collections::HashMap<String, Vec<String>>,
    /// When each history was last added to, by a counter: the least recently used goes
    /// past [`HISTORIES_MAX`] (spec/input/minibuffer.md#R82).
    history_used: std::collections::HashMap<String, u64>,
    /// The prompt's own layer that is on in the minibuffer ([`Prompt::layer`]).
    layer_on: Option<String>,
    /// Where the histories are kept across runs ([`crate::savehist`]).
    pub(crate) savehist: crate::savehist::SaveHist,
    /// When each principal other than the owner last opened prompts (at most
    /// [`PROMPTS_PER_WINDOW`] kept), on the editor's monotonic clock.
    opened_lately:
        std::collections::HashMap<String, std::collections::VecDeque<std::time::Instant>>,
}

/// A principal other than the owner opens at most this many prompts in
/// [`PROMPT_WINDOW`] (spec/security/principals.md#R36).
const PROMPTS_PER_WINDOW: usize = 5;
const PROMPT_WINDOW: std::time::Duration = std::time::Duration::from_secs(10);

/// A history keeps at most this many answers.
const HISTORY_MAX: usize = 100;
/// The most bytes (UTF-8) the minibuffer's input may hold (R81).
pub const INPUT_MAX: usize = 64 * 1024;
/// The most histories kept (R82).
pub const HISTORIES_MAX: usize = 200;
/// An answer longer than this many characters is kept in no history (R82).
pub const HISTORY_ANSWER_MAX: usize = 4096;

// ----- matching --------------------------------------------------------------------------------

/// The setting that says how candidate lists are sorted after the tier of their match, as
/// Emacs's `completions-sort` (decision 0200).
pub const COMPLETIONS_SORT: &str = "completions-sort";

/// The values of `completions-sort`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompletionsSort {
    /// What the owner picked from this kind of list, most recent first, then the list's own
    /// order (or the score, for a list that does not keep its order). The default.
    Historical,
    /// Alphabetically, for a list that does not keep its order.
    Alphabetical,
    /// By the match's score, or the list's own order: nothing the owner picked counts.
    Nil,
}

/// The list of picks of a prompt that names none (decision 0200): a file prompt that lists
/// a directory has `file` always (the directory's order is no one's choice, and `RET` with
/// nothing typed takes the input, so the order never answers for the owner); otherwise none
/// for a dynamic prompt or one with another completion source (`sourced`), a question only
/// the owner answers (the answer he gave last must not come first by habit), or one that
/// keeps its order; else its category's, else its history's.
fn default_picks_list(
    category: Option<&Category>,
    history: Option<&str>,
    order: Order,
    owner_only: bool,
    sourced: bool,
    lists_directory: bool,
) -> Option<String> {
    if let Some(category @ Category::Files { .. }) = category.filter(|_| lists_directory) {
        return category.picks_list().map(str::to_owned);
    }
    if sourced || owner_only || order == Order::Source {
        return None;
    }
    match category {
        Some(category) => category.picks_list().map(str::to_owned),
        None => history.map(|name| format!("history:{name}")),
    }
}

/// Each candidate's place in alphabetical order (of `folded`, the texts in lower case).
fn alphabetical_places(folded: &[String]) -> Vec<u32> {
    let mut sorted: Vec<usize> = (0..folded.len()).collect();
    sorted.sort_by(|a, b| folded[*a].cmp(&folded[*b]).then(a.cmp(b)));
    let mut places = vec![0; folded.len()];
    for (place, i) in sorted.into_iter().enumerate() {
        places[i] = u32::try_from(place).unwrap_or(u32::MAX);
    }
    places
}

pub(crate) use crate::matching::component_matches;
use crate::matching::{rank, Order};

/// The candidates that match `input`, as indices into `folded` (the candidates in lower
/// case), best first ([`crate::matching::rank`], decision 0049).
#[cfg(test)]
pub(crate) fn filter(folded: &[String], input: &str) -> Vec<usize> {
    rank(folded, input, &[], Order::Best)
}

// ----- the editor's side -----------------------------------------------------------------------

fn not_active() -> WireError {
    WireError::new(NO_MINIBUFFER, "No prompt is active")
}

impl Editor {
    /// The active prompt, if there is one.
    pub fn minibuffer(&self) -> Option<&Minibuffer> {
        self.minibuffer.active.as_deref()
    }

    /// The minibuffer's text node. It is created by the first prompt.
    pub fn minibuffer_buffer(&self) -> Option<BufferId> {
        self.minibuffer.buffer
    }

    /// The buffer a window shows as its main text: the current buffer, or, while a prompt is
    /// active, the buffer the prompt was opened from.
    pub fn main_buffer(&self) -> BufferId {
        self.minibuffer().map_or(self.current, Minibuffer::origin)
    }

    /// Open a prompt: make the minibuffer the current buffer and read a string there. With
    /// evil on the minibuffer starts in insert state. Fails if a prompt is already active.
    /// Count a prompt `principal` (not the owner) opens: at most 5 in 10 s, `busy` past
    /// that (spec/security/principals.md#R36; the owner's own questions are not counted,
    /// principals D20).
    pub(crate) fn count_prompt_of(&mut self, principal: &str) -> Result<(), WireError> {
        let now = (self.monotonic)();
        let lately = self
            .minibuffer
            .opened_lately
            .entry(principal.to_owned())
            .or_default();
        while lately
            .front()
            .is_some_and(|at| now.saturating_duration_since(*at) >= PROMPT_WINDOW)
        {
            lately.pop_front();
        }
        if lately.len() >= PROMPTS_PER_WINDOW {
            return Err(WireError::new(
                crate::remote_control::error::BUSY,
                format!(
                    "{principal} opened more prompts than the owner can answer; try again later"
                ),
            ));
        }
        lately.push_back(now);
        Ok(())
    }

    pub fn prompt(&mut self, prompt: Prompt) -> Result<(), WireError> {
        if self.minibuffer.active.is_some() {
            return Err(WireError::new(
                MINIBUFFER_ACTIVE,
                "Command attempted to use minibuffer while in minibuffer",
            ));
        }
        // A principal other than the owner opens at most 5 prompts in 10 s (R36); an
        // owner-only question is the owner's, whoever runs when it opens.
        if !prompt.owner_only {
            self.decide_now(crate::principal::RequestKind::OpenPrompt)?;
        }
        let buffer = match self.minibuffer.buffer {
            Some(buffer) => buffer,
            None => {
                // Directly under the root: the minibuffer belongs to no workspace.
                let buffer = self
                    .create_buffer_in(crate::Tree::ROOT, MINIBUFFER_NAME)
                    .expect("the root takes children");
                self.minibuffer.buffer = Some(buffer);
                buffer
            }
        };
        let Prompt {
            prompt,
            candidates,
            source,
            require_match,
            initial_input,
            action,
            dynamic,
            category,
            preview,
            owner_only,
            typed_at_once,
            history: history_name,
            takes_input,
            layer,
            secret,
            sorted_by_use,
            order,
        } = prompt;
        let default_picks = default_picks_list(
            category.as_ref(),
            history_name.as_deref(),
            order,
            owner_only,
            dynamic || source.is_some(),
            source.is_some(),
        );
        let log_start = self.log.len();
        // What the window shows now is what a preview puts back.
        let snapshot = preview.then(|| self.preview_snapshot());

        // The minibuffer's edits go to the one log but to an undo history of their own, which
        // is dropped when the prompt closes.
        let history = std::mem::replace(&mut self.history, UndoTree::new());
        let held_group = self.held_group.take();
        self.amalgam = None;
        let reset = self.edit(buffer, TxnSource::Native, None, |rec| {
            let len = rec.buffer().len_chars();
            rec.delete(0, len)?;
            rec.insert(0, &initial_input)?;
            rec.set_point(initial_input.chars().count())
        });
        // Setting up the input is not something the prompt's own undo can revert.
        self.history = UndoTree::new();
        let rev = match reset {
            Ok(((), rev)) => rev,
            Err(error) => {
                self.history = history;
                self.held_group = held_group;
                return Err(error);
            }
        };

        self.minibuffer.serial += 1;
        // The keys typed before it are not its, nor a key sequence's start (keymaps R84).
        self.pending.clear();
        self.describing = false;
        self.describing_briefly = false;
        // A question only the owner answers is the owner's, whatever runs when it opens.
        self.minibuffer.opened_by = Some(match owner_only {
            true => crate::principal::Principal::Core("question"),
            false => self.acting.clone(),
        });
        self.minibuffer.opened_chain = match owner_only {
            true => Vec::new(),
            false => self.acting_chain.clone(),
        };
        // A prompt another principal opened says whose it is, so that none asks for the
        // owner's password as if edom asked; its history is its own, so that recalling an
        // entry never reads the owner's inputs back to it (control-library.md R125,
        // minibuffer.md R88).
        let opener = self.prompt_opener().map(str::to_owned);
        let (prompt, history_name) = match opener.as_deref() {
            Some(who) => (
                format!("[{}] {prompt}", crate::unicode::shown_name(who, 80)),
                history_name.map(|name| format!("{who}:{name}")),
            ),
            None => (prompt, history_name),
        };
        let minibuffer = Box::new(Minibuffer {
            buffer,
            origin: self.current,
            serial: self.minibuffer.serial,
            prompt,
            folded: candidates.iter().map(|c| c.text.to_lowercase()).collect(),
            candidates,
            source,
            base: String::new(),
            loaded: false,
            require_match,
            action,
            input: String::new(),
            rev,
            matches: Vec::new(),
            selected: None,
            saved: Saved {
                history,
                held_group,
            },
            dynamic,
            category,
            progress: Progress::default(),
            results: 0,
            owner_only,
            guarded: (owner_only && !typed_at_once) || !self.owner_key_effect(),
            opened: (self.monotonic)(),
            seen: (self.monotonic)(),
            history: history_name,
            history_at: None,
            history_stash: String::new(),
            takes_input,
            layer,
            secret,
            secret_puts: self.kills_secret_puts(),
            log_start,
            // Another principal's prompt keeps its picks apart from the owner's, as its
            // history: it neither records a pick nor is ordered by his (R100). A secret
            // is no pick (R102).
            sorted_by_use: sorted_by_use
                .or(default_picks)
                .filter(|_| opener.is_none() && !secret),
            order,
            used: Vec::new(),
            annotations: Default::default(),
            lisp_annotations: Default::default(),
        });
        let mut minibuffer = minibuffer;
        self.minibuffer_places(&mut minibuffer);
        if let Some(leaf) = self.tree.buffer_mut(buffer) {
            leaf.concealed = secret;
        }
        self.minibuffer.active = Some(minibuffer);
        if let Some(snapshot) = snapshot {
            self.preview_begin(self.minibuffer.serial, snapshot);
        }
        self.minibuffer_match(initial_input);
        // The prompt types through the input method of the buffer it is opened from, as
        // Emacs's minibuffer inherits it; `C-\` in the prompt changes only the prompt's.
        // A prompt for a secret has none: its keys are the secret (M2, round-3 audit).
        if secret {
            self.input_method_none(buffer);
        } else {
            self.input_method_inherit(self.current, buffer);
        }
        // The minibuffer is a buffer with a state of its own, and a prompt starts in insert
        // state. The buffer below keeps its state for the return.
        self.set_current(buffer);
        self.goal_column = None;
        if self.evil.enabled() {
            self.evil_set_state(EvilState::Insert);
        }
        self.minibuffer_sync_layers();
        Ok(())
    }

    /// The open prompt became visible to the owner again (edom became the active
    /// application, its window got the keyboard, or was shown again): the delay that
    /// ignores keys typed ahead of a question starts again (spec/input/keymaps.md#R102,
    /// spec/security/grants-trust.md#R49). Nothing happens without a guarded prompt.
    pub fn question_became_visible(&mut self) {
        let now = (self.monotonic)();
        if let Some(active) = self.minibuffer.active.as_deref_mut() {
            if active.guarded {
                active.seen = now;
            }
        }
    }

    /// A key read at `read` was typed ahead of the question the minibuffer shows: its
    /// delay starts again from then (spec/web/browser-security.md#R92).
    pub(crate) fn question_typed_ahead_at(&mut self, read: std::time::Instant) {
        if let Some(active) = self.minibuffer.active.as_deref_mut() {
            if active.guarded && read > active.seen {
                active.seen = read;
            }
        }
    }

    /// Close the active prompt without accepting it. Returns whether there was one.
    pub fn abort_prompt(&mut self) -> bool {
        self.minibuffer_close().is_some()
    }

    /// Leave the minibuffer: restore the current buffer and the undo history. The buffer
    /// returned to is in the evil state it was left in.
    fn minibuffer_close(&mut self) -> Option<Minibuffer> {
        self.minibuffer.active.as_ref()?;
        // A picker puts back what its preview showed while the prompt is still there.
        self.picker_before_close();
        let mut minibuffer = *self.minibuffer.active.take()?;
        if minibuffer.secret {
            self.minibuffer_forget_secret(&minibuffer);
        }
        self.input_method_leave(minibuffer.buffer);
        self.history = std::mem::replace(&mut minibuffer.saved.history, UndoTree::new());
        self.held_group = None;
        // The prompt's own state ends with the prompt: the next one starts afresh. Set
        // directly, so that nothing is kept for the minibuffer when it is left.
        self.evil.state = EvilState::Normal;
        self.set_current(minibuffer.origin);
        self.goal_column = None;
        self.amalgam = None;
        // A prompt is not a visit elsewhere: an insert it interrupted goes on as the same
        // undo step.
        if self.evil.enabled() && self.evil.state == EvilState::Insert {
            if let Some(group) = minibuffer.saved.held_group {
                self.held_group = Some(group);
            }
        }
        self.minibuffer_sync_layers();
        self.picker_after_close();
        self.url_prompt_after_close();
        Some(minibuffer)
    }

    /// After a secret was typed: empty the input and blank every inserted or deleted text
    /// the log recorded for the minibuffer since the prompt opened, a bullet a character,
    /// so the secret stays only with the action that took it.
    fn minibuffer_forget_secret(&mut self, minibuffer: &Minibuffer) {
        let buffer = minibuffer.buffer;
        let _ = self.edit(buffer, TxnSource::Native, None, |rec| {
            let len = rec.buffer().len_chars();
            rec.delete(0, len)?;
            rec.set_point(0)
        });
        let blank = |text: &mut String| *text = "\u{2022}".repeat(text.chars().count());
        for txn in self.log.iter_mut().skip(minibuffer.log_start) {
            if txn.buffer != buffer {
                continue;
            }
            for change in &mut txn.changes {
                if let crate::buffer::Change::Insert { text, .. }
                | crate::buffer::Change::Delete { text, .. } = change
                {
                    blank(text);
                }
            }
        }
        if let Some(leaf) = self.tree.buffer_mut(buffer) {
            leaf.concealed = false;
        }
    }

    /// Turn the minibuffer layers on or off to fit the prompt and the evil state.
    pub(crate) fn minibuffer_sync_layers(&mut self) {
        let Some(buffer) = self.minibuffer.buffer else {
            return;
        };
        let active = self.minibuffer.active.is_some();
        let evil = self.evil.enabled();
        let normal = evil && self.evil.state == EvilState::Normal && self.evil.op.is_none();
        for (layer, on) in [
            (MINIBUFFER_LAYER, active),
            (MINIBUFFER_NORMAL_LAYER, active && normal),
            (MINIBUFFER_EMACS_LAYER, active && !evil),
        ] {
            self.keymaps
                .set_in_buffer(layer, buffer, on)
                .expect("minibuffer layers are defined");
        }
        let want = self
            .minibuffer
            .active
            .as_deref()
            .and_then(|active| active.layer.clone());
        if want != self.minibuffer.layer_on {
            if let Some(old) = self.minibuffer.layer_on.take() {
                let _ = self.keymaps.set_in_buffer(&old, buffer, false);
            }
            if let Some(new) = &want {
                if self.keymaps.set_in_buffer(new, buffer, true).is_ok() {
                    self.minibuffer.layer_on = want;
                }
            }
        }
    }

    /// Every history, by name, oldest first.
    pub(crate) fn minibuffer_histories(&self) -> &std::collections::HashMap<String, Vec<String>> {
        &self.minibuffer.histories
    }

    /// Put `saved` (a savehist file's histories) before what this run's histories hold: an
    /// answer of both keeps its newer place, and each keeps at most [`HISTORY_MAX`].
    pub(crate) fn minibuffer_merge_histories(
        &mut self,
        saved: std::collections::HashMap<String, Vec<String>>,
    ) {
        for (name, mut list) in saved {
            let now = self.minibuffer.histories.remove(&name).unwrap_or_default();
            list.retain(|old| !now.contains(old));
            list.extend(now);
            if list.len() > HISTORY_MAX {
                list.drain(..list.len() - HISTORY_MAX);
            }
            self.minibuffer.histories.insert(name, list);
        }
    }

    /// The answers kept in history `name`, oldest first.
    pub fn prompt_history(&self, name: &str) -> &[String] {
        self.minibuffer
            .histories
            .get(name)
            .map_or(&[], Vec::as_slice)
    }

    /// Show the history entry `by` places older (negative: newer) in the input.
    fn minibuffer_history_move(&mut self, by: i64) -> Result<(), WireError> {
        let active = self.minibuffer.active.as_deref().ok_or_else(not_active)?;
        let Some(name) = active.history.clone() else {
            self.set_message("No history");
            return Ok(());
        };
        let entries = self.prompt_history(&name).to_vec();
        let len = entries.len() as i64;
        let at = active.history_at.map_or(len, |at| at as i64);
        let next = at - by;
        if next < 0 {
            self.set_message("No older input in the history");
            return Ok(());
        }
        if next > len {
            self.set_message("No newer input, and no default");
            return Ok(());
        }
        let input = self.buf(active.buffer)?.text();
        let text = if next == len {
            active.history_stash.clone()
        } else {
            entries[next as usize].clone()
        };
        let stash = active.history_at.is_none();
        self.minibuffer_set_input(&text)?;
        let active = self.minibuffer_mut()?;
        if stash {
            active.history_stash = input;
        }
        active.history_at = (next < len).then_some(next as usize);
        Ok(())
    }

    /// Match the candidates again if the input has changed. The editor calls this after every
    /// command and every batch of operations.
    pub(crate) fn minibuffer_refresh(&mut self) {
        self.minibuffer_refresh_input();
        self.picker_after_command();
        // load-theme shows the selected candidate, and the old theme again when it closes.
        self.theme_after_command();
        // A page's question waits for the minibuffer, and is refused if its prompt was
        // left without an answer.
        self.web_ask_after_command();
        // So is a Lisp command's (decision 0075).
        self.lisp_read_after_command();
    }

    fn minibuffer_refresh_input(&mut self) {
        let Some(active) = self.minibuffer.active.as_deref() else {
            return;
        };
        let Some(buffer) = self.buffer(active.buffer) else {
            return;
        };
        let rev = buffer.rev();
        if rev == active.rev {
            return;
        }
        let input = buffer.text();
        let changed = input != active.input;
        if let Some(active) = self.minibuffer.active.as_deref_mut() {
            active.rev = rev;
        }
        if changed {
            let dynamic = self.minibuffer().is_some_and(|active| active.dynamic);
            if dynamic {
                self.picker_query(&input);
                self.url_prompt_query(&input);
            }
            self.minibuffer_match(input);
        }
    }

    /// Replace the candidates of the open prompt `serial`, which must be a dynamic one,
    /// by `candidates`, which match its input already, best first. With `reset` the first
    /// is selected; otherwise the selection stays on the candidate it was on, if that is
    /// still there. Returns whether the prompt took them.
    pub(crate) fn minibuffer_set_results(
        &mut self,
        serial: u64,
        candidates: Vec<Candidate>,
        progress: Progress,
        reset: bool,
    ) -> bool {
        let Some(active) = self.minibuffer.active.as_deref_mut() else {
            return false;
        };
        if active.serial != serial || !active.dynamic {
            return false;
        }
        // The first candidate is the best one: a selection there stays first as results
        // arrive (rg's files in any order), so RET typed before they all came takes the
        // best of what has come, not whichever file came first. A selection moved down
        // stays on its candidate.
        let kept = match active.selected {
            Some(at) if !reset && at > 0 => {
                let text = active.candidates.get(at).map(|c| c.text.as_str());
                candidates
                    .iter()
                    .position(|c| Some(c.text.as_str()) == text)
                    .or(Some(at))
            }
            _ => Some(0),
        };
        active.selected = match candidates.len() {
            0 => None,
            n => kept.map(|at| at.min(n - 1)),
        };
        active.matches = (0..candidates.len()).collect();
        active.candidates = candidates;
        active.folded = Vec::new();
        active.progress = progress;
        active.results += 1;
        true
    }

    /// Replace the prompt text and the candidates of the open prompt `serial`, which must not
    /// be a dynamic one, and match them against the input typed so far. `folded` is each
    /// candidate's text in lower case, made off the editor's thread by the caller. The
    /// selection stays on the candidate it was on when that is still there. Returns whether
    /// the prompt took them.
    pub fn minibuffer_replace_candidates(
        &mut self,
        serial: u64,
        prompt: String,
        candidates: Vec<Candidate>,
        folded: Vec<String>,
    ) -> bool {
        let used = self
            .minibuffer()
            .map(|active| self.recency_places(active, &candidates, &folded));
        let Some(active) = self.minibuffer.active.as_deref_mut() else {
            return false;
        };
        if active.serial != serial || active.dynamic || active.source.is_some() {
            return false;
        }
        debug_assert_eq!(candidates.len(), folded.len());
        let was = active
            .selected
            .and_then(|at| active.matches.get(at))
            .and_then(|i| active.candidates.get(*i))
            .map(|c| c.text.clone());
        active.prompt = prompt;
        active.candidates = candidates;
        active.folded = folded;
        if let Some(used) = used {
            active.used = used;
        }
        let input = active.input.clone();
        active.refilter(input);
        if let Some(was) = was {
            if let Some(at) = active
                .matches
                .iter()
                .position(|i| active.candidates[*i].text == was)
            {
                active.selected = Some(at);
            }
        }
        active.results += 1;
        true
    }

    /// The input of the open prompt, for the Lisp of `reader` (`None`: the owner's), which
    /// must have opened it. `None` for anyone else's prompt, one of the core's own live
    /// lists, and a secret.
    pub(crate) fn minibuffer_input_for(&self, reader: Option<&str>) -> Option<String> {
        let active = self.minibuffer()?;
        let theirs = self.prompt_opener() == reader && !active.owner_only;
        let plain = !active.secret && active.source.is_none();
        let live = !active.dynamic || self.minibuffer.lisp_live == Some(active.serial);
        if !(theirs && plain && live) {
            return None;
        }
        self.buffer(active.buffer).map(|buffer| buffer.text())
    }

    /// Make `candidates` those of the open prompt, which `reader`'s Lisp opened
    /// ([`Editor::minibuffer_input_for`]), as they are and in their order: from now on the
    /// Lisp matches them to the input, not the core. Returns whether the prompt took them.
    pub(crate) fn minibuffer_set_live(
        &mut self,
        reader: Option<&str>,
        candidates: Vec<Candidate>,
    ) -> bool {
        if self.minibuffer_input_for(reader).is_none() {
            return false;
        }
        let Some(active) = self.minibuffer.active.as_deref_mut() else {
            return false;
        };
        active.dynamic = true;
        let serial = active.serial;
        self.minibuffer.lisp_live = Some(serial);
        let progress = Progress {
            matched: candidates.len(),
            total: candidates.len(),
            ..Progress::default()
        };
        self.minibuffer_set_results(serial, candidates, progress, false)
    }

    /// Make the open prompt return to `buffer` for now: a preview shows it. Unlike
    /// [`Editor::minibuffer_set_origin`] this forgets nothing, and the preview puts the
    /// first buffer back before the prompt closes.
    pub(crate) fn minibuffer_peek_origin(&mut self, buffer: BufferId) {
        if let Some(active) = self.minibuffer.active.as_deref_mut() {
            active.origin = buffer;
        }
    }

    /// Match the candidates against `input`, asking the completion source for new ones first
    /// if the base of the input has changed.
    fn minibuffer_match(&mut self, input: String) {
        // The prompt is taken out while its source reads the editor.
        let Some(mut active) = self.minibuffer.active.take() else {
            return;
        };
        if let Some(source) = active.source.clone() {
            let len = source.base_len(&input);
            let base = input.get(..len).unwrap_or("");
            if !active.loaded || active.base != base {
                active.candidates = source.candidates(self, base);
                active.folded = active
                    .candidates
                    .iter()
                    .map(|c| c.text.to_lowercase())
                    .collect();
                base.clone_into(&mut active.base);
                active.loaded = true;
                self.minibuffer_places(&mut active);
            }
        }
        active.refilter(input);
        self.minibuffer.active = Some(active);
    }

    /// The open prompt's completion source has more to say for the input as it is (a
    /// directory listed in the background, decision 0116): ask it again and match what it
    /// gives. Returns whether a prompt with a source is open.
    pub(crate) fn minibuffer_source_changed(&mut self) -> bool {
        let Some(active) = self.minibuffer.active.as_deref_mut() else {
            return false;
        };
        if active.source.is_none() {
            return false;
        }
        active.loaded = false;
        let input = active.input.clone();
        self.minibuffer_match(input);
        if let Some(active) = self.minibuffer.active.as_deref_mut() {
            active.results += 1;
        }
        true
    }

    /// Find the places `active`'s candidates sort by after their tier (`completions-sort`).
    fn minibuffer_places(&self, active: &mut Minibuffer) {
        let used = self.recency_places(active, &active.candidates, &active.folded);
        active.used = used;
    }

    /// The places `candidates` (of the prompt `active`, `folded` in lower case) sort by
    /// after their tier, as `completions-sort` says (decision 0200): `historical`, their
    /// places among the picks of the prompt's list, a file prompt's among the files picked
    /// and opened in the directory its input names; `alphabetical`, their places in
    /// alphabetical order, for a prompt that does not keep its order; `nil`, none. Empty
    /// when nothing sorts them.
    fn recency_places(
        &self,
        active: &Minibuffer,
        candidates: &[Candidate],
        folded: &[String],
    ) -> Vec<u32> {
        if active.dynamic {
            return Vec::new();
        }
        match self.completions_sort() {
            CompletionsSort::Nil => Vec::new(),
            CompletionsSort::Alphabetical => match active.order {
                Order::Best => alphabetical_places(folded),
                Order::Source => Vec::new(),
            },
            CompletionsSort::Historical => {
                let Some(list) = &active.sorted_by_use else {
                    return Vec::new();
                };
                let texts: Vec<String> = match &active.category {
                    Some(Category::Files { dir }) if active.source.is_some() => {
                        return self.file_pick_places(dir, &active.base, candidates);
                    }
                    // Paths listed whole: each by its absolute path, as it is picked.
                    Some(Category::Files { dir }) => candidates
                        .iter()
                        .map(|c| {
                            self.file_pick_text(&active.full(c), dir)
                                .unwrap_or_default()
                        })
                        .collect(),
                    _ => candidates.iter().map(|c| active.full(c)).collect(),
                };
                self.picked_places(list, &texts)
            }
        }
    }

    /// How the candidate lists are sorted after the tier of their match
    /// (`completions-sort`, decision 0200).
    pub fn completions_sort(&self) -> CompletionsSort {
        match self.setting_str_in(COMPLETIONS_SORT, None).as_deref() {
            Some("alphabetical") => CompletionsSort::Alphabetical,
            Some("nil") => CompletionsSort::Nil,
            _ => CompletionsSort::Historical,
        }
    }

    /// Make the open prompt return to `buffer` when it closes. Returns whether a prompt is
    /// open.
    pub(crate) fn minibuffer_set_origin(&mut self, buffer: BufferId) -> bool {
        match self.minibuffer.active.as_deref_mut() {
            Some(active) => {
                active.origin = buffer;
                // The insert the prompt interrupted was in the buffer that is gone.
                active.saved.held_group = None;
                true
            }
            None => false,
        }
    }

    /// The undo history the open prompt set aside, if a prompt is open.
    pub(crate) fn minibuffer_saved_history(&mut self) -> Option<&mut UndoTree> {
        self.minibuffer
            .active
            .as_deref_mut()
            .map(|active| &mut active.saved.history)
    }

    /// [`Editor::minibuffer_saved_history`], to read.
    pub(crate) fn minibuffer_saved_history_ref(&self) -> Option<&UndoTree> {
        self.minibuffer
            .active
            .as_deref()
            .map(|active| &active.saved.history)
    }

    fn minibuffer_mut(&mut self) -> Result<&mut Minibuffer, WireError> {
        self.minibuffer.active.as_deref_mut().ok_or_else(not_active)
    }

    /// Accept the prompt with `answer` and leave the minibuffer. The prompt's action runs when
    /// the current command has finished.
    pub(crate) fn minibuffer_accept(&mut self, answer: String) {
        // A macro being recorded keeps the candidate taken, not the keys that ranked it
        // first (spec/input/kmacro.md D13).
        let chosen = self.minibuffer().and_then(|active| {
            let candidate = !active.candidates.is_empty() && active.input != answer;
            candidate.then_some(active.serial)
        });
        if let Some(serial) = chosen.filter(|_| self.defining_kbd_macro()) {
            self.kmacro_note_chosen(serial, &answer);
        }
        self.expression_line_forget();
        // A marked pasteboard item put into the input: the answer is given to the prompt's
        // command and kept nowhere else (R99).
        let pasted_secret = self
            .minibuffer()
            .is_some_and(|active| active.secret_puts != self.kills_secret_puts());
        self.minibuffer.accepted_pasted_secret = pasted_secret;
        if !pasted_secret {
            self.picker_accepting(&answer);
        }
        self.url_prompt_accepting(&answer);
        if let Some(name) = self
            .minibuffer()
            .and_then(|active| active.history.clone())
            .filter(|_| !pasted_secret)
        {
            // A long answer is still the answer, but no history keeps it (R82).
            if !answer.is_empty() && answer.chars().count() <= HISTORY_ANSWER_MAX {
                let state = &mut self.minibuffer;
                let used = state.history_used.values().max().map_or(1, |n| n + 1);
                state.history_used.insert(name.clone(), used);
                let list = state.histories.entry(name).or_default();
                list.retain(|old| *old != answer);
                list.push(answer.clone());
                if list.len() > HISTORY_MAX {
                    list.remove(0);
                }
                while state.histories.len() > HISTORIES_MAX {
                    let Some(oldest) = state
                        .histories
                        .keys()
                        .min_by_key(|n| state.history_used.get(*n).copied().unwrap_or(0))
                        .cloned()
                    else {
                        break;
                    };
                    state.histories.remove(&oldest);
                    state.history_used.remove(&oldest);
                }
                self.savehist_changed();
            }
        }
        let picked = self
            .minibuffer()
            .filter(|_| !pasted_secret)
            .and_then(|active| {
                let list = active.sorted_by_use.clone()?;
                let known = active.candidates.iter().any(|c| active.full(c) == answer);
                // A file is remembered by its absolute path, whatever the input's form.
                let text = match &active.category {
                    Some(Category::Files { dir }) => self.file_pick_text(answer.as_str(), dir)?,
                    _ => answer.clone(),
                };
                known.then_some((list, text))
            });
        if let Some((list, text)) = picked {
            self.record_pick(&list, &text);
        }
        let opener = self.minibuffer.opened_by.take();
        let chain = std::mem::take(&mut self.minibuffer.opened_chain);
        if let Some(minibuffer) = self.minibuffer_close() {
            self.minibuffer.accepted = Some((minibuffer.action, answer));
            self.minibuffer.accepted_opener = opener;
            self.minibuffer.accepted_chain = chain;
        }
    }

    /// Select the `at`th match of the open prompt `serial`, or with `None` the input
    /// itself. Out of range selects nothing.
    pub(crate) fn minibuffer_set_selected(&mut self, serial: u64, at: Option<usize>) {
        if let Some(active) = self.minibuffer.active.as_deref_mut() {
            if active.serial == serial {
                active.selected = at.filter(|at| *at < active.matches.len());
            }
        }
    }

    /// [`Editor::minibuffer_set_input`] for other modules.
    pub(crate) fn minibuffer_replace_input(&mut self, text: &str) -> Result<(), WireError> {
        self.minibuffer_set_input(text)
    }

    /// Replace the open prompt's label; the old one is returned (`C-r =`'s line).
    pub(crate) fn minibuffer_relabel(&mut self, label: String) -> Option<String> {
        let active = self.minibuffer.active.as_deref_mut()?;
        Some(std::mem::replace(&mut active.prompt, label))
    }

    /// Replace the open prompt's input with `text`, point at character `point`.
    pub(crate) fn minibuffer_input_with_point(
        &mut self,
        text: &str,
        point: usize,
    ) -> Result<(), WireError> {
        let buffer = self.minibuffer().ok_or_else(not_active)?.buffer;
        self.edit(buffer, TxnSource::User, None, |rec| {
            let len = rec.buffer().len_chars();
            rec.delete(0, len)?;
            rec.insert(0, text)?;
            rec.set_point(point.min(text.chars().count()))
        })?;
        Ok(())
    }

    /// Replace the input of the active prompt, as one undoable edit.
    fn minibuffer_set_input(&mut self, text: &str) -> Result<(), WireError> {
        let buffer = self.minibuffer().ok_or_else(not_active)?.buffer;
        self.edit(buffer, TxnSource::User, None, |rec| {
            let len = rec.buffer().len_chars();
            rec.delete(0, len)?;
            rec.insert(0, text)?;
            rec.set_point(text.chars().count())
        })?;
        Ok(())
    }

    /// `DEL` and `M-DEL` in the minibuffer, as vertico-directory does them.
    fn minibuffer_delete_backward(
        &mut self,
        inv: &Invocation,
        word: bool,
    ) -> Result<(), WireError> {
        let minibuffer = self.minibuffer().ok_or_else(not_active)?;
        let (buffer, files) = (
            minibuffer.buffer,
            matches!(minibuffer.category, Some(Category::Files { .. })),
        );
        let normal = self.evil.enabled() && self.evil.state != EvilState::Insert;
        if !word && normal {
            return match self.run_command_with_args(
                "evil-backward-char",
                inv.prefix_arg,
                Vec::new(),
            ) {
                crate::KeyOutcome::Failed { error, .. } => Err(error),
                _ => Ok(()),
            };
        }
        let buf = self.buf(buffer)?;
        let point = buf.point();
        let before: Vec<char> = buf.substring(0, point)?.chars().collect();
        let at_end = point == buf.len_chars();
        let start = match files.then(|| parent_cut(&before)).flatten() {
            Some(cut) if at_end => cut,
            _ if word => word_cut(&before, files),
            _ => point.saturating_sub(1),
        };
        if start == point {
            return Ok(());
        }
        self.edit(buffer, TxnSource::User, None, |rec| {
            rec.delete(start, point)
        })?;
        Ok(())
    }

    /// The names of the keys bound to `command`, each followed by its layer in parentheses.
    pub(crate) fn bindings_text(&self, command: &str) -> Option<String> {
        let bindings = self.where_is(command);
        if bindings.is_empty() {
            return None;
        }
        let keys: Vec<String> = bindings
            .iter()
            .map(|(layer, key)| format!("{key} ({})", self.layer_display_name(layer)))
            .collect();
        Some(keys.join(", "))
    }

    /// Every command as a candidate. What M-x shows beside each (its keys, effect class and
    /// docstring) is the marginalia package's (decision 0058).
    fn command_candidates(&self) -> Vec<Candidate> {
        self.commands()
            .into_iter()
            .map(|spec| Candidate::new(spec.name.clone()))
            .collect()
    }

    /// The current workspace's buffers as candidates (what is shown beside each is the
    /// marginalia package's): the others, most recently used first, then the current one. With `current_first` the current one leads instead.
    pub(crate) fn buffer_candidates(&self, current_first: bool) -> Vec<Candidate> {
        let current = self.current;
        let mut ids = self.recent_buffers();
        ids.retain(|id| *id != current);
        if current_first {
            ids.insert(0, current);
        } else {
            ids.push(current);
        }
        ids.into_iter()
            .filter_map(|id| Some(Candidate::new(self.buffer_name(id)?)))
            .collect()
    }

    /// The annotation shown beside match `i` of the open prompt (decision 0058). For a prompt
    /// of a category annotators annotate ([`Category::annotated`]), what the first annotator
    /// to answer says (the marginalia package's), worked out when the candidate is first
    /// shown and kept while the prompt is open, or the prompt's own note when no annotator
    /// answers (an empty answer shows nothing); for the others, the prompt's own note.
    pub fn candidate_annotation(&self, i: usize) -> Option<String> {
        let minibuffer = self.minibuffer()?;
        let candidate = minibuffer.matched(i)?;
        let category = match minibuffer.category() {
            Some(category) if category.annotated() => category,
            _ => return candidate.annotation.clone(),
        };
        let key = (minibuffer.base().to_owned(), candidate.text.clone());
        let mut cache = minibuffer
            .annotations
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(known) = cache.get(&key) {
            return known.clone();
        }
        let request = AnnotationRequest {
            category,
            base: minibuffer.base(),
            text: &candidate.text,
            note: candidate.annotation.as_deref(),
        };
        // The first annotator to answer decides; an empty answer is a choice to show
        // nothing (marginalia's `none`). When none answers (none is enabled, or none knows
        // the candidate), the Lisp annotators are asked, later (decision 0186): the
        // candidate is drawn with its own note until they answer. When none of them is
        // either, the prompt's own note is shown.
        let annotation = match self
            .providers_of::<crate::package::service::Annotate>()
            .into_iter()
            .find_map(|(_, annotate)| annotate(self, &request))
        {
            Some(said) if said.is_empty() => None,
            Some(said) => Some(said),
            None if !minibuffer.secret && !self.lisp_providers("annotate").is_empty() => {
                let mut lisp = minibuffer
                    .lisp_annotations
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if lisp.1.insert(key.clone()) {
                    lisp.0.push(LispAnnotation {
                        base: key.0,
                        text: key.1,
                        category: category.name(),
                        note: candidate.annotation.clone(),
                    });
                }
                return candidate.annotation.clone();
            }
            None => candidate.annotation.clone(),
        };
        cache.insert(key, annotation.clone());
        annotation
    }

    /// Forget the annotations worked out for the open prompt, so that they are asked for
    /// again (the annotators changed how much they say: `marginalia-cycle`).
    pub fn refresh_annotations(&mut self) {
        if let Some(minibuffer) = self.minibuffer() {
            minibuffer
                .annotations
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
            *minibuffer
                .lisp_annotations
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Default::default();
        }
    }

    /// Prompt for a command name and give it to `action`.
    pub(crate) fn prompt_for_command(
        &mut self,
        prompt: &str,
        list: &str,
        action: impl Fn(&mut Editor, &str) -> Result<AfterPrompt, WireError> + Send + Sync + 'static,
    ) -> Result<(), WireError> {
        let candidates = self.command_candidates();
        self.prompt(
            Prompt::call(prompt, action)
                .candidates(candidates)
                .category(Category::Commands)
                .require_match(true)
                .sorted_by_use(list),
        )
    }
}

/// Where `DEL` cuts a file name that ends in `/`: just after the `/` before its last
/// directory. `None` when it does not end in `/` or has no `/` before that.
fn parent_cut(before: &[char]) -> Option<usize> {
    let (last, rest) = before.split_last()?;
    if *last != '/' {
        return None;
    }
    rest.iter().rposition(|c| *c == '/').map(|i| i + 1)
}

/// Where `M-DEL` cuts: back over what is not part of a word, then over the word. In a file
/// name a word runs back to the `/` before it.
fn word_cut(before: &[char], files: bool) -> usize {
    let mut i = before.len();
    if files {
        while i > 0 && before[i - 1] == '/' {
            i -= 1;
        }
        while i > 0 && before[i - 1] != '/' {
            i -= 1;
        }
        return i;
    }
    while i > 0 && !before[i - 1].is_alphanumeric() {
        i -= 1;
    }
    while i > 0 && before[i - 1].is_alphanumeric() {
        i -= 1;
    }
    i
}

/// The repeat count of a selection command.
fn count(inv: &Invocation) -> i64 {
    inv.prefix_arg.unwrap_or(1)
}

/// Define the minibuffer layers and commands. The layers are enabled in the minibuffer's node
/// while a prompt is active.
pub(crate) fn install(ed: &mut Editor) {
    use Effect::{Local, Reversible};

    ed.define_core_setting(
        crate::settings::spec(
            COMPLETIONS_SORT,
            crate::package::SettingKind::Choice(&["historical", "alphabetical", "nil"]),
            Value::Str("historical".to_owned()),
            "How candidate lists are sorted after how well each candidate matches what is \
             typed. historical (the default): what was picked from this kind of list most \
             recently first (M-x's commands, the files picked and opened in a file prompt's \
             directory, a prompt's history), then the list's own order or the best match, as \
             vertico's history sorting. alphabetical: alphabetically, except for lists whose \
             order means something. nil: by the best match, or the list's own order. Buffer \
             and project lists are the most recently used first whatever it says.",
        ),
        None,
    );

    for layer in [
        MINIBUFFER_LAYER,
        MINIBUFFER_NORMAL_LAYER,
        MINIBUFFER_EMACS_LAYER,
    ] {
        ed.define_layer(layer, MINIBUFFER_PRECEDENCE);
    }

    ed.define_command(
        Command::new(
            EXIT_MINIBUFFER,
            Local,
            "Accept the selected candidate, or the input when no candidate is selected and the \
             prompt takes any input. The prompt's command then acts on it.",
            here!(),
        )
        .keys(&[(MINIBUFFER_LAYER, "RET")])
        .run(|ed, inv| {
            refuse_unless_owner(ed, inv)?;
            // `C-r =` lent the line to an expression (spec/input/evil.md#R144).
            if ed.expression_line_accept()? {
                return Ok(());
            }
            let minibuffer = ed.minibuffer().ok_or_else(not_active)?;
            let input = ed.buf(minibuffer.buffer)?.text();
            if minibuffer.takes_input {
                ed.minibuffer_accept(input);
                return Ok(());
            }
            let answer = match minibuffer.selected_candidate() {
                Some(candidate) => {
                    let full = minibuffer.full(candidate);
                    let enters = minibuffer
                        .source
                        .as_ref()
                        .is_some_and(|source| source.enters(&candidate.text));
                    if enters {
                        return ed.minibuffer_set_input(&full);
                    }
                    full
                }
                None if !minibuffer.require_match => input,
                None if minibuffer.is_candidate(&input) => input,
                None => {
                    ed.set_message("No match");
                    return Ok(());
                }
            };
            ed.minibuffer_accept(answer);
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "exit-minibuffer-with-input",
            Local,
            "Accept the input as typed, whatever is selected. A prompt that requires a match \
             takes it only if it is a candidate.",
            here!(),
        )
        .keys(&[(MINIBUFFER_LAYER, "M-RET")])
        .run(|ed, inv| {
            refuse_unless_owner(ed, inv)?;
            if ed.expression_line_accept()? {
                return Ok(());
            }
            let minibuffer = ed.minibuffer().ok_or_else(not_active)?;
            let input = ed.buf(minibuffer.buffer)?.text();
            if minibuffer.require_match && !minibuffer.is_candidate(&input) {
                ed.set_message("No match");
                return Ok(());
            }
            ed.minibuffer_accept(input);
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "minibuffer-keyboard-quit",
            Local,
            "Abort the prompt and return to the buffer it was opened from.",
            here!(),
        )
        .keys(&[
            (MINIBUFFER_LAYER, "C-g"),
            (MINIBUFFER_NORMAL_LAYER, "ESC"),
            (MINIBUFFER_EMACS_LAYER, "ESC"),
        ])
        .run(|ed, _| {
            // `C-r =`'s expression is left: the prompt's line comes back, the prompt stays.
            if ed.expression_line_cancel() {
                return Ok(());
            }
            // An expression waiting for its value, or the prompt `=`'s use, is forgotten
            // as `keyboard-quit` forgets it (spec/input/evil.md#R153).
            ed.expression_forget(None);
            if !ed.abort_prompt() {
                return Err(not_active());
            }
            ed.describing = false;
            ed.set_message("Quit");
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "minibuffer-complete",
            Reversible,
            "Replace the input with the selected candidate.",
            here!(),
        )
        .keys(&[(MINIBUFFER_LAYER, "TAB")])
        .run(|ed, _| {
            let minibuffer = ed.minibuffer().ok_or_else(not_active)?;
            if minibuffer.category == Some(Category::Urls) {
                return ed.url_prompt_complete();
            }
            if minibuffer.dynamic {
                // The input of such a prompt is a pattern, not the start of a candidate.
                ed.set_message("Nothing to complete here");
                return Ok(());
            }
            let Some(text) = minibuffer.selected_candidate().map(|c| minibuffer.full(c)) else {
                ed.set_message("No match");
                return Ok(());
            };
            ed.minibuffer_set_input(&text)
        }),
    );
    ed.define_command(
        Command::new(
            "minibuffer-next-candidate",
            Local,
            "Select the next candidate, wrapping at the end. In evil normal state j does this.",
            here!(),
        )
        .keys(&[
            (MINIBUFFER_LAYER, "C-n"),
            (MINIBUFFER_LAYER, "<down>"),
            (MINIBUFFER_NORMAL_LAYER, "j"),
        ])
        .run(|ed, inv| {
            ed.minibuffer_mut()?.move_selection(count(inv));
            Ok(())
        }),
    );
    ed.define_command(Command::new("minibuffer-previous-candidate", Local, "Select the previous candidate, wrapping at the start. In evil normal state k does this.", here!()).keys(&[
            (MINIBUFFER_LAYER, "C-p"),
            (MINIBUFFER_LAYER, "<up>"),
            (MINIBUFFER_NORMAL_LAYER, "k"),
        ]).run(|ed, inv| {
            ed.minibuffer_mut()?
                .move_selection(count(inv).saturating_neg());
            Ok(())
        }));

    for (name, key, word, doc) in [
        (
            "minibuffer-delete-char-or-directory",
            "DEL",
            false,
            "Delete the character before point; at the end of a file name that ends in /, \
             delete its last directory instead (vertico-directory-delete-char, as vertico's \
             configurations bind DEL). In evil normal state, move left as DEL does there.",
        ),
        (
            "minibuffer-delete-word-or-directory",
            "M-DEL",
            true,
            "Delete the word before point; in a file name, back to the / before it, and at \
             the end of one that ends in /, its last directory (vertico-directory-delete-word, \
             as vertico's configurations bind M-DEL).",
        ),
    ] {
        ed.define_command(
            Command::new(name, Reversible, doc, here!())
                .keys(&[(MINIBUFFER_LAYER, key)])
                .run(move |ed, inv| ed.minibuffer_delete_backward(inv, word)),
        );
    }
    ed.define_command(
        Command::new(
            "delete-minibuffer-contents",
            Effect::Local,
            "Delete everything typed in the prompt.",
            here!(),
        )
        .keys(&[(MINIBUFFER_LAYER, "s-DEL")])
        .run(|ed, _| ed.minibuffer_set_input("")),
    );
    ed.define_command(
        Command::new(
            "previous-history-element",
            Local,
            "Replace the input with the previous (older) answer of the prompt's history, with a \
             count that many answers back.",
            here!(),
        )
        .keys(&[(MINIBUFFER_LAYER, "M-p")])
        .run(|ed, inv| ed.minibuffer_history_move(count(inv))),
    );
    ed.define_command(
        Command::new(
            "next-history-element",
            Local,
            "Replace the input with the next (newer) answer of the prompt's history; past the \
             newest, the input as it was typed.",
            here!(),
        )
        .keys(&[(MINIBUFFER_LAYER, "M-n")])
        .run(|ed, inv| ed.minibuffer_history_move(count(inv).saturating_neg())),
    );

    ed.define_command(
        Command::new(
            "execute-extended-command",
            Local,
            "Read a command name in the minibuffer and run that command, with the prefix argument \
             given to this one. What it does to buffers is the chosen command's effect.",
            here!(),
        )
        .keys(
            // Command-X runs it too when nothing is selected (crate::command_keys).
            &[(GLOBAL_LAYER, "M-x")],
        )
        .run(|ed, inv| ed.execute_extended_command(inv.prefix_arg)),
    );
    ed.define_command(
        Command::new(
            "switch-to-buffer",
            Local,
            "Read the name of a buffer of the current workspace in the minibuffer and make that \
             buffer current. A name no buffer of the workspace has creates one there. Called \
             from Lisp with an argument, a buffer id or a name, it shows that buffer in the \
             selected window without asking.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-x b")])
        .run(|ed, inv| {
            fn switch_by_name(ed: &mut Editor, name: &str) -> Result<AfterPrompt, WireError> {
                if name.is_empty() {
                    return Err(WireError::new(BAD_INPUT, "Empty buffer name"));
                }
                let (id, new) = match ed.find_buffer_here(name) {
                    Some(id) => (id, false),
                    None => (ed.create_buffer(name), true),
                };
                ed.switch_to_buffer(id)?;
                if new {
                    ed.set_message(format!("{name} (new buffer)"));
                }
                Ok(AfterPrompt::Done)
            }
            match inv.args.first() {
                None => {
                    let candidates = ed.buffer_candidates(false);
                    let prompt = Prompt::call("Switch to buffer: ", switch_by_name);
                    ed.prompt(
                        prompt
                            .candidates(candidates)
                            .category(Category::Buffers)
                            .keep_order(),
                    )
                }
                Some(Value::Str(name)) => switch_by_name(ed, name).map(|_| ()),
                Some(Value::Int(id)) => {
                    let id = BufferId::try_from(*id).map_err(|_| {
                        WireError::new(BAD_INPUT, format!("{id} is not a buffer id"))
                    })?;
                    ed.switch_to_buffer(id)
                }
                Some(other) => Err(WireError::new(
                    BAD_INPUT,
                    format!("switch-to-buffer takes a buffer id or a name, not {other:?}"),
                )),
            }
        }),
    );
    ed.define_command(
        Command::new(
            "where-is",
            Local,
            "Read a command name in the minibuffer and report the keys bound to it.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-h w")])
        .run(|ed, _| {
            ed.prompt_for_command("Where is command: ", "describe-command", |ed, name| {
                ed.set_message(match ed.bindings_text(name) {
                    Some(keys) => format!("{name} is on {keys}"),
                    None => format!("{name} is not on any key"),
                });
                Ok(AfterPrompt::Done)
            })
        }),
    );
}

pub(crate) use crate::help::describe_command_named;

/// edom's leader keys that open a prompt (decision 0035). Called when evil defines its
/// layers.
pub(crate) fn bind_leader(ed: &mut Editor) {
    for (key, command) in [
        ("SPC :", "execute-extended-command"),
        ("SPC ,", "switch-to-buffer"),
        ("SPC b b", "switch-to-buffer"),
        ("SPC h f", "describe-function"),
        ("SPC h o", "describe-symbol"),
        ("SPC h v", "describe-variable"),
        ("SPC h w", "where-is"),
    ] {
        ed.bind_key_str(EVIL_LEADER_LAYER, key, command)
            .expect("leader binding is valid");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matching(candidates: &[&str], input: &str) -> Vec<String> {
        let folded: Vec<String> = candidates.iter().map(|c| c.to_lowercase()).collect();
        filter(&folded, input)
            .into_iter()
            .map(|i| candidates[i].to_owned())
            .collect()
    }

    const COMMANDS: [&str; 7] = [
        "undo-switch-branch",
        "switch-to-buffer",
        "undo",
        "execute-extended-command",
        "Buffer-Menu",
        "redo",
        "undo-tree",
    ];

    // spec: input/minibuffer#R11
    #[test]
    fn components_match_in_any_order_ignoring_case() {
        assert_eq!(matching(&COMMANDS, ""), COMMANDS);
        assert_eq!(matching(&COMMANDS, "   "), COMMANDS);
        assert_eq!(
            matching(&COMMANDS, "buffer"),
            ["Buffer-Menu", "switch-to-buffer"],
            "a prefix match ranks above a substring match"
        );
        assert_eq!(matching(&COMMANDS, "BUF sw"), ["switch-to-buffer"]);
        assert_eq!(matching(&COMMANDS, "sw buf"), ["switch-to-buffer"]);
        assert_eq!(
            matching(&COMMANDS, "switch"),
            ["switch-to-buffer", "undo-switch-branch"]
        );
        assert!(matching(&COMMANDS, "zzz").is_empty());
        assert!(matching(&COMMANDS, "undo zzz").is_empty());
        assert!(matching(&[], "a").is_empty());
    }

    // spec: input/minibuffer#R12, input/minibuffer#R13
    #[test]
    fn exact_matches_rank_first_then_prefixes_then_the_rest_by_score() {
        assert_eq!(
            matching(&COMMANDS, "undo"),
            [
                "undo",
                "undo-tree",
                "undo-switch-branch",
                "execute-extended-command"
            ],
            "the shorter prefix match first, the flex match last"
        );
        assert_eq!(
            matching(&COMMANDS, "do"),
            [
                "undo",
                "redo",
                "undo-tree",
                "undo-switch-branch",
                "execute-extended-command"
            ],
            "substrings by length, then the flex match"
        );
        assert_eq!(
            matching(&COMMANDS, "re"),
            ["redo", "undo-tree", "Buffer-Menu"],
            "the prefix match, the substring match, the flex match"
        );
        assert_eq!(
            matching(&["ab", "AB", "abc", "ab"], "ab"),
            ["ab", "AB", "ab", "abc"]
        );
    }

    // spec: input/minibuffer#R11
    #[test]
    fn components_match_as_word_prefixes_and_initialisms() {
        assert_eq!(
            matching(&COMMANDS, "sw-b"),
            ["switch-to-buffer", "undo-switch-branch"],
            "a match at the start scores more"
        );
        assert_eq!(matching(&COMMANDS, "s-t-b"), ["switch-to-buffer"]);
        assert_eq!(matching(&COMMANDS, "eec"), ["execute-extended-command"]);
        assert_eq!(
            matching(&COMMANDS, "stb"),
            ["switch-to-buffer", "undo-switch-branch"],
            "the initialism before the flex match"
        );
        assert_eq!(matching(&COMMANDS, "usb"), ["undo-switch-branch"]);
        // Pieces must start words, in order; without flex nothing else matches.
        let strict = |input: &str| {
            let folded: Vec<String> = COMMANDS.iter().map(|c| c.to_lowercase()).collect();
            let mut matcher = crate::matching::Matcher::new(input).without_flex();
            folded
                .iter()
                .filter(|c| matcher.matches(c).is_some())
                .count()
                == 0
        };
        assert!(strict("b-sw"));
        assert!(strict("xec-ext"));
        assert!(strict("bts"));
        assert_eq!(matching(&COMMANDS, "xec-ext"), ["execute-extended-command"]);
    }

    // spec: input/minibuffer#R11
    #[test]
    fn matching_handles_non_ascii_text() {
        let names = [
            "Notizen-Übersicht",
            "日本語 メモ",
            "naïve café",
            "λ-calculus",
        ];
        assert_eq!(matching(&names, "übersicht"), ["Notizen-Übersicht"]);
        assert_eq!(matching(&names, "メモ 日本"), ["日本語 メモ"]);
        assert_eq!(matching(&names, "CAFÉ"), ["naïve café"]);
        assert_eq!(matching(&names, "λ-c"), ["λ-calculus"]);
        assert_eq!(matching(&names, "nü"), ["Notizen-Übersicht"]);
        assert!(matching(&names, "ö").is_empty());
    }

    // spec: input/minibuffer#R14, input/minibuffer#R15
    #[test]
    fn selection_wraps_and_includes_the_input_only_when_any_input_is_acceptable() {
        let candidates: Vec<Candidate> = ["a", "b", "c"].into_iter().map(Candidate::new).collect();
        let mut minibuffer = Minibuffer {
            buffer: 2,
            origin: 1,
            serial: 1,
            prompt: String::new(),
            folded: candidates.iter().map(|c| c.text.clone()).collect(),
            candidates,
            source: None,
            base: String::new(),
            loaded: false,
            require_match: true,
            action: PromptAction::Command("x".into()),
            input: String::new(),
            rev: 0,
            matches: Vec::new(),
            selected: None,
            saved: Saved {
                history: UndoTree::new(),
                held_group: None,
            },
            dynamic: false,
            category: None,
            progress: Progress::default(),
            results: 0,
            owner_only: false,
            guarded: false,
            opened: std::time::Instant::now(),
            seen: std::time::Instant::now(),
            history: None,
            history_at: None,
            history_stash: String::new(),
            takes_input: false,
            layer: None,
            secret: false,
            secret_puts: 0,
            log_start: 0,
            sorted_by_use: None,
            order: Order::Best,
            used: Vec::new(),
            annotations: Default::default(),
            lisp_annotations: Default::default(),
        };
        minibuffer.refilter(String::new());
        assert_eq!(minibuffer.selected(), Some(0));
        minibuffer.move_selection(1);
        minibuffer.move_selection(1);
        assert_eq!(minibuffer.selected_candidate().unwrap().text, "c");
        minibuffer.move_selection(1);
        assert_eq!(minibuffer.selected(), Some(0));
        minibuffer.move_selection(-1);
        assert_eq!(minibuffer.selected(), Some(2));
        minibuffer.move_selection(-5);
        assert_eq!(minibuffer.selected(), Some(0));

        minibuffer.require_match = false;
        minibuffer.move_selection(-1);
        assert_eq!(minibuffer.selected(), None, "the input itself");
        minibuffer.move_selection(-1);
        assert_eq!(minibuffer.selected(), Some(2));
        minibuffer.move_selection(2);
        assert_eq!(minibuffer.selected(), Some(0));

        minibuffer.refilter("zzz".into());
        assert_eq!(minibuffer.selected(), None);
        minibuffer.move_selection(1);
        assert_eq!(minibuffer.selected(), None);
    }
}
