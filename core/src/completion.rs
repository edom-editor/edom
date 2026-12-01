//! Completion at point: company's front end over Emacs's `completion-at-point-functions`
//! (S12 of the package model, docs/design/package-model.md §6; spec/packages/model.md R72
//! to R78).
//!
//! A package adds a completion function ([`Editor::add_completion_function`], a capf). The
//! front end asks the functions, in the order they were added, after a pause in typing
//! (company's `company-idle-delay`, [`COMPLETION_IDLE_DELAY`]) once a word character was
//! typed outside evil's normal state and [`COMPLETION_MINIMUM_PREFIX`] of them are before
//! point, or at once with `completion-at-point` (`C-M-i`). A function answers that the
//! place is not its own (the next is asked), with candidates now, or that they come later:
//! then it hands them to [`Editor::completion_offer`] when it has them, and is told to give
//! up ([`CompletionFunction::cancel`]) after a command that typed nothing.
//!
//! What it offered is a session: the candidates that match what is typed since `start`
//! (ranked by the core's matcher, the owner's picks first within a tier, decision 0049) are
//! shown in a popup at `start` ([`crate::popup`], owner `completion`) with the `completion`
//! layer on in the buffer, as company's `company-active-map`: `C-n`/`M-n` and `C-p`/`M-p`
//! select, `RET`/`TAB` replace what was typed by the selected candidate and record the
//! pick, then call the offering function's exit (a capf's `:exit-function`), and `C-g`
//! closes. Typing narrows the candidates; the session closes when none match, when the one
//! left is what is typed, and when point leaves for before `start` or another buffer.
//!
//! The input method's candidates are not a session: its keys are its own (`C-f`, `C-b`,
//! digits, any other key putting the selected translation in), and it shares only the
//! popup with completion.

use std::sync::Arc;
use std::time::Duration;

use edom_protocol::{BufferId, Effect, TxnSource, WireError};

use crate::command::Command;
use crate::editor::{Editor, GLOBAL_LAYER};
use crate::evil::{EvilState, RepeatType, EVIL_STATE_PRECEDENCE};
use crate::here;
use crate::matching::{rank_texts, Order};
use crate::popup::{Popup, PopupKind, PopupRow};

/// The layer of the keys that act on the candidates shown (company's `company-active-map`),
/// on in a buffer while its session is.
pub const COMPLETION_LAYER: &str = "completion";
/// Above evil's states, below the input method's keys and the leader.
pub const COMPLETION_PRECEDENCE: i32 = EVIL_STATE_PRECEDENCE + 50;
/// The owner of the popup that shows the candidates.
pub const COMPLETION_POPUP: &str = "completion";
/// How long typing pauses before the completion functions are asked (company's
/// `company-idle-delay`).
pub const COMPLETION_IDLE_DELAY: Duration = Duration::from_millis(200);
/// How many word characters must be before point for them to be asked after a pause
/// (company's `company-minimum-prefix-length`).
pub const COMPLETION_MINIMUM_PREFIX: usize = 2;

/// Why a completion function is asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompletionTrigger {
    /// Typing paused for the delay (it is the function's to wait it out, as a delayed
    /// request does, so that typing on can replace it).
    Idle(Duration),
    /// `completion-at-point`: at once.
    Now,
}

/// What a completion function answers.
pub enum CompletionReply {
    /// The place is not this function's: the next is asked.
    None,
    /// Candidates now.
    Now(Completion),
    /// Candidates later, through [`Editor::completion_offer`].
    Later,
}

/// What a completion function offers: the candidates for the text from `start` to point
/// (a capf's `(START END COLLECTION . PROPS)`, END being point).
#[derive(Clone)]
pub struct Completion {
    pub buffer: BufferId,
    /// Where the text being completed starts.
    pub start: usize,
    pub candidates: Vec<CompletionCandidate>,
    /// The list the owner's picks are remembered under ([`Editor::record_pick`]).
    pub history: String,
}

