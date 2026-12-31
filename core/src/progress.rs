//! Progress reporters and cancellation tokens (decision 0102): what a long job shows in the
//! mode line, and how `C-g` and a remote-control client's `cancel` reach it.
//!
//! - A [`ProgressReporter`] is Emacs's progress reporter (`make-progress-reporter`,
//!   `progress-reporter-update`, `progress-reporter-done`): a message and, when the job can
//!   tell, how far it has come between a least and a greatest value. The mode line's job
//!   segment shows the newest one running where the buffer's own job (a language server's)
//!   says nothing: "Fetching package foo: cloning... 40%", with "+2" when there are more.
//!   It is cheap to clone and may be updated from any thread; the editor is woken when what
//!   it shows changes. It is done when [`ProgressReporter::done`] is called or the last
//!   clone is dropped.
//! - Every reporter has a [`CancelToken`]: cooperative cancellation. The job asks
//!   [`CancelToken::is_cancelled`] between steps, and hangs what stops it at once (killing
//!   the child it waits for) on [`CancelToken::on_cancel`]. Native commands run on the
//!   editor's thread and return; their long work is a job on another thread, which is what
//!   a token reaches.
//! - Who cancels: `C-g` (`keyboard-quit`) cancels the jobs of the command the owner ran
//!   last, when they have run nothing else since (they are still waiting for it, as Emacs's
//!   `C-g` quits what the user waits for); a remote-control `cancel` the jobs its request
//!   started; `progress-cancel` any job, chosen by its message. A job started outside any
//!   command (a refresh after a save) is the editor's own: only `progress-cancel` stops it.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};

use crate::browse::BackgroundWaker;

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

type Callback = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct TokenInner {
    cancelled: AtomicBool,
    callbacks: Mutex<Vec<(u64, Callback)>>,
    next: AtomicU64,
}

/// Cooperative cancellation: cheap to clone, shared by every copy, set once.
#[derive(Clone, Default)]
pub struct CancelToken {
    inner: Arc<TokenInner>,
}

impl std::fmt::Debug for CancelToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CancelToken")
            .field("cancelled", &self.is_cancelled())
            .finish()
    }
}

impl CancelToken {
    pub fn new() -> CancelToken {
        CancelToken::default()
    }

    /// Whether the job was asked to stop.
    pub fn is_cancelled(&self) -> bool {
        self.inner.cancelled.load(Ordering::SeqCst)
    }

    /// Ask the job to stop: run what [`CancelToken::on_cancel`] hung on it, once. Returns
    /// whether it was not cancelled before.
    pub fn cancel(&self) -> bool {
        if self.inner.cancelled.swap(true, Ordering::SeqCst) {
            return false;
        }
        let callbacks = std::mem::take(&mut *lock(&self.inner.callbacks));
        for (_, callback) in callbacks {
            callback();
        }
        true
    }

    /// Run `stop` when the token is cancelled (at once if it is already), unless the
    /// returned guard was dropped first: hang the kill of a child on it while waiting for
    /// the child, and drop the guard once it has ended.
    pub fn on_cancel(&self, stop: impl FnOnce() + Send + 'static) -> OnCancel {
        let id = self.inner.next.fetch_add(1, Ordering::SeqCst);
        {
            let mut callbacks = lock(&self.inner.callbacks);
            if !self.is_cancelled() {
                callbacks.push((id, Box::new(stop)));
                return OnCancel {
                    token: Arc::downgrade(&self.inner),
                    id,
                };
            }
        }
        stop();
        OnCancel {
            token: Weak::new(),
            id,
        }
    }
}

/// What [`CancelToken::on_cancel`] hung on a token; dropping it takes it off.
#[must_use = "dropping it at once takes the callback off the token"]
pub struct OnCancel {
    token: Weak<TokenInner>,
    id: u64,
}

impl Drop for OnCancel {
    fn drop(&mut self) {
        if let Some(token) = self.token.upgrade() {
            lock(&token.callbacks).retain(|(id, _)| *id != self.id);
        }
    }
}

