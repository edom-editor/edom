//! The process's messages to standard error, for every crate linked into the app
//! (spec/shell/app#R90, R108, R109).
//!
//! `eprintln!` panics when standard error is broken (a closed terminal, a pipe whose reader
//! has gone) and blocks when it is a full pipe nobody reads (`edom 2>&1 | less` left at a
//! prompt). A message here is put on a queue of at most [`QUEUE_LINES`] lines, the oldest
//! dropped first and counted, and one thread of its own writes the queue out, ignoring
//! every error. Nothing that says a message waits for standard error or can panic for it.

use std::collections::VecDeque;
use std::io::Write as _;
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// The most lines waiting to be written; past it the oldest go (R109).
pub const QUEUE_LINES: usize = 1_000;

/// The longest line kept, in bytes: a longer one is cut at a character boundary.
pub const LINE_BYTES: usize = 16 * 1024;

#[derive(Default)]
struct Queue {
    lines: VecDeque<String>,
    /// Lines dropped since the writer last said so.
    dropped: u64,
    /// A line taken by the writer and not yet written.
    writing: bool,
}

struct Log {
    queue: Mutex<Queue>,
    /// Signalled when a line is queued, and when the queue has been written out.
    changed: Condvar,
}

static LOG: OnceLock<Log> = OnceLock::new();

/// Where the writer writes: standard error, or a test's sink.
type Sink = Box<dyn FnMut(&str) + Send>;
static SINK: Mutex<Option<Sink>> = Mutex::new(None);

fn log() -> &'static Log {
    LOG.get_or_init(|| {
        let log = Log {
            queue: Mutex::new(Queue::default()),
            changed: Condvar::new(),
        };
        // A thread that cannot be started leaves the lines queued (and dropped once
        // there are too many): a message is never worth a panic.
        let _ = std::thread::Builder::new()
            .name("edom-log".to_owned())
            .spawn(writer);
        log
    })
}