impl Completion {
    pub fn new(
        buffer: BufferId,
        start: usize,
        candidates: Vec<CompletionCandidate>,
        history: impl Into<String>,
    ) -> Completion {
        Completion {
            buffer,
            start,
            candidates,
            history: history.into(),
        }
    }
}

/// One candidate.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CompletionCandidate {
    /// What the popup shows and the pick is remembered as.
    pub label: String,
    /// What is matched against what is typed.
    pub filter: String,
    /// What replaces what was typed.
    pub insert: String,
    pub kind: Option<PopupKind>,
    /// Shown beside the label, dimmed: a type, a signature.
    pub annotation: String,
}

impl CompletionCandidate {
    /// A candidate matched and inserted as its label.
    pub fn new(label: impl Into<String>) -> CompletionCandidate {
        let label = label.into();
        CompletionCandidate {
            filter: label.clone(),
            insert: label.clone(),
            label,
            ..CompletionCandidate::default()
        }
    }

    pub fn filter(mut self, filter: impl Into<String>) -> CompletionCandidate {
        self.filter = filter.into();
        self
    }

    pub fn insert(mut self, insert: impl Into<String>) -> CompletionCandidate {
        self.insert = insert.into();
        self
    }

    pub fn kind(mut self, kind: Option<PopupKind>) -> CompletionCandidate {
        self.kind = kind;
        self
    }

    pub fn annotation(mut self, annotation: impl Into<String>) -> CompletionCandidate {
        self.annotation = annotation.into();
        self
    }
}

/// What an exit function is told: the candidate put in (its index in the
/// [`Completion::candidates`] offered) and where its text now is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompletionExit {
    pub buffer: BufferId,
    pub candidate: usize,
    pub start: usize,
    pub end: usize,
}

pub type CompletionExitFn = Arc<dyn Fn(&mut Editor, CompletionExit) + Send + Sync>;
pub type CompletionFn = Arc<
    dyn Fn(&mut Editor, BufferId, CompletionTrigger) -> Result<CompletionReply, WireError>
        + Send
        + Sync,
>;
pub type CompletionCancelFn = Arc<dyn Fn(&mut Editor) + Send + Sync>;

/// A function of `completion-at-point-functions`.
#[derive(Clone)]
pub struct CompletionFunction {
    /// Its name, unique among the functions.
    pub name: String,
    pub complete: CompletionFn,
    /// Give up candidates promised for later: typing went elsewhere.
    pub cancel: Option<CompletionCancelFn>,
    /// Called after one of its candidates replaced what was typed (a capf's
    /// `:exit-function`): where a language server's further edits are made.
    pub exit: Option<CompletionExitFn>,
}

/// The candidates shown at point.
pub struct CompletionSession {
    pub buffer: BufferId,
    pub start: usize,
    candidates: Vec<CompletionCandidate>,
    history: String,
    /// The name of the function that offered it.
    function: String,
    /// The indices into `candidates` that match what is typed, best first.
    shown: Vec<usize>,
    /// Into `shown`.
    pub selected: usize,
}

impl CompletionSession {
    /// The labels of the candidates that match, best first.
    pub fn labels(&self) -> Vec<&str> {
        self.shown
            .iter()
            .map(|i| self.candidates[*i].label.as_str())
            .collect()
    }

    /// The name of the completion function that offered it.
    pub fn function(&self) -> &str {
        &self.function
    }

    fn rows(&self) -> Vec<PopupRow> {
        self.shown
            .iter()
            .map(|i| {
                let c = &self.candidates[*i];
                PopupRow::new(c.label.clone())
                    .kind(c.kind)
                    .annotation(c.annotation.clone())
            })
            .collect()
    }
}

