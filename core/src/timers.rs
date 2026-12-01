//! The Lisp's timers, Emacs's `run-with-timer` and `run-with-idle-timer` (decision 0139).
//!
//! A timer is kept here, not in the Lisp: the core's clock says when it is due, and the
//! core's input clock when edom is idle, so that no Lisp thread waits and no Lisp runs on the
//! render thread (invariant 5). The runtime subscribes the timer's function to the event
//! `timer-event-handler` (Emacs's name for what runs timers) under a handler id of its own,
//! and starts the timer with the native command `timer-start` naming that id. When the timer
//! is due the core queues a run of exactly that handler, which the host sends as any hook's
//! run: as an invoke, with the current buffer current, held to its budget, its edits one undo
//! step (decisions 0121, 0122). A timer whose handler is gone (`reload-init`, `remove-hook`)
//! is dropped; one of a disabled package waits.

use std::time::{Duration, Instant};

use edom_protocol::{Effect, Value, WireError};

use crate::command::{Command, Invocation};
use crate::editor::Editor;
use crate::here;
use crate::minibuffer::BAD_INPUT;

/// The event the timers' functions are subscribed to.
pub const TIMER_EVENT: &str = "timer-event-handler";

/// At most this many timers at once (SEC-0094): one more is refused.
pub const MAX_TIMERS: usize = 1000;

/// At most this many of them for one principal other than the owner (spec/security/
/// principals.md#R37): one package cannot take the timers of the owner's code.
pub const MAX_TIMERS_PER_PRINCIPAL: usize = 100;

/// A timer that repeats does so at most this often (SEC-0094): a shorter repeat is this.
pub const MIN_REPEAT: Duration = Duration::from_millis(10);

/// The longest wait or repeat a timer takes, in seconds: about 31 years. More is refused
/// (spec/lisp/control-library.md#R118): a monotonic clock plus more than 2^63 seconds
/// overflows, and the editor's thread must not panic on what a package asks for.
pub const MAX_TIMER_SECONDS: u64 = 1_000_000_000;
const MAX_TIMER_DELAY: Duration = Duration::from_secs(MAX_TIMER_SECONDS);

/// One timer.
#[derive(Debug, Clone)]
struct Timer {
    /// The runtime's handler id of its function.
    handler: i64,
    /// When it is due next: for an idle timer, how long edom must have been idle.
    after: Duration,
    /// Run again this long after, or for an idle timer at each idle time; once without.
    repeat: Option<Duration>,
    idle: bool,
    /// When a plain timer is due.
    due: Instant,
    /// The input the idle timer last ran for, so that one idle time runs it once.
    ran_for: Option<Instant>,
    /// The principal of the request that started it: a guarded one runs only a function
    /// of its own (SEC-0094); it is the timer's principal when due
    /// (spec/security/principals.md#R76).
    starter: crate::principal::Principal,
}

#[derive(Debug, Default)]
pub(crate) struct Timers {
    timers: Vec<Timer>,
    /// When the last key came: the input clock idle timers read.
    pub(crate) last_input: Option<Instant>,
    /// The monotonic clock and the clock that counts sleep, read together once: how long
    /// the machine has slept since is the second's advance less the first's.
    clock_base: Option<(Instant, u64)>,
    /// The sleep accounted for so far ([`Editor::timers_account_sleep`]).
    slept: Duration,
}

/// Less than this between the two clocks is their drift, not a sleep.
const SLEEP_NOISE: Duration = Duration::from_secs(1);

/// How long the machine slept between `base` (the monotonic clock and the continuous one
/// read together) and `now`, `continuous` read at `now`: the continuous clock's advance
/// less the monotonic one's, which stops while the Mac sleeps.
fn slept_since(base: (Instant, u64), now: Instant, continuous: u64) -> Duration {
    let awake = now.saturating_duration_since(base.0);
    let total = Duration::from_nanos(continuous.saturating_sub(base.1));
    total.saturating_sub(awake)
}

fn seconds(v: Option<&Value>, what: &str) -> Result<Option<Duration>, WireError> {
    let too_long = || {
        WireError::new(
            BAD_INPUT,
            format!("{what}: a timer waits at most {MAX_TIMER_SECONDS} seconds"),
        )
    };
    match v {
        None => Ok(None),
        Some(v) if v.is_nil() => Ok(None),
        Some(Value::Int(n)) if *n >= 0 => match u64::try_from(*n) {
            Ok(n) if n <= MAX_TIMER_SECONDS => Ok(Some(Duration::from_secs(n))),
            _ => Err(too_long()),
        },
        Some(Value::Str(s)) => match s.parse::<f64>() {
            Ok(x) if x >= 0.0 && x.is_finite() && x > MAX_TIMER_SECONDS as f64 => Err(too_long()),
            Ok(x) if x >= 0.0 && x.is_finite() => Ok(Some(Duration::from_secs_f64(x))),
            _ => Err(WireError::new(
                BAD_INPUT,
                format!("{what}: {s:?} is no number of seconds"),
            )),
        },
        Some(other) => Err(WireError::new(
            BAD_INPUT,
            format!("{what}: {other:?} is no number of seconds"),
        )),
    }
}