fn lock(log: &Log) -> std::sync::MutexGuard<'_, Queue> {
    log.queue
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn writer() {
    // The thread is started while LOG is being set: wait for that to finish.
    let log = loop {
        if let Some(log) = LOG.get() {
            break log;
        }
        std::thread::sleep(Duration::from_millis(1));
    };
    loop {
        let (line, dropped) = {
            let mut queue = lock(log);
            queue.writing = false;
            log.changed.notify_all();
            while queue.lines.is_empty() && queue.dropped == 0 {
                queue = log
                    .changed
                    .wait(queue)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
            queue.writing = true;
            (queue.lines.pop_front(), std::mem::take(&mut queue.dropped))
        };
        if dropped > 0 {
            write_out(&format!(
                "edom: {dropped} message(s) dropped: standard error was not being read"
            ));
        }
        if let Some(line) = line {
            write_out(&line);
        }
    }
}

fn write_out(line: &str) {
    let mut sink = SINK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match sink.as_mut() {
        Some(sink) => sink(line),
        None => {
            let mut err = std::io::stderr().lock();
            let _ = err.write_all(line.as_bytes());
            let _ = err.write_all(b"\n");
            let _ = err.flush();
        }
    }
}

/// Queue `line` to be said on standard error. Never blocks on standard error and never
/// panics; when [`QUEUE_LINES`] are waiting the oldest is dropped (spec/shell/app#R109).
pub fn line(line: impl Into<String>) {
    let mut line: String = line.into();
    if line.len() > LINE_BYTES {
        let mut end = LINE_BYTES;
        while !line.is_char_boundary(end) {
            end -= 1;
        }
        line.truncate(end);
    }
    let log = log();
    let mut queue = lock(log);
    if queue.lines.len() >= QUEUE_LINES {
        queue.lines.pop_front();
        queue.dropped += 1;
    }
    queue.lines.push_back(line);
    drop(queue);
    log.changed.notify_all();
}

/// Wait at most `limit` for the queued lines to be written: before the process exits, so
/// that its last messages are said. Whether the queue was written out.
pub fn flush(limit: Duration) -> bool {
    let Some(log) = LOG.get() else {
        return true;
    };
    let until = Instant::now() + limit;
    let mut queue = lock(log);
    loop {
        if queue.lines.is_empty() && queue.dropped == 0 && !queue.writing {
            return true;
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return false;
        }
        queue = log
            .changed
            .wait_timeout(queue, left)
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .0;
    }
}

/// Send the writer's lines to `sink` instead of standard error, or back with `None`: for
/// tests, which see what was said and can make the sink stall.
pub fn set_sink(sink: Option<Sink>) {
    *SINK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = sink;
}

/// Where every [`lost`] line is also kept: the shell's log, set once at start.
static LOST_RECORD: OnceLock<fn(&str)> = OnceLock::new();

/// Keep every [`lost`] line in `record` too (the shell's log, which outlives standard
/// error for an app started from the Dock): set once; a second call changes nothing.
pub fn set_lost_record(record: fn(&str)) {
    let _ = LOST_RECORD.set(record);
}

/// The most failures waiting to be shown in edom ([`lost`]); past it the newest go.
pub const LOST_WAITING: usize = 32;

/// Failures that lose or stop keeping the owner's state: the kinds said this run, and the
/// messages not yet shown in edom.
struct Lost {
    said: Vec<&'static str>,
    waiting: Vec<String>,
}

static LOST: Mutex<Lost> = Mutex::new(Lost {
    said: Vec::new(),
    waiting: Vec::new(),
});

fn lost_lock() -> std::sync::MutexGuard<'static, Lost> {
    LOST.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A failure that loses or stops keeping the owner's state (the session or an undo history
/// not written, a run without the one-edom lock, ...): `line` is said on standard error,
/// and `shown`, the first time this run of its `kind`, waits to be shown in edom's echo area
/// and `*Messages*` ([`take_lost`]), since an app started from the Finder has no standard
/// error (spec/shell/app#R115). From any thread; never blocks for long and never panics.
pub fn lost(kind: &'static str, line: impl Into<String>, shown: impl Into<String>) {
    let line = line.into();
    // The record the front end keeps (the shell's log), whichever crate said it
    // (spec/shell/app.md#R120, D44).
    if let Some(record) = LOST_RECORD.get() {
        record(&line);
    }
    self::line(line);
    let mut lost = lost_lock();
    if lost.said.contains(&kind) {
        return;
    }
    lost.said.push(kind);
    if lost.waiting.len() < LOST_WAITING {
        lost.waiting.push(shown.into());
    }
}

/// The failures waiting to be shown in edom ([`lost`]), oldest first, taken.
pub fn take_lost() -> Vec<String> {
    std::mem::take(&mut lost_lock().waiting)
}

/// Say a message on standard error as `eprintln!` would, through [`line`]: never blocking
/// and never panicking (spec/shell/app#R108).
#[macro_export]
macro_rules! say {
    ($($arg:tt)*) => {
        $crate::log::line(::std::format!($($arg)*))
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    /// Every lost-state failure reaches the record the front end keeps (the shell's log),
    /// whichever crate said it (spec/shell/app.md D44).
    // spec: shell/app#R120
    #[test]
    fn a_lost_state_failure_reaches_the_kept_record() {
        static KEPT: Mutex<Vec<String>> = Mutex::new(Vec::new());
        fn keep(line: &str) {
            KEPT.lock().unwrap().push(line.to_owned());
        }
        set_lost_record(keep);
        lost(
            "test-kind-record",
            "edom: the undo history was not written",
            "Undo lost",
        );
        lost("test-kind-record", "edom: and again", "Undo lost");
        let kept = KEPT.lock().unwrap().clone();
        assert!(
            kept.contains(&"edom: the undo history was not written".to_owned()),
            "{kept:?}"
        );
        assert!(kept.contains(&"edom: and again".to_owned()), "{kept:?}");
    }

    // spec: shell/app#R115
    #[test]
    fn a_lost_state_failure_waits_to_be_shown_once_per_kind() {
        lost("test-kind-a", "edom: a failed", "A failed");
        lost("test-kind-a", "edom: a failed again", "A failed again");
        lost("test-kind-b", "edom: b failed", "B failed");
        let shown = take_lost();
        assert!(shown.contains(&"A failed".to_owned()), "{shown:?}");
        assert!(shown.contains(&"B failed".to_owned()), "{shown:?}");
        assert!(!shown.iter().any(|m| m == "A failed again"), "{shown:?}");
        // Taken: not shown twice; said again, not shown again.
        lost("test-kind-b", "edom: b failed", "B failed");
        assert!(!take_lost().contains(&"B failed".to_owned()));
        // At most LOST_WAITING wait.
        const KINDS: [&str; 40] = [
            "k0", "k1", "k2", "k3", "k4", "k5", "k6", "k7", "k8", "k9", "k10", "k11", "k12", "k13",
            "k14", "k15", "k16", "k17", "k18", "k19", "k20", "k21", "k22", "k23", "k24", "k25",
            "k26", "k27", "k28", "k29", "k30", "k31", "k32", "k33", "k34", "k35", "k36", "k37",
            "k38", "k39",
        ];
        for kind in KINDS {
            lost(kind, kind, kind);
        }
        assert!(take_lost().len() <= LOST_WAITING);
    }

    // spec: shell/app#R108, shell/app#R109
    #[test]
    fn a_stalled_standard_error_never_holds_up_who_says_a_message() {
        // A sink that never returns until told: standard error as a full pipe.
        let (release, stalled) = mpsc::channel::<()>();
        let (seen_tx, seen) = mpsc::channel::<String>();
        let stalled = Mutex::new(stalled);
        set_sink(Some(Box::new(move |line: &str| {
            let _ = seen_tx.send(line.to_owned());
            let _ = stalled.lock().unwrap().recv();
        })));
        line("first");
        assert_eq!(seen.recv_timeout(Duration::from_secs(5)).unwrap(), "first");
        // The writer is stuck on "first": each of these returns at once all the same.
        let start = Instant::now();
        for n in 0..(QUEUE_LINES + 500) {
            crate::say!("line {n}");
        }
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "{:?}",
            start.elapsed()
        );
        {
            let queue = lock(log());
            assert_eq!(queue.lines.len(), QUEUE_LINES);
            assert_eq!(queue.dropped, 500);
            assert_eq!(queue.lines.front().map(String::as_str), Some("line 500"));
        }
        // Unstuck, it says what was dropped and goes on with the newest.
        drop(release);
        let dropped = seen.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(dropped.contains("500 message(s) dropped"), "{dropped}");
        assert_eq!(
            seen.recv_timeout(Duration::from_secs(5)).unwrap(),
            "line 500"
        );
        assert!(flush(Duration::from_secs(10)));
        set_sink(None);
    }
}