/// The front end's state.
pub(crate) struct CompletionState {
    functions: Vec<(Option<&'static str>, CompletionFunction)>,
    session: Option<CompletionSession>,
    /// The current buffer, point and revision after the last command.
    last: Option<(BufferId, usize, u64)>,
    idle_delay: Duration,
}

impl Default for CompletionState {
    fn default() -> CompletionState {
        CompletionState {
            functions: Vec::new(),
            session: None,
            last: None,
            idle_delay: COMPLETION_IDLE_DELAY,
        }
    }
}

/// What a symbol is made of, for the prefix before point.
fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

impl Editor {
    /// Add `function` to `completion-at-point-functions`, for the package whose code runs
    /// now (it goes when the package is disabled) or for the core. One of the same name is
    /// replaced.
    pub fn add_completion_function(&mut self, function: CompletionFunction) {
        let owner = self.packages.recording();
        let functions = &mut self.completion.functions;
        functions.retain(|(_, f)| f.name != function.name);
        functions.push((owner, function));
    }

    /// Take the function named `name` out of `completion-at-point-functions`.
    pub fn remove_completion_function(&mut self, name: &str) {
        self.completion.functions.retain(|(_, f)| f.name != name);
    }

    /// The pause in typing before the completion functions are asked.
    pub fn set_completion_idle_delay(&mut self, delay: Duration) {
        self.completion.idle_delay = delay;
    }

    /// The candidates shown, if any.
    pub fn completion_session(&self) -> Option<&CompletionSession> {
        self.completion.session.as_ref()
    }

    /// Show `completion`'s candidates, offered by the completion function named `function`,
    /// in place of any shown: kept only while its buffer is current and point is not before
    /// its start, and when some match what is typed.
    pub fn completion_offer(&mut self, function: &str, completion: Completion) {
        let Completion {
            buffer,
            start,
            candidates,
            history,
        } = completion;
        if self.current_buffer() != buffer
            || self.buffer(buffer).is_none_or(|b| b.point() < start)
            || candidates.is_empty()
        {
            return;
        }
        self.completion_abort();
        self.completion.session = Some(CompletionSession {
            buffer,
            start,
            candidates,
            history,
            function: function.to_owned(),
            shown: Vec::new(),
            selected: 0,
        });
        self.completion_narrow();
    }

    /// Close the candidates (company's `company-abort`).
    pub fn completion_abort(&mut self) {
        if let Some(session) = self.completion.session.take() {
            let _ = self.set_layer_enabled_in(COMPLETION_LAYER, session.buffer, false);
        }
        self.set_popup(COMPLETION_POPUP, None);
    }

    /// Ask the completion functions, in order, until one answers: `Err` when one fails.
    pub fn completion_at_point(&mut self, trigger: CompletionTrigger) -> Result<(), WireError> {
        let buffer = self.current_buffer();
        let functions = self.completion.functions.clone();
        for (owner, function) in functions {
            let complete = function.complete.clone();
            let reply = match owner {
                Some(key) => self.run_as_package(key, |ed| complete(ed, buffer, trigger)),
                None => complete(self, buffer, trigger),
            }?;
            match reply {
                CompletionReply::None => continue,
                CompletionReply::Now(completion) => {
                    self.completion_offer(&function.name, completion);
                    return Ok(());
                }
                CompletionReply::Later => return Ok(()),
            }
        }
        Ok(())
    }

    /// Select the candidate `step` after the selected one, wrapping round (company's
    /// `company-select-next` and `-previous`).
    pub fn completion_select(&mut self, step: isize) {
        let Some(session) = &mut self.completion.session else {
            return;
        };
        let n = session.shown.len() as isize;
        session.selected = (session.selected as isize + step).rem_euclid(n) as usize;
        let selected = session.selected;
        self.select_popup_row(COMPLETION_POPUP, Some(selected));
    }