impl Editor {
    /// Start timer `handler`: due `after` from now (or once edom has been idle that long),
    /// again each `repeat`. Starting a handler again restarts it.
    pub fn timer_start(
        &mut self,
        handler: i64,
        after: Duration,
        repeat: Option<Duration>,
        idle: bool,
    ) {
        let starter = self.principal().replayed();
        self.timer_start_for(handler, after, repeat, idle, starter);
    }

    /// [`Editor::timer_start`] for `starter`, the principal other than the owner that
    /// starts it.
    fn timer_start_for(
        &mut self,
        handler: i64,
        after: Duration,
        repeat: Option<Duration>,
        idle: bool,
        starter: crate::principal::Principal,
    ) {
        self.timers.timers.retain(|t| t.handler != handler);
        // Within what the clock holds, whoever calls (R118): nothing below adds unbounded.
        let after = after.min(MAX_TIMER_DELAY);
        let repeat = repeat.map(|r| r.min(MAX_TIMER_DELAY));
        // A repeat is at least MIN_REPEAT (SEC-0094). An idle timer that repeats runs once
        // each idle time; its wait is at least MIN_REPEAT too, so that a key typed every few
        // milliseconds does not run it each time.
        let repeat = repeat.map(|r| r.max(MIN_REPEAT));
        let after = if idle && repeat.is_some() {
            after.max(MIN_REPEAT)
        } else {
            after
        };
        let now = Instant::now();
        self.timers.timers.push(Timer {
            handler,
            after,
            repeat,
            idle,
            due: now + after,
            // An idle timer started while idle waits for the next idle time, as Emacs's.
            ran_for: if idle {
                self.timers.last_input.or(Some(now))
            } else {
                None
            },
            starter,
        });
    }

    /// Whether `starter` (`None`: the owner) may have handler `handler` run as a timer: its
    /// own function's, never another principal's (SEC-0094). A handler not subscribed yet
    /// is checked when it is due.
    pub(crate) fn handler_is_starters(&self, handler: i64, starter: Option<&str>) -> Option<bool> {
        let Some(starter) = starter else {
            return Some(true);
        };
        let hook = self
            .packages
            .hooks
            .lisp
            .iter()
            .find(|h| h.handler == handler)?;
        let owner = hook
            .package
            .as_deref()
            .and_then(|package| self.principal_of_package(package));
        Some(owner.as_deref() == Some(starter))
    }

    /// Cancel timer `handler`. Returns whether it was there.
    pub fn timer_cancel(&mut self, handler: i64) -> bool {
        let before = self.timers.timers.len();
        self.timers.timers.retain(|t| t.handler != handler);
        before != self.timers.timers.len()
    }

    /// Note a key: idle timers count from it.
    pub(crate) fn timers_note_input(&mut self) {
        self.timers.last_input = Some(Instant::now());
    }

    /// When the next timer is due, for the front end to wake then.
    pub fn next_timer_due(&self) -> Option<Instant> {
        let idle_from = self.timers.last_input;
        // A host's watches looked at for want of their events (remote-files R187).
        let remote = self.remote_next_due();
        self.timers
            .timers
            .iter()
            .filter_map(|t| match (t.idle, idle_from) {
                (false, _) => Some(t.due),
                (true, Some(from)) if t.ran_for != Some(from) => Some(from + t.after),
                (true, None) if t.ran_for.is_none() => Some(Instant::now() + t.after),
                (true, _) => None,
            })
            .chain(remote)
            .min()
    }

    /// Count the time the machine slept since the last look into the plain timers' due
    /// times, as Emacs's timers, kept in wall-clock time, count it: a timer due during the
    /// sleep runs once at wake (spec/lisp/control-library.md#R129). The clock that counts
    /// sleep never goes back, so a change of the wall clock moves nothing. Waking counts as
    /// input for the idle timers, so they do not all run at wake.
    pub(crate) fn timers_account_sleep(&mut self, now: Instant, continuous: Option<u64>) {
        let Some(continuous) = continuous else {
            return;
        };
        let base = *self.timers.clock_base.get_or_insert((now, continuous));
        let slept = slept_since(base, now, continuous);
        let new = slept.saturating_sub(self.timers.slept);
        if new < SLEEP_NOISE {
            return;
        }
        self.timers.slept = slept;
        for t in &mut self.timers.timers {
            if !t.idle {
                t.due = t.due.checked_sub(new).unwrap_or(now);
            }
        }
        self.timers.last_input = Some(now);
    }

