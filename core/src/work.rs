//! Keeping count of work that grows with the size of the content, per thread, and moving
//! such work off the thread that asked for it.
//!
//! Invariant 5 says input never blocks, so the editor's thread must not do work proportional
//! to a page: building its nodes, projecting it, walking all of it. Timing tests for that
//! are fragile on a loaded machine. Counting is not: every such piece of work adds to a
//! counter of the thread it runs on, and a test reads the counters of its own thread
//! ([`take_work`]) around the step it is about. Work done on a fetch thread counts there and
//! not for the editor.

use std::cell::Cell;
use std::sync::mpsc::{channel, Sender};
use std::sync::OnceLock;

/// What the calling thread has done since the counters were last taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Work {
    /// Nodes made (allocated and filled in), in a tree or in a [`crate::Fragment`].
    pub nodes_built: u64,
    /// Nodes visited to build a text projection ([`crate::Projection`]).
    pub nodes_projected: u64,
    /// Nodes listed by walks over subtrees ([`crate::Tree::descendants`]).
    pub nodes_walked: u64,
    /// Characters looked at by searches.
    pub chars_searched: u64,
    /// Nodes handed to another thread to be freed.
    pub nodes_dropped_elsewhere: u64,
    /// Completion candidates matched against an input.
    pub candidates_matched: u64,
    /// Directory entries listed ([`crate::fs::FileAccess::list`]).
    pub dir_entries_listed: u64,
}

thread_local! {
    static WORK: Cell<Work> = const { Cell::new(Work {
        nodes_built: 0,
        nodes_projected: 0,
        nodes_walked: 0,
        chars_searched: 0,
        nodes_dropped_elsewhere: 0,
        candidates_matched: 0,
        dir_entries_listed: 0,
    }) };
}

pub(crate) fn count(add: impl FnOnce(&mut Work)) {
    WORK.with(|cell| {
        let mut work = cell.get();
        add(&mut work);
        cell.set(work);
    });
}

/// The calling thread's counters since the last call, which are reset.
pub fn take_work() -> Work {
    WORK.with(Cell::take)
}

/// Fewer nodes than this are dropped where they are: handing them over costs as much.
const DROP_HERE: usize = 256;

type Garbage = Box<dyn Send>;

/// The thread that frees what is handed to it. Started when first needed.
static DROPPER: OnceLock<Sender<Garbage>> = OnceLock::new();

/// Drop `value`, which holds `nodes` nodes, on another thread if that is worth the hand-over.
pub(crate) fn drop_elsewhere<T: Send + 'static>(nodes: usize, value: T) {
    if nodes < DROP_HERE {
        return;
    }
    let dropper = DROPPER.get_or_init(|| {
        let (sender, garbage) = channel::<Garbage>();
        // If the thread cannot be started the receiver is gone, sending fails, and the
        // value is dropped by the caller after all.
        let _ = std::thread::Builder::new()
            .name("edom-drop".to_owned())
            .spawn(move || garbage.into_iter().for_each(drop));
        sender
    });
    if dropper.send(Box::new(value)).is_ok() {
        count(|work| work.nodes_dropped_elsewhere += nodes as u64);
    }
}
