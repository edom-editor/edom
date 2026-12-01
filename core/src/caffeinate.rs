//! Keeping the Mac awake: `/usr/bin/caffeinate` as a child of edom, so that it needs no
//! terminal of its own (decision 0038).
//!
//! - **`caffeinate`** asks "Keep the Mac awake for: " (`30m`, `1h`, `2h`, `4h`, `8h`,
//!   `until stopped`, or a time typed: `90m`, `1h30m`, `45s`, a bare number of minutes,
//!   `17:30` or `until 17:30` for a clock time today or tomorrow), or takes the time as its
//!   argument. It runs `/usr/bin/caffeinate -d -i -w <edom's pid>` with `-t <seconds>` for a
//!   time, through the process choke point as the principal `caffeinate`, which may run
//!   that one path and nothing else ([`crate::grants`]). With a prefix argument the display
//!   may sleep: `-i` without `-d`. Run again while one runs, it replaces it and says so.
//! - **`caffeinate-stop`** kills it; **`caffeinate-status`** says what runs and the time
//!   left, and with a prefix argument (a click on the mode line's part) offers to stop it.
//! - The mode lines show `awake 1:23` while it runs ([`Editor::caffeinated`]); the engine
//!   writes the time left from its clock, once a minute. When the child ends, by itself
//!   after `-t` or killed, the part goes and the echo area says "The Mac may sleep again".
//! - It does not outlive edom: the editor's drop kills it, and `-w` makes caffeinate end
//!   by itself when edom's process ends in any other way.
//!
//! A thread waits for the child; the editor's thread only reads what it found
//! ([`Editor::caffeinate_poll`], from `poll_background`).

use std::io::Read;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use edom_protocol::{Effect, Value, WireError};

use crate::command::Command;
use crate::editor::Editor;
use crate::here;
use crate::minibuffer::{AfterPrompt, Candidate, Prompt, BAD_INPUT};
use crate::process::{Principal, ProcessCommand, ProcessHandle};
use crate::LocalTime;

/// The program, by its absolute path: the one the principal `caffeinate` may run.
pub const CAFFEINATE_PROGRAM: &str = "/usr/bin/caffeinate";

/// What the prompt offers, in order.
const OFFERED: [&str; 6] = ["30m", "1h", "2h", "4h", "8h", "until stopped"];

const PROMPT: &str = "Keep the Mac awake for: ";

const FORMS: &str = "30m, 1h30m, 45s, a number of minutes, 17:30, until 17:30 or until stopped";

/// How long to keep the Mac awake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AwakeFor {
    /// This many seconds (`-t`).
    Seconds(u64),
    /// Until `caffeinate-stop` or edom quits (no `-t`).
    UntilStopped,
}

/// What runs now, for the mode lines and `caffeinate-status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Caffeinated {
    /// When its `-t` runs out; `None` until stopped.
    pub until: Option<Instant>,
    /// The display may sleep (`-i` only).
    pub display_may_sleep: bool,
}

/// Read a time as the prompt takes it. `now_of_day` is the local time of day in seconds,
/// for a clock time (`17:30`, `until 17:30`): that time today, or tomorrow if it has
/// passed. `None` when the local time is not known, and then a clock time is refused.
pub fn parse_awake_for(text: &str, now_of_day: Option<u32>) -> Result<AwakeFor, String> {
    let text = text.trim().to_ascii_lowercase();
    if text.is_empty() {
        return Err(format!("Give a time: {FORMS}"));
    }
    if text == "until stopped" {
        return Ok(AwakeFor::UntilStopped);
    }
    let (until, rest) = match text.strip_prefix("until") {
        Some(rest) => (true, rest.trim_start()),
        None => (false, text.as_str()),
    };
    if until || rest.contains(':') {
        let Some(of_day) = clock_time(rest) else {
            return Err(format!("Not a clock time: {rest} (give one such as 17:30)"));
        };
        let Some(now) = now_of_day else {
            return Err("The local time is not known: give a duration such as 1h30m".into());
        };
        let mut left = i64::from(of_day) - i64::from(now);
        if left <= 0 {
            left += 24 * 3600;
        }
        return Ok(AwakeFor::Seconds(left as u64));
    }
    let seconds = if rest.bytes().all(|b| b.is_ascii_digit()) {
        rest.parse::<u64>()
            .ok()
            .and_then(|minutes| minutes.checked_mul(60))
    } else {
        duration(rest)
    };
    match seconds {
        Some(0) => Err("Give a time longer than nothing".into()),
        Some(seconds) => Ok(AwakeFor::Seconds(seconds)),
        None => Err(format!("Not a time: {text} (give {FORMS})")),
    }
}