#[derive(Debug, Clone, Default)]
struct State {
    message: String,
    /// The least and greatest values, when the job can tell how far it is.
    range: Option<(i64, i64)>,
    value: Option<i64>,
    done: bool,
    /// What the mode line was last woken for: percent and message.
    shown: (Option<u16>, String),
    /// The buffer the job is for, when it is for one: only that buffer's mode line shows
    /// it ([`ProgressReporter::set_buffer`]).
    buffer: Option<crate::BufferId>,
}

struct Shared {
    id: u64,
    token: CancelToken,
    state: Mutex<State>,
    waker: Option<BackgroundWaker>,
}

/// A long job's progress, as Emacs's progress reporters: see the module.
#[derive(Clone)]
pub struct ProgressReporter {
    shared: Arc<Shared>,
}

impl std::fmt::Debug for ProgressReporter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProgressReporter")
            .field("id", &self.shared.id)
            .field("message", &self.message())
            .finish()
    }
}

impl ProgressReporter {
    /// Its number in [`crate::Editor::progress_reporters`].
    pub fn id(&self) -> u64 {
        self.shared.id
    }

    pub fn message(&self) -> String {
        lock(&self.shared.state).message.clone()
    }

    /// The job is for `buffer` (checking its file): only that buffer's mode line shows it,
    /// not every buffer's. The progress list and `C-g` still see it.
    pub fn set_buffer(&self, buffer: crate::BufferId) {
        self.change(|state| state.buffer = Some(buffer));
    }

    /// The buffer the job is for, if [`ProgressReporter::set_buffer`] said one.
    pub fn buffer(&self) -> Option<crate::BufferId> {
        lock(&self.shared.state).buffer
    }

    /// Say what it does now ("cloning github:me/foo").
    pub fn set_message(&self, message: impl Into<String>) {
        let message = message.into();
        self.change(|state| state.message = message);
    }

    /// It has come to `value`, between the least and greatest values it was made with
    /// (`progress-reporter-update`). A reporter made without them ignores it.
    pub fn update(&self, value: i64) {
        self.change(|state| state.value = Some(value));
    }

    /// The job is over (`progress-reporter-done`): the mode line no longer shows it.
    pub fn done(&self) {
        self.change(|state| state.done = true);
    }

    pub fn is_done(&self) -> bool {
        lock(&self.shared.state).done
    }

    /// How far it has come, in thousandths, when it can tell.
    pub fn fraction(&self) -> Option<u16> {
        fraction(&lock(&self.shared.state))
    }

    /// Whether the job was asked to stop ([`CancelToken::is_cancelled`]).
    pub fn is_cancelled(&self) -> bool {
        self.shared.token.is_cancelled()
    }

    /// Its token, for the job to hand to what it runs.
    pub fn token(&self) -> &CancelToken {
        &self.shared.token
    }

    /// Change the state, and wake the editor if what the mode line shows changed.
    fn change(&self, f: impl FnOnce(&mut State)) {
        let wake = {
            let mut state = lock(&self.shared.state);
            f(&mut state);
            let percent = fraction(&state).map(|f| f / 10);
            let now = match state.done {
                true => (None, String::new()),
                false => (percent, state.message.clone()),
            };
            let changed = now != state.shown;
            state.shown = now;
            changed
        };
        if wake {
            if let Some(waker) = &self.shared.waker {
                waker();
            }
        }
    }
}

fn fraction(state: &State) -> Option<u16> {
    let (min, max) = state.range?;
    let value = state.value?;
    if max <= min {
        return None;
    }
    let done = (value.clamp(min, max) - min) as f64 / (max - min) as f64;
    Some((done * 1000.0).round() as u16)
}

/// Who a reporter's job is for: who may cancel it besides `progress-cancel`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Owner {
    /// Started outside any command: the editor's own.
    Editor,
    /// Started by the owner's command of this serial ([`Reporters::command_started`]).
    Command(u64),
    /// Started for a remote-control request, by its serial.
    Remote(u64),
    /// A Lisp principal's reporter, by its own number, for one invocation.
    Lisp {
        principal: String,
        id: i64,
        invoke: edom_protocol::InvokeId,
    },
}