    /// Replace what was typed by the selected candidate, in one transaction, record the
    /// pick and call the offering function's exit (company's `company-complete-selection`).
    pub fn completion_accept(&mut self) -> Result<(), WireError> {
        let Some(session) = self.completion.session.take() else {
            return Ok(());
        };
        let _ = self.set_layer_enabled_in(COMPLETION_LAYER, session.buffer, false);
        self.set_popup(COMPLETION_POPUP, None);
        let index = session.shown[session.selected];
        let candidate = &session.candidates[index];
        self.record_pick(&session.history, &candidate.label);
        let (buffer, start) = (session.buffer, session.start);
        let point = self.buf(buffer)?.point();
        let text = candidate.insert.clone();
        self.edit(buffer, TxnSource::Native, None, |rec| {
            rec.delete(start, point)?;
            rec.insert(start, &text)
        })?;
        let offered = self
            .completion
            .functions
            .iter()
            .find(|(_, f)| f.name == session.function)
            .and_then(|(owner, f)| Some((*owner, f.exit.clone()?)));
        if let Some((owner, exit)) = offered {
            let exit_info = CompletionExit {
                buffer,
                candidate: index,
                start,
                end: start + text.chars().count(),
            };
            match owner {
                Some(key) => self.run_as_package(key, |ed| exit(ed, exit_info)),
                None => exit(self, exit_info),
            }
        }
        Ok(())
    }

    /// Keep the candidates that match what is typed now, show them and turn the layer
    /// on; close when none match or the one left is what is typed.
    fn completion_narrow(&mut self) {
        let Some(session) = &self.completion.session else {
            return;
        };
        let buffer = session.buffer;
        let typed = self
            .buffer(buffer)
            .and_then(|leaf| leaf.substring(session.start, leaf.point()).ok())
            .unwrap_or_default()
            .to_lowercase();
        let filters: Vec<&str> = session
            .candidates
            .iter()
            .map(|c| c.filter.as_str())
            .collect();
        let labels: Vec<&str> = session
            .candidates
            .iter()
            .map(|c| c.label.as_str())
            .collect();
        let used = self.picked_places(&session.history, &labels);
        let shown = rank_texts(&filters, &typed, &used, Order::Best);
        let only_exact =
            shown.len() == 1 && session.candidates[shown[0]].insert.to_lowercase() == typed;
        if shown.is_empty() || only_exact {
            self.completion_abort();
            return;
        }
        let session = self.completion.session.as_mut().expect("checked");
        session.selected = session.selected.min(shown.len() - 1);
        session.shown = shown;
        let popup = Popup::new(session.buffer, session.start, session.rows())
            .with_selected(Some(session.selected));
        self.set_popup(COMPLETION_POPUP, Some(popup));
        let _ = self.set_layer_enabled_in(COMPLETION_LAYER, buffer, true);
    }

    /// Where the word before point in `buffer` starts, and how long it is.
    fn completion_prefix(&self, buffer: BufferId) -> Option<(usize, usize)> {
        let leaf = self.buffer(buffer)?;
        let point = leaf.point();
        let mut start = point;
        while start > 0 && leaf.char_at(start - 1).is_some_and(is_word) {
            start -= 1;
        }
        Some((start, point - start))
    }

    /// After a command or a batch, before the packages' work: narrow the candidates shown
    /// or close them. Returns whether a word character was just typed, for
    /// [`Editor::completion_after_packages`].
    pub(crate) fn completion_after_command(&mut self) -> bool {
        let current = self.current_buffer();
        let Some(leaf) = self.buffer(current) else {
            return false;
        };
        let now = (current, leaf.point(), leaf.rev());
        let word_before = now.1 > 0 && leaf.char_at(now.1 - 1).is_some_and(is_word);
        let before = self.completion.last.replace(now);
        if before == Some(now) {
            return false;
        }
        let (buffer, point, rev) = now;
        let typed = word_before
            && before.is_some_and(|(b, p, r)| b == buffer && r != rev && point == p + 1);
        if let Some(session) = &self.completion.session {
            if session.buffer != buffer || point < session.start {
                self.completion_abort();
            } else {
                self.completion_narrow();
            }
        }
        if !typed {
            self.completion_cancel();
        }
        typed
    }