/// `H:MM` or `HH:MM` as seconds after midnight.
fn clock_time(text: &str) -> Option<u32> {
    let (hours, minutes) = text.split_once(':')?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(hours) || hours.len() > 2 || !digits(minutes) || minutes.len() != 2 {
        return None;
    }
    let (hours, minutes): (u32, u32) = (hours.parse().ok()?, minutes.parse().ok()?);
    (hours < 24 && minutes < 60).then_some(hours * 3600 + minutes * 60)
}

/// Hours, minutes and seconds (`1h30m`, `90m`, `45s`, `1h 30m`), each at most once and in
/// that order, as seconds.
fn duration(text: &str) -> Option<u64> {
    let mut total: u64 = 0;
    let mut last_unit = 0;
    let mut rest = text.trim();
    if rest.is_empty() {
        return None;
    }
    while !rest.is_empty() {
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 {
            return None;
        }
        let number: u64 = rest[..digits].parse().ok()?;
        let (unit, scale) = match rest[digits..].chars().next()? {
            'h' => (3, 3600),
            'm' => (2, 60),
            's' => (1, 1),
            _ => return None,
        };
        if last_unit != 0 && unit >= last_unit {
            return None;
        }
        last_unit = unit;
        total = total.checked_add(number.checked_mul(scale)?)?;
        rest = rest[digits + 1..].trim_start();
    }
    Some(total)
}

/// The time left as the mode line and the messages write it: hours and minutes, rounded
/// up to the minute (`1:23`, `0:05`).
pub fn awake_left_text(left: Duration) -> String {
    let minutes = minutes_up(left);
    format!("{}:{:02}", minutes / 60, minutes % 60)
}

/// When [`awake_left_text`] of the time left until `until` next changes, after `now`.
pub fn awake_next_change(until: Instant, now: Instant) -> Option<Instant> {
    let left = until.checked_duration_since(now).filter(|d| !d.is_zero())?;
    let minutes = minutes_up(left);
    Some(until - Duration::from_secs((minutes - 1) * 60))
}

/// Whole minutes, rounded up.
fn minutes_up(left: Duration) -> u64 {
    let secs = left.as_secs() + u64::from(left.subsec_nanos() > 0);
    secs.div_ceil(60)
}

/// The running child.
struct Running {
    handle: Arc<dyn ProcessHandle>,
    serial: u64,
    until: Option<Instant>,
    /// When `-t` runs out, in seconds since the epoch (the editor's clock).
    ends_at: Option<u64>,
    display_may_sleep: bool,
}

/// How the child ended, from the thread that waits for it.
struct Ended {
    serial: u64,
    code: Option<i32>,
    stderr: String,
}

pub(crate) struct CaffeinateState {
    running: Option<Running>,
    inbox: Arc<Mutex<Vec<Ended>>>,
    next: u64,
    /// The local time of a moment in seconds since the epoch.
    local: fn(i64) -> Option<LocalTime>,
}

impl Default for CaffeinateState {
    fn default() -> CaffeinateState {
        CaffeinateState {
            running: None,
            inbox: Arc::default(),
            next: 0,
            local: edom_terminal::local_time,
        }
    }
}

impl Drop for CaffeinateState {
    /// edom quits (or this editor goes): the Mac may sleep again.
    fn drop(&mut self) {
        if let Some(running) = self.running.take() {
            running.handle.kill();
        }
    }
}

impl Editor {
    /// What caffeinate keeps awake now, if it runs.
    pub fn caffeinated(&self) -> Option<Caffeinated> {
        self.caffeinate.running.as_ref().map(|running| Caffeinated {
            until: running.until,
            display_may_sleep: running.display_may_sleep,
        })
    }

    /// Read local times with `local` from now on instead of the C library's (for tests).
    pub fn set_caffeinate_local_time(&mut self, local: fn(i64) -> Option<LocalTime>) {
        self.caffeinate.local = local;
    }

    /// The local time of day now, in seconds.
    fn local_time_of_day(&self) -> Option<u32> {
        let now = self.now();
        let local = (self.caffeinate.local)(i64::try_from(now).ok()?)?;
        Some(u32::from(local.hour) * 3600 + u32::from(local.minute) * 60 + (now % 60) as u32)
    }