struct Entry {
    reporter: Weak<Shared>,
    owner: Owner,
    /// A Lisp reporter is held here, its handle being on the other side.
    held: Option<ProgressReporter>,
}

/// The reporters the editor knows, newest last.
#[derive(Default)]
pub(crate) struct Reporters {
    entries: Vec<Entry>,
    next: u64,
    /// The serials of the owner's command before the one running and of that one.
    previous: u64,
    current: u64,
}

/// One running job, as [`crate::Editor::progress_reporters`] lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgressInfo {
    pub id: u64,
    pub message: String,
    /// In thousandths, when it can tell.
    pub fraction: Option<u16>,
    pub cancelled: bool,
}

impl Reporters {
    /// An outermost command of the owner's starts.
    pub(crate) fn command_started(&mut self) {
        self.previous = self.current;
        self.current += 1;
    }

    pub(crate) fn current_command(&self) -> u64 {
        self.current
    }

    pub(crate) fn previous_command(&self) -> u64 {
        self.previous
    }

    /// Forget the reporters that are done or gone.
    fn prune(&mut self) {
        self.entries
            .retain(|e| e.reporter.upgrade().is_some_and(|s| !lock(&s.state).done));
    }

    fn live(&self) -> impl Iterator<Item = (&Owner, ProgressReporter)> + '_ {
        self.entries.iter().filter_map(|e| {
            e.reporter
                .upgrade()
                .filter(|s| !lock(&s.state).done)
                .map(|shared| (&e.owner, ProgressReporter { shared }))
        })
    }

    pub(crate) fn make(
        &mut self,
        message: &str,
        range: Option<(i64, i64)>,
        owner: Owner,
        waker: Option<BackgroundWaker>,
    ) -> ProgressReporter {
        self.prune();
        self.next += 1;
        let reporter = ProgressReporter {
            shared: Arc::new(Shared {
                id: self.next,
                token: CancelToken::new(),
                state: Mutex::new(State {
                    message: message.to_owned(),
                    range,
                    ..State::default()
                }),
                waker,
            }),
        };
        let held = matches!(owner, Owner::Lisp { .. }).then(|| reporter.clone());
        self.entries.push(Entry {
            reporter: Arc::downgrade(&reporter.shared),
            owner,
            held,
        });
        reporter
    }

    pub(crate) fn running(&self) -> Vec<ProgressReporter> {
        self.live().map(|(_, r)| r).collect()
    }

    /// Cancel the running reporters `which` picks; how many.
    pub(crate) fn cancel(&self, which: impl Fn(&Owner, &ProgressReporter) -> bool) -> usize {
        let picked: Vec<ProgressReporter> = self
            .live()
            .filter(|(owner, r)| which(owner, r))
            .map(|(_, r)| r)
            .collect();
        picked.iter().filter(|r| r.token().cancel()).count()
    }

    /// The Lisp reporter `id` of `principal`, if it runs.
    pub(crate) fn lisp(&self, principal: &str, id: i64) -> Option<ProgressReporter> {
        self.live()
            .find(|(owner, _)| {
                matches!(owner, Owner::Lisp { principal: p, id: i, .. } if p == principal && *i == id)
            })
            .map(|(_, r)| r)
    }

    /// Drop what is held for Lisp invocation `invoke`, or for every invocation: its
    /// reporters are done.
    pub(crate) fn lisp_ended(&mut self, invoke: Option<edom_protocol::InvokeId>) {
        for entry in &mut self.entries {
            if let Owner::Lisp { invoke: i, .. } = entry.owner {
                if invoke.is_none_or(|invoke| invoke == i) {
                    if let Some(held) = entry.held.take() {
                        held.done();
                    }
                }
            }
        }
    }

    pub(crate) fn infos(&self) -> Vec<ProgressInfo> {
        self.live()
            .map(|(_, r)| ProgressInfo {
                id: r.id(),
                message: r.message(),
                fraction: r.fraction(),
                cancelled: r.is_cancelled(),
            })
            .collect()
    }
}