    /// Queue a run of every timer due at `now`; returns how many. A plain timer that
    /// repeats is due again `repeat` after; one that does not is done.
    pub fn run_due_timers(&mut self, now: Instant) -> usize {
        self.timers_account_sleep(now, edom_terminal::continuous_clock_ns());
        // Before any key, idle since the first look: one idle time, not a new one at
        // every call (which would run an idle timer that repeats at every poll).
        let idle_from = *self.timers.last_input.get_or_insert(now);
        let mut due = Vec::new();
        let mut keep = Vec::new();
        for mut t in std::mem::take(&mut self.timers.timers) {
            let ready = if t.idle {
                t.ran_for != Some(idle_from) && now >= idle_from + t.after
            } else {
                now >= t.due
            };
            // Its function is gone: so is the timer.
            let subscribed = self
                .packages
                .hooks
                .lisp
                .iter()
                .find(|h| h.handler == t.handler)
                .map(|h| {
                    h.package
                        .as_deref()
                        .is_none_or(|source| self.disabled_lisp_package_of(source).is_none())
                });
            // A principal's timer runs only its own function.
            if self.handler_is_starters(t.handler, t.starter.guarded_str()) == Some(false) {
                continue;
            }
            match subscribed {
                None => continue,
                Some(false) => {
                    keep.push(t);
                    continue;
                }
                Some(true) => {}
            }
            if !ready {
                keep.push(t);
                continue;
            }
            due.push(t.handler);
            match (t.idle, t.repeat) {
                (true, Some(_)) => {
                    t.ran_for = Some(idle_from);
                    keep.push(t);
                }
                (false, Some(repeat)) => {
                    t.due = t.due.checked_add(repeat).unwrap_or(now).max(now);
                    keep.push(t);
                }
                (_, None) => {}
            }
        }
        self.timers.timers = keep;
        for handler in &due {
            self.queue_lisp_call(
                TIMER_EVENT.to_owned(),
                vec![*handler],
                vec![Value::Int(*handler)],
            );
        }
        due.len()
    }

    /// `reload-init`: the runtime's timers go with it.
    pub(crate) fn forget_lisp_timers(&mut self) {
        self.timers.timers.clear();
    }

    /// The timers, as `(HANDLER SECONDS REPEAT IDLE)`, for `list-timers`.
    pub fn timer_list(&self) -> Vec<(i64, Duration, Option<Duration>, bool)> {
        self.timers
            .timers
            .iter()
            .map(|t| (t.handler, t.after, t.repeat, t.idle))
            .collect()
    }
}

fn timer_start_command(ed: &mut Editor, inv: &Invocation) -> Result<(), WireError> {
    let usage = || {
        WireError::new(
            BAD_INPUT,
            "timer-start takes the runtime's HANDLER, SECONDS, REPEAT (seconds or ()) and IDLE",
        )
    };
    let Some(Value::Int(handler)) = inv.args.first() else {
        return Err(usage());
    };
    let after = seconds(inv.args.get(1), "timer-start")?.unwrap_or_default();
    let repeat = seconds(inv.args.get(2), "timer-start")?;
    let idle = matches!(inv.args.get(3), Some(Value::Bool(true)));
    // A principal other than the owner starts only its own functions as timers: the
    // owner's run as the owner (SEC-0094).
    let starter = ed.principal().replayed();
    if ed.handler_is_starters(*handler, starter.guarded_str()) == Some(false) {
        return Err(WireError::new(
            edom_protocol::error_kind::EFFECT_DENIED,
            format!(
                "{} may not start handler {handler} as a timer: it is not its own function",
                starter.guarded_str().unwrap_or_default()
            ),
        ));
    }
    let restarts = ed.timers.timers.iter().any(|t| t.handler == *handler);
    if let Some(principal) = starter.guarded_str() {
        let its = ed
            .timers
            .timers
            .iter()
            .filter(|t| t.starter.guarded_str() == Some(principal))
            .count();
        if !restarts && its >= MAX_TIMERS_PER_PRINCIPAL {
            return Err(WireError::new(
                edom_protocol::error_kind::EFFECT_DENIED,
                format!("{principal} has {MAX_TIMERS_PER_PRINCIPAL} timers"),
            ));
        }
    }
    if !restarts && ed.timers.timers.len() >= MAX_TIMERS {
        return Err(WireError::new(
            BAD_INPUT,
            format!("timer-start: there are {MAX_TIMERS} timers already"),
        ));
    }
    // The handler's subscription may still be on its way: a timer whose handler is not
    // there when it is due is dropped then.
    ed.timer_start_for(
        *handler,
        after,
        repeat.filter(|r| idle || !r.is_zero()),
        idle,
        starter,
    );
    Ok(())
}