    /// `HH:MM` at `secs` since the epoch, in the local time zone.
    fn local_clock(&self, secs: u64) -> Option<String> {
        let local = (self.caffeinate.local)(i64::try_from(secs).ok()?)?;
        Some(format!("{:02}:{:02}", local.hour, local.minute))
    }

    /// The command line for `awake`.
    fn caffeinate_command(awake: AwakeFor, display_may_sleep: bool) -> ProcessCommand {
        let mut command = ProcessCommand::new(CAFFEINATE_PROGRAM);
        if !display_may_sleep {
            command = command.arg("-d");
        }
        command = command
            .arg("-i")
            .arg("-w")
            .arg(std::process::id().to_string());
        if let AwakeFor::Seconds(secs) = awake {
            command = command.arg("-t").arg(secs.to_string());
        }
        // It reads nothing of a project.
        command.dir("/")
    }

    /// Keep the Mac awake for `awake`, replacing what runs.
    pub fn caffeinate_start(
        &mut self,
        awake: AwakeFor,
        display_may_sleep: bool,
    ) -> Result<(), WireError> {
        let command = Editor::caffeinate_command(awake, display_may_sleep);
        // No project's environment: it would only make the start wait for direnv.
        let child = self
            .broker
            .processes()
            .bare()
            .spawn_as(&command, &Principal::Core(crate::grants::CAFFEINATE))
            .map_err(|e| WireError::new("process-failed", format!("caffeinate: {}", e.message)))?;
        let replaced = match self.caffeinate.running.take() {
            Some(old) => {
                old.handle.kill();
                true
            }
            None => false,
        };
        self.caffeinate.next += 1;
        let serial = self.caffeinate.next;
        let inbox = self.caffeinate.inbox.clone();
        let waker = self.broker.waker();
        let handle = child.handle.clone();
        let mut output = child.output;
        let _ = std::thread::Builder::new()
            .name("edom-caffeinate".to_owned())
            .stack_size(64 * 1024)
            .spawn(move || {
                // It prints nothing; the end of its output is its end.
                let mut chunk = [0u8; 256];
                while let Ok(1..) = output.read(&mut chunk) {}
                let exit = handle.wait();
                inbox
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(Ended {
                        serial,
                        code: exit.code,
                        stderr: exit.stderr,
                    });
                if let Some(waker) = waker {
                    waker();
                }
            });
        let (until, ends_at) = match awake {
            AwakeFor::Seconds(secs) => (
                Instant::now().checked_add(Duration::from_secs(secs)),
                self.now().checked_add(secs),
            ),
            AwakeFor::UntilStopped => (None, None),
        };
        self.caffeinate.running = Some(Running {
            handle: child.handle,
            serial,
            until,
            ends_at,
            display_may_sleep,
        });
        let what = match (awake, ends_at.and_then(|at| self.local_clock(at))) {
            (AwakeFor::UntilStopped, _) => "until stopped".to_owned(),
            (AwakeFor::Seconds(secs), clock) => {
                let left = awake_left_text(Duration::from_secs(secs));
                match clock {
                    Some(clock) => format!("for {left}, until {clock}"),
                    None => format!("for {left}"),
                }
            }
        };
        let display = if display_may_sleep {
            "; the display may sleep"
        } else {
            ""
        };
        let replaced = if replaced {
            "Replaced the running caffeinate. "
        } else {
            ""
        };
        self.set_message(format!(
            "{replaced}Keeping the Mac awake {what}{display} (caffeinate-stop)"
        ));
        Ok(())
    }

    /// Stop keeping the Mac awake. Returns whether caffeinate ran.
    pub fn caffeinate_stop(&mut self) -> bool {
        let Some(running) = self.caffeinate.running.take() else {
            return false;
        };
        running.handle.kill();
        true
    }

    /// What `caffeinate-status` says.
    fn caffeinate_status_text(&self) -> Option<String> {
        let running = self.caffeinate.running.as_ref()?;
        let display = if running.display_may_sleep {
            " (the display may sleep)"
        } else {
            ""
        };
        Some(match running.until {
            None => format!("The Mac is kept awake until stopped{display}"),
            Some(until) => {
                let left = awake_left_text(until.saturating_duration_since(Instant::now()));
                let clock = running
                    .ends_at
                    .and_then(|at| self.local_clock(at))
                    .map(|clock| format!(", until {clock}"))
                    .unwrap_or_default();
                format!("The Mac is kept awake {left} more{clock}{display}")
            }
        })
    }