// ----- the editor's side ---------------------------------------------------------------------

use crate::command::Command;
use crate::editor::Editor;
use crate::here;
use crate::mode_line::ModeLineJob;
use crate::BufferId;
use edom_protocol::{Effect, Value, WireError};

/// Error kind of a job that was cancelled.
pub const CANCELLED: &str = "cancelled";

impl Editor {
    /// A progress reporter for a long job (Emacs's `make-progress-reporter`): `message` is
    /// what the mode line shows; with `range`, the least and greatest values
    /// [`ProgressReporter::update`] goes between, and the percent is shown too. Its token
    /// is cancelled by `C-g` when the job is the last command's, by a remote-control
    /// `cancel` when it is a request's, and by `progress-cancel` (decision 0102).
    pub fn make_progress_reporter(
        &mut self,
        message: &str,
        range: Option<(i64, i64)>,
    ) -> ProgressReporter {
        let owner = if let Some(serial) = self.remote_control_request_now() {
            Owner::Remote(serial)
        } else if self.depth > 0 || self.running_for_lisp() {
            Owner::Command(self.progress.current_command())
        } else {
            Owner::Editor
        };
        let waker = self.broker.waker();
        self.progress.make(message, range, owner, waker)
    }

    /// The jobs reporting progress that run now, oldest first.
    pub fn progress_reporters(&self) -> Vec<ProgressInfo> {
        self.progress.infos()
    }

    /// Cancel the running job `id` ([`ProgressInfo::id`]). Returns whether there was one
    /// not cancelled yet.
    pub fn cancel_progress(&mut self, id: u64) -> bool {
        self.progress.cancel(|_, r| r.id() == id) > 0
    }

    /// `C-g`: cancel the jobs of the command the owner ran before it, if they have run no
    /// other since. How many.
    pub(crate) fn cancel_waited_progress(&mut self) -> usize {
        let waited = self.progress.previous_command();
        self.progress
            .cancel(|owner, _| *owner == Owner::Command(waited))
    }

    /// A remote-control `cancel` of request `serial`: its jobs. How many.
    pub(crate) fn cancel_remote_progress(&mut self, serial: u64) -> usize {
        self.progress
            .cancel(|owner, _| *owner == Owner::Remote(serial))
    }

    /// An outermost command of the owner's starts (not one a Lisp command runs).
    pub(crate) fn progress_command_started(&mut self) {
        self.progress.command_started();
    }

    /// What the mode line's job segment shows of the reporters: the newest one, "+N" for
    /// the others.
    /// The newest job reporting progress that `buffer`'s mode line shows: one for no
    /// buffer in particular, or for `buffer`.
    pub(crate) fn progress_mode_line_job(&self, buffer: BufferId) -> Option<ModeLineJob> {
        let running: Vec<ProgressReporter> = self
            .progress
            .running()
            .into_iter()
            .filter(|r| !r.message().is_empty())
            .filter(|r| r.buffer().is_none_or(|own| own == buffer))
            .collect();
        let newest = running.last()?;
        let mut text = newest.message();
        if let Some(fraction) = newest.fraction() {
            text.push_str(&format!(" {}%", fraction / 10));
        }
        if running.len() > 1 {
            text.push_str(&format!(" +{}", running.len() - 1));
        }
        Some(ModeLineJob {
            text,
            fraction: newest.fraction(),
        })
    }

    /// The Lisp invocation `invoke` ended: its reporters are done.
    pub fn progress_invoke_ended(&mut self, invoke: edom_protocol::InvokeId) {
        self.progress.lisp_ended(Some(invoke));
    }

    /// The Lisp runtime went: every Lisp reporter is done.
    pub(crate) fn progress_forget_lisp(&mut self) {
        self.progress.lisp_ended(None);
    }