pub(crate) fn install(ed: &mut Editor) {
    ed.define_command(
        Command::new(
            "timer-start",
            Effect::Local,
            "Start a timer of the Lisp's: what run-with-timer and run-with-idle-timer run. \
             Takes the handler the runtime subscribed to timer-event-handler, the seconds, \
             the seconds to repeat after (or ()) and whether it waits for edom to be idle.",
            here!(),
        )
        .run(timer_start_command),
    );
    ed.define_command(
        Command::new(
            "timer-cancel",
            Effect::Local,
            "Cancel a timer of the Lisp's (cancel-timer), by the runtime's handler.",
            here!(),
        )
        .run(|ed, inv| match inv.args.first() {
            Some(Value::Int(handler)) => {
                let starter = ed.principal().guarded_str().map(str::to_owned);
                if ed.handler_is_starters(*handler, starter.as_deref()) == Some(false) {
                    return Err(WireError::new(
                        edom_protocol::error_kind::EFFECT_DENIED,
                        format!("timer-cancel: handler {handler} is not its own function"),
                    ));
                }
                ed.timer_cancel(*handler);
                Ok(())
            }
            _ => Err(WireError::new(BAD_INPUT, "timer-cancel takes a handler")),
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: lisp/control-library#R129
    #[test]
    fn a_timer_counts_the_time_the_machine_slept() {
        let mut ed = Editor::new();
        let t0 = Instant::now();
        let hour = Duration::from_secs(3600);
        // The clocks read together at the start.
        ed.timers_account_sleep(t0, Some(1_000_000_000));
        ed.timer_start(1, hour, None, false);
        let due = ed.next_timer_due().unwrap();
        // A minute awake, then eight hours asleep: the monotonic clock moved a minute,
        // the continuous one eight hours and a minute.
        let minute = Duration::from_secs(60);
        let woke = t0 + minute;
        let continuous = 1_000_000_000 + (8 * hour + minute).as_nanos() as u64;
        ed.timers_account_sleep(woke, Some(continuous));
        let after = ed.next_timer_due().unwrap();
        assert!(
            after <= woke,
            "due at wake: {:?} after waking",
            after.saturating_duration_since(woke)
        );
        assert!(after < due);
        // The same sleep is not counted twice.
        ed.timers_account_sleep(woke, Some(continuous));
        assert_eq!(ed.next_timer_due(), Some(after));
        // Waking counts as input for idle timers.
        assert_eq!(ed.timers.last_input, Some(woke));
        assert_eq!(
            slept_since((t0, 0), t0 + minute, minute.as_nanos() as u64),
            Duration::ZERO
        );
    }

    #[test]
    fn seconds_are_integers_or_numbers_as_text() {
        assert_eq!(seconds(None, "t").unwrap(), None);
        assert_eq!(
            seconds(Some(&Value::Int(2)), "t").unwrap(),
            Some(Duration::from_secs(2))
        );
        assert_eq!(
            seconds(Some(&Value::Str("0.5".into())), "t").unwrap(),
            Some(Duration::from_millis(500))
        );
        assert!(seconds(Some(&Value::Str("x".into())), "t").is_err());
        assert!(seconds(Some(&Value::Int(-1)), "t").is_err());
    }

    #[test]
    // spec: security/principals#R31
    // spec: lisp/control-library#R109
    fn a_repeat_is_at_least_the_minimum_and_timers_are_capped() {
        let mut ed = Editor::new();
        ed.timer_start(1, Duration::ZERO, Some(Duration::from_nanos(1)), false);
        assert_eq!(ed.timer_list()[0].2, Some(MIN_REPEAT));
        // An idle timer too: its repeat, and its wait when it repeats (SEC-0094,
        // spec/security/principals.md D5).
        ed.timer_start(7, Duration::ZERO, Some(Duration::ZERO), true);
        let idle = ed.timer_list().into_iter().find(|t| t.0 == 7).unwrap();
        assert_eq!((idle.1, idle.2), (MIN_REPEAT, Some(MIN_REPEAT)));
        ed.timer_cancel(7);
        for handler in 2..=MAX_TIMERS as i64 {
            ed.timer_start(handler, Duration::from_secs(60), None, false);
        }
        assert_eq!(ed.timer_list().len(), MAX_TIMERS);
        let refused = ed.run_command_with_args(
            "timer-start",
            None,
            vec![Value::Int(MAX_TIMERS as i64 + 1), Value::Int(60)],
        );
        assert!(
            matches!(refused, crate::KeyOutcome::Failed { .. }),
            "{refused:?}"
        );
        // Restarting one that is there is not one more.
        let again =
            ed.run_command_with_args("timer-start", None, vec![Value::Int(1), Value::Int(60)]);
        assert!(matches!(again, crate::KeyOutcome::Ran { .. }), "{again:?}");
    }
}