    /// Say how the child ended. From `poll_background`.
    pub(crate) fn caffeinate_poll(&mut self) -> bool {
        let ended = std::mem::take(
            &mut *self
                .caffeinate
                .inbox
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        let mut changed = false;
        for ended in ended {
            // One replaced or stopped has been said already.
            let current = self
                .caffeinate
                .running
                .as_ref()
                .is_some_and(|running| running.serial == ended.serial);
            if !current {
                continue;
            }
            self.caffeinate.running = None;
            changed = true;
            match ended.code {
                Some(code) if code != 0 => {
                    let why = ended.stderr.lines().next().unwrap_or("").trim().to_owned();
                    let why = match why.is_empty() {
                        true => String::new(),
                        false => format!(": {why}"),
                    };
                    self.set_message(format!(
                        "caffeinate failed (exit {code}{why}). The Mac may sleep again"
                    ));
                }
                _ => self.set_message("The Mac may sleep again"),
            }
        }
        changed
    }
}

/// The time an invocation was given: a string as the prompt takes it, or a number of
/// minutes. `None` when it was given none.
fn awake_arg(ed: &Editor, args: &[Value]) -> Result<Option<AwakeFor>, WireError> {
    let bad = |message: String| WireError::new(BAD_INPUT, message);
    match args.first() {
        None => Ok(None),
        Some(Value::Str(text)) => parse_awake_for(text, ed.local_time_of_day())
            .map(Some)
            .map_err(bad),
        Some(Value::Int(minutes)) => match u64::try_from(*minutes) {
            Ok(minutes @ 1..) => minutes
                .checked_mul(60)
                .map(|secs| Some(AwakeFor::Seconds(secs)))
                .ok_or_else(|| bad(format!("Too long: {minutes} minutes"))),
            _ => Err(bad(format!(
                "Give a time longer than nothing, not {minutes}"
            ))),
        },
        Some(other) => Err(bad(format!(
            "caffeinate takes a time such as \"1h30m\" or a number of minutes, not {other:?}"
        ))),
    }
}

pub(crate) fn install(ed: &mut Editor) {
    ed.define_command(
        Command::new(
            "caffeinate",
            Effect::External,
            "Keep the Mac awake for a time read in the minibuffer, or given as the argument: \
             30m, 1h30m, 45s, a number of minutes, 17:30 or until 17:30 (that time today or \
             tomorrow), or until stopped. Runs /usr/bin/caffeinate -d -i; with a prefix \
             argument the display may sleep (-i only). Replaces one already running. \
             caffeinate-stop stops it; edom quitting does too.",
            here!(),
        )
        .run(|ed, inv| {
            let display_may_sleep = inv.prefix_arg.is_some();
            if let Some(awake) = awake_arg(ed, &inv.args)? {
                return ed.caffeinate_start(awake, display_may_sleep);
            }
            let prompt = Prompt::call(PROMPT, move |ed, answer| {
                let awake = parse_awake_for(answer, ed.local_time_of_day())
                    .map_err(|message| WireError::new(BAD_INPUT, message))?;
                ed.caffeinate_start(awake, display_may_sleep)?;
                Ok(AfterPrompt::Done)
            })
            .keep_order()
            .completion(TypedTime(OFFERED))
            .history("caffeinate");
            ed.prompt(prompt)
        }),
    );
    ed.define_command(
        Command::new(
            "caffeinate-stop",
            Effect::External,
            "Stop keeping the Mac awake: end the caffeinate that the caffeinate command started.",
            here!(),
        )
        .run(|ed, _| {
            if ed.caffeinate_stop() {
                ed.set_message("The Mac may sleep again");
            } else {
                ed.set_message("caffeinate is not running");
            }
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "caffeinate-status",
            Effect::Local,
            "Say whether caffeinate keeps the Mac awake and for how much longer. With a prefix \
             argument (a click on the mode line's awake part) also ask whether to stop it.",
            here!(),
        )
        .run(|ed, inv| {
            let Some(text) = ed.caffeinate_status_text() else {
                ed.set_message("caffeinate is not running: the Mac may sleep");
                return Ok(());
            };
            if inv.prefix_arg.is_none() {
                ed.set_message(format!("{text} (caffeinate-stop)"));
                return Ok(());
            }
            ed.confirm(&format!("{text}. Stop it?"), |ed| {
                if ed.caffeinate_stop() {
                    ed.set_message("The Mac may sleep again");
                }
                Ok(AfterPrompt::Done)
            })
        }),
    );
}

/// The prompt's completion: the offered times while what is typed is not yet a time of its
/// own, and none once it is (`90m`, `4`, `17:30`), so that `RET` takes what was typed and
/// not a candidate it happens to match (`4` would match `4h`).
struct TypedTime([&'static str; 6]);

impl crate::minibuffer::CompletionSource for TypedTime {
    fn base_len(&self, input: &str) -> usize {
        // Any time of day will do to tell whether it reads.
        match parse_awake_for(input, Some(0)) {
            Ok(_) if !self.0.contains(&input.trim()) => input.len(),
            _ => 0,
        }
    }

    fn candidates(&self, _editor: &Editor, base: &str) -> Vec<Candidate> {
        match base.is_empty() {
            true => self.0.iter().map(|text| Candidate::new(*text)).collect(),
            false => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(text: &str) -> Result<AwakeFor, String> {
        parse_awake_for(text, Some(10 * 3600))
    }

    #[test]
    fn durations_read_in_every_form() {
        assert_eq!(secs("90m"), Ok(AwakeFor::Seconds(5400)));
        assert_eq!(secs("1h30m"), Ok(AwakeFor::Seconds(5400)));
        assert_eq!(secs("1h 30m"), Ok(AwakeFor::Seconds(5400)));
        assert_eq!(secs("2h"), Ok(AwakeFor::Seconds(7200)));
        assert_eq!(secs("45s"), Ok(AwakeFor::Seconds(45)));
        assert_eq!(secs("1m30s"), Ok(AwakeFor::Seconds(90)));
        assert_eq!(secs(" 2H "), Ok(AwakeFor::Seconds(7200)));
        assert_eq!(
            secs("30"),
            Ok(AwakeFor::Seconds(1800)),
            "a bare number is minutes"
        );
        assert_eq!(secs("until stopped"), Ok(AwakeFor::UntilStopped));
    }

    #[test]
    fn a_clock_time_is_today_or_tomorrow() {
        // It is 10:00.
        assert_eq!(secs("until 17:30"), Ok(AwakeFor::Seconds(7 * 3600 + 1800)));
        assert_eq!(secs("17:30"), Ok(AwakeFor::Seconds(7 * 3600 + 1800)));
        assert_eq!(secs("until 9:30"), Ok(AwakeFor::Seconds(23 * 3600 + 1800)));
        assert_eq!(
            secs("10:00"),
            Ok(AwakeFor::Seconds(24 * 3600)),
            "now is tomorrow"
        );
        assert_eq!(secs("0:00"), Ok(AwakeFor::Seconds(14 * 3600)));
        assert!(parse_awake_for("17:30", None).is_err(), "no local time");
    }

    #[test]
    fn what_is_not_a_time_is_refused() {
        for bad in [
            "",
            "   ",
            "0",
            "0m",
            "1h1h",
            "30m1h",
            "1x",
            "h",
            "1.5h",
            "-5",
            "until",
            "until 5",
            "until later",
            "24:00",
            "17:60",
            "17:5",
            "1:2:3",
            "forever",
            "99999999999999999999",
        ] {
            assert!(secs(bad).is_err(), "{bad:?} was taken");
        }
    }

    #[test]
    fn the_time_left_is_rounded_up_to_the_minute() {
        assert_eq!(awake_left_text(Duration::from_secs(5400)), "1:30");
        assert_eq!(awake_left_text(Duration::from_secs(5399)), "1:30");
        assert_eq!(awake_left_text(Duration::from_secs(45)), "0:01");
        assert_eq!(awake_left_text(Duration::from_millis(60_500)), "0:02");
        assert_eq!(awake_left_text(Duration::ZERO), "0:00");
    }

    #[test]
    fn the_text_changes_once_a_minute() {
        let now = Instant::now();
        let until = now + Duration::from_secs(5400);
        // 1:30 until 89 minutes are left.
        assert_eq!(
            awake_next_change(until, now),
            Some(now + Duration::from_secs(60))
        );
        let later = now + Duration::from_secs(10);
        assert_eq!(
            awake_next_change(until, later),
            Some(now + Duration::from_secs(60))
        );
        assert_eq!(awake_next_change(until, until), None);
    }
}