    /// The Lisp side's `progress-reporter-update` (and its first call, which makes it): the
    /// reporter `id` of the Lisp principal whose command runs.
    fn lisp_progress(&mut self, args: &[Value]) -> Result<(), WireError> {
        let bad = || {
            WireError::new(
                crate::minibuffer::BAD_INPUT,
                "progress-reporter-update takes ID MESSAGE MIN MAX VALUE (nil when not known)",
            )
        };
        let int = |v: Option<&Value>| match v {
            Some(Value::Int(n)) => Ok(Some(*n)),
            Some(v) if v.is_nil() => Ok(None),
            None => Ok(None),
            _ => Err(bad()),
        };
        let id = int(args.first())?.ok_or_else(bad)?;
        let message = match args.get(1) {
            Some(Value::Str(s)) => s.clone(),
            _ => return Err(bad()),
        };
        let (min, max, value) = (int(args.get(2))?, int(args.get(3))?, int(args.get(4))?);
        let Some((principal, invoke)) = self.lisp_progress_caller() else {
            return Err(WireError::new(
                crate::minibuffer::BAD_INPUT,
                "progress-reporter-update is for Lisp commands",
            ));
        };
        let reporter = match self.progress.lisp(&principal, id) {
            Some(r) => r,
            None => {
                let range = min.zip(max);
                let waker = self.broker.waker();
                let owner = Owner::Lisp {
                    principal,
                    id,
                    invoke,
                };
                self.progress.make(&message, range, owner, waker)
            }
        };
        reporter.set_message(message);
        if let Some(value) = value {
            reporter.update(value);
        }
        Ok(())
    }

    fn lisp_progress_done(&mut self, args: &[Value]) -> Result<(), WireError> {
        let Some(Value::Int(id)) = args.first() else {
            return Err(WireError::new(
                crate::minibuffer::BAD_INPUT,
                "progress-reporter-done takes the reporter's ID",
            ));
        };
        if let Some((principal, _)) = self.lisp_progress_caller() {
            if let Some(reporter) = self.progress.lisp(&principal, *id) {
                reporter.done();
            }
        }
        Ok(())
    }

    /// The Lisp principal whose command runs now, and its invocation.
    fn lisp_progress_caller(&self) -> Option<(String, edom_protocol::InvokeId)> {
        let invoke = self.running_invoke()?;
        let principal = self
            .invoke_caller_package()
            .unwrap_or_else(|| crate::grants::UNKNOWN_PACKAGE.to_owned());
        Some((principal, invoke))
    }
}