    /// After the packages' post-command work (so that what they send of the edit goes
    /// first): ask the completion functions after the pause when a word long enough was
    /// typed outside evil's normal state.
    pub(crate) fn completion_after_packages(&mut self, typed: bool) {
        if !typed || self.evil_state() == Some(EvilState::Normal) {
            return;
        }
        let buffer = self.current_buffer();
        if self
            .completion_prefix(buffer)
            .is_some_and(|(_, n)| n >= COMPLETION_MINIMUM_PREFIX)
        {
            let delay = self.completion.idle_delay;
            let _ = self.completion_at_point(CompletionTrigger::Idle(delay));
        }
    }

    /// Tell the functions to give up what they promised for later.
    fn completion_cancel(&mut self) {
        let functions = self.completion.functions.clone();
        for (owner, function) in functions {
            let Some(cancel) = function.cancel else {
                continue;
            };
            match owner {
                Some(key) => self.run_as_package(key, |ed| cancel(ed)),
                None => cancel(self),
            }
        }
    }

    /// Forget the session of a buffer that is gone.
    pub(crate) fn completion_forget_buffer(&mut self, buffer: BufferId) {
        if self
            .completion
            .session
            .as_ref()
            .is_some_and(|s| s.buffer == buffer)
        {
            self.completion.session = None;
        }
    }

    /// Forget the functions a package that is disabled added, and what they offered.
    pub(crate) fn completion_forget_package(&mut self, key: &str) {
        self.completion
            .functions
            .retain(|(owner, _)| *owner != Some(key));
        let functions = &self.completion.functions;
        if self
            .completion
            .session
            .as_ref()
            .is_some_and(|s| !functions.iter().any(|(_, f)| f.name == s.function))
        {
            self.completion_abort();
        }
    }
}

pub(crate) fn install(ed: &mut Editor) {
    use Effect::{External, Local, Reversible};
    ed.define_layer(COMPLETION_LAYER, COMPLETION_PRECEDENCE);
    ed.define_command(
        Command::new(
            "completion-at-point",
            External,
            "Complete the text before point now: ask completion-at-point-functions, which \
             may ask a language server.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-M-i")])
        .run(|ed, _| ed.completion_at_point(CompletionTrigger::Now)),
    );
    ed.define_command(
        Command::new(
            "company-select-next",
            Local,
            "Select the next completion candidate.",
            here!(),
        )
        .keys(&[(COMPLETION_LAYER, "C-n"), (COMPLETION_LAYER, "M-n")])
        .run(|ed, _| {
            ed.completion_select(1);
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "company-select-previous",
            Local,
            "Select the previous completion candidate.",
            here!(),
        )
        .keys(&[(COMPLETION_LAYER, "C-p"), (COMPLETION_LAYER, "M-p")])
        .run(|ed, _| {
            ed.completion_select(-1);
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "company-complete-selection",
            Reversible,
            "Insert the selected completion candidate in place of the text typed.",
            here!(),
        )
        .keys(&[(COMPLETION_LAYER, "RET"), (COMPLETION_LAYER, "TAB")])
        .run(|ed, _| ed.completion_accept()),
    );
    ed.define_command(
        Command::new(
            "company-abort",
            Local,
            "Close the completion candidates.",
            here!(),
        )
        .keys(&[(COMPLETION_LAYER, "C-g")])
        .run(|ed, _| {
            ed.completion_abort();
            Ok(())
        }),
    );
    // Evil's `.` puts the completion's text again, as Vim records completed text; asking
    // for candidates and moving through them is not part of the change (evil's
    // `evil-declare-change-repeat` and `evil-declare-ignore-repeat` of company's commands).
    ed.evil_declare_repeat("company-complete-selection", RepeatType::Change);
    for command in [
        "completion-at-point",
        "company-select-next",
        "company-select-previous",
        "company-abort",
    ] {
        ed.evil_declare_repeat(command, RepeatType::Ignore);
    }
}