/// `progress-cancel`, and the commands the control Lisp's progress reporters run.
pub(crate) fn install(ed: &mut Editor) {
    ed.define_command(
        Command::new(
            "progress-cancel",
            Effect::Local,
            "Cancel a job that reports its progress in the mode line (a fetch, a version \
             control job): the one running, or the one chosen by its message when there are \
             several. C-g cancels the job of the command run just before it.",
            here!(),
        )
        .run(|ed, inv| {
            let running = ed.progress_reporters();
            let chosen = match inv.args.first() {
                Some(Value::Str(message)) => running.iter().find(|r| &r.message == message),
                _ if running.len() == 1 => running.first(),
                _ if running.is_empty() => {
                    ed.set_message("No job is running");
                    return Ok(());
                }
                _ => {
                    let candidates = running
                        .iter()
                        .map(|r| crate::minibuffer::Candidate::new(r.message.clone()))
                        .collect();
                    let prompt = crate::minibuffer::Prompt::new(
                        "Cancel job: ",
                        crate::minibuffer::PromptAction::Command("progress-cancel".to_owned()),
                    )
                    .candidates(candidates)
                    .require_match(true);
                    return ed.prompt(prompt);
                }
            };
            match chosen.map(|r| (r.id, r.message.clone())) {
                Some((id, message)) => {
                    ed.cancel_progress(id);
                    ed.set_message(format!("Cancelled: {message}"));
                    Ok(())
                }
                None => Err(WireError::new(CANCELLED, "no such job is running")),
            }
        }),
    );
    ed.define_command(
        Command::new(
            "progress-reporter-update",
            Effect::Pure,
            "What the control Lisp's progress-reporter-update runs: ID MESSAGE MIN MAX VALUE \
             for the Lisp command that runs. The first call for an ID makes the reporter; \
             it is done with progress-reporter-done or when the command ends.",
            here!(),
        )
        .run(|ed, inv| ed.lisp_progress(&inv.args)),
    );
    ed.define_command(
        Command::new(
            "progress-reporter-done",
            Effect::Pure,
            "What the control Lisp's progress-reporter-done runs: the reporter ID is done.",
            here!(),
        )
        .run(|ed, inv| ed.lisp_progress_done(&inv.args)),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    // spec: input/commands#R53
    #[test]
    fn a_token_runs_what_hangs_on_it_once_unless_taken_off() {
        let token = CancelToken::new();
        let ran = Arc::new(AtomicUsize::new(0));
        let r = ran.clone();
        let kept = token.on_cancel(move || {
            r.fetch_add(1, Ordering::SeqCst);
        });
        let r = ran.clone();
        let dropped = token.on_cancel(move || {
            r.fetch_add(10, Ordering::SeqCst);
        });
        drop(dropped);
        assert!(!token.is_cancelled());
        assert!(token.clone().cancel());
        assert!(!token.cancel(), "once");
        assert!(token.is_cancelled());
        assert_eq!(ran.load(Ordering::SeqCst), 1);
        // Hung on a cancelled token, it runs at once.
        let r = ran.clone();
        let _late = token.on_cancel(move || {
            r.fetch_add(100, Ordering::SeqCst);
        });
        assert_eq!(ran.load(Ordering::SeqCst), 101);
        drop(kept);
    }

    #[test]
    fn reporters_tell_their_fraction_wake_on_change_and_end_when_done_or_dropped() {
        let woken = Arc::new(AtomicUsize::new(0));
        let w = woken.clone();
        let waker: BackgroundWaker = Arc::new(move || {
            w.fetch_add(1, Ordering::SeqCst);
        });
        let mut reporters = Reporters::default();
        let a = reporters.make("Counting", Some((0, 200)), Owner::Editor, Some(waker));
        assert_eq!(a.fraction(), None);
        a.update(50);
        assert_eq!(a.fraction(), Some(250));
        let after = woken.load(Ordering::SeqCst);
        a.update(51);
        assert_eq!(
            woken.load(Ordering::SeqCst),
            after,
            "the percent did not change"
        );
        a.update(500);
        assert_eq!(a.fraction(), Some(1000), "clamped");
        let b = reporters.make("Fetching", None, Owner::Command(1), None);
        assert_eq!(reporters.running().len(), 2);
        a.done();
        assert_eq!(reporters.infos().len(), 1);
        drop(b);
        assert!(reporters.running().is_empty(), "the last handle went");
        // Cancelling picks by owner.
        let c = reporters.make("c", None, Owner::Command(3), None);
        let d = reporters.make("d", None, Owner::Remote(7), None);
        assert_eq!(reporters.cancel(|o, _| *o == Owner::Remote(7)), 1);
        assert!(d.is_cancelled() && !c.is_cancelled());
    }

    #[test]
    fn a_lisp_reporter_is_held_until_its_invocation_ends() {
        let mut reporters = Reporters::default();
        let owner = Owner::Lisp {
            principal: "foo".into(),
            id: 1,
            invoke: 9,
        };
        drop(reporters.make("Lisp", Some((0, 10)), owner, None));
        let found = reporters.lisp("foo", 1).expect("held");
        found.update(5);
        drop(found);
        assert_eq!(reporters.infos()[0].fraction, Some(500));
        reporters.lisp_ended(Some(8));
        assert_eq!(reporters.infos().len(), 1);
        reporters.lisp_ended(Some(9));
        assert!(reporters.infos().is_empty());
    }
}
