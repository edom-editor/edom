//! `next-error` over location lists (spec/packages/model.md#R42 to R44, decision 0179): a
//! package that finds places (a build's errors, a search's matches) gives them as a list,
//! and the core moves through it, as Emacs's `next-error` moves through a compilation.
//!
//! - [`Editor::set_locations`] replaces an owner's list and makes it the one `next-error`
//!   uses, its position before the first.
//! - [`Editor::next_location`] moves an owner's list on or back, without wrapping: a list
//!   with errors in it visits only its errors, one without errors every location.
//! - [`Editor::visit_location`] goes there: a file is visited and point put at the start
//!   of its line, a buffer's place gets point; the location's message is said.
//! - `next-error` (`M-g n`, `M-g M-n`) and `previous-error` (`M-g p`, `M-g M-p`) move
//!   through the current buffer's diagnostics when it has any ([`crate::diagnostics`]),
//!   else through the list set last; `first-error` visits that list's first.

use std::collections::HashMap;
use std::path::PathBuf;

use edom_protocol::{BufferId, Effect, WireError};

use crate::command::Command;
use crate::diagnostics::Severity;
use crate::editor::{Editor, GLOBAL_LAYER};
use crate::here;

/// The kind of `next-error`'s errors.
pub const NEXT_ERROR: &str = "next-error";

/// Where a location is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    /// A file, at a 1-based line (its first when `None`). A path that is no file here is
    /// not visited; the message is still said.
    File { path: PathBuf, line: Option<usize> },
    /// A position of a buffer, in characters.
    Buffer { buffer: BufferId, pos: usize },
}

/// A place a package found, and what to say there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Location {
    /// Where it is; `None` for one with no place, which is only said.
    pub place: Option<Place>,
    pub severity: Severity,
    /// What the echo area says on arriving.
    pub message: String,
}

#[derive(Debug, Default)]
struct List {
    items: Vec<Location>,
    /// The location visited last.
    at: Option<usize>,
}

/// Every owner's list, and which `next-error` uses.
#[derive(Debug, Default)]
pub(crate) struct Locations {
    lists: HashMap<String, List>,
    last: Option<String>,
}

impl Editor {
    /// Make `owner`'s list `items` (R42): its position goes back before the first, and it
    /// is the list `next-error` uses from now on.
    pub fn set_locations(&mut self, owner: &str, items: Vec<Location>) {
        self.locations
            .lists
            .insert(owner.to_owned(), List { items, at: None });
        self.locations.last = Some(owner.to_owned());
    }

    /// Take `owner`'s list away; `next-error` then uses none until another is set.
    pub fn clear_locations(&mut self, owner: &str) {
        self.locations.lists.remove(owner);
        if self.locations.last.as_deref() == Some(owner) {
            self.locations.last = None;
        }
    }

    /// Whether `owner` has a list.
    pub fn has_locations(&self, owner: &str) -> bool {
        self.locations.lists.contains_key(owner)
    }

    /// `owner`'s list.
    pub fn locations(&self, owner: &str) -> &[Location] {
        self.locations
            .lists
            .get(owner)
            .map_or(&[][..], |l| l.items.as_slice())
    }

    /// Note that location `n` of `owner`'s list was visited (a list buffer's `RET`): the
    /// next move goes on from it.
    pub fn set_location_at(&mut self, owner: &str, n: usize) {
        if let Some(list) = self.locations.lists.get_mut(owner) {
            list.at = Some(n.min(list.items.len().saturating_sub(1)));
        }
    }

    /// Move `owner`'s list to its next location (`forward`) or the one before (R43): the
    /// first or last from before the start; among its errors only when it has errors.
    /// `None` past the end (or before the start), and for no list; the position stays then.
    pub fn next_location(&mut self, owner: &str, forward: bool) -> Option<(usize, Location)> {
        let list = self.locations.lists.get_mut(owner)?;
        let errors = list.items.iter().any(|l| l.severity == Severity::Error);
        let candidates: Vec<usize> = (0..list.items.len())
            .filter(|n| !errors || list.items[*n].severity == Severity::Error)
            .collect();
        let next = match (list.at, forward) {
            (None, true) => candidates.first().copied(),
            (None, false) => candidates.last().copied(),
            (Some(at), true) => candidates.iter().copied().find(|n| *n > at),
            (Some(at), false) => candidates.iter().rev().copied().find(|n| *n < at),
        }?;
        list.at = Some(next);
        Some((next, list.items[next].clone()))
    }

    /// Go to `location` and say its message (R44): a file that is one here is visited as
    /// `find-file` does and point put at the start of its line; a buffer's place gets
    /// point there.
    pub fn visit_location(&mut self, location: &Location) -> Result<(), WireError> {
        match &location.place {
            Some(Place::File { path, line }) => {
                let is_file = self
                    .broker()
                    .files()
                    .metadata(path)
                    .is_ok_and(|m| m.kind == crate::fs::FileKind::File);
                if is_file {
                    let buffer = self.open_file(path)?;
                    if let Some(line) = line {
                        let leaf = self.tree.buffer(buffer).ok_or_else(|| {
                            WireError::new(NEXT_ERROR, "The file's buffer is gone")
                        })?;
                        let line = line
                            .saturating_sub(1)
                            .min(leaf.len_lines().saturating_sub(1));
                        let pos = leaf.line_start(line);
                        self.set_point(buffer, pos)?;
                    }
                }
            }
            Some(Place::Buffer { buffer, pos }) => {
                if self.current_buffer() != *buffer {
                    self.switch_to_buffer(*buffer)?;
                }
                self.set_point(*buffer, *pos)?;
            }
            None => {}
        }
        self.set_message(location.message.clone());
        Ok(())
    }

    /// `next-error` and `previous-error`: the current buffer's diagnostics first, wrapping
    /// as flymake's do; else the list set last, without wrapping.
    fn next_error(&mut self, forward: bool) -> Result<(), WireError> {
        let buffer = self.current_buffer();
        let point = self.point();
        let owners = self.diagnostic_owners(buffer);
        let found = owners
            .iter()
            .filter_map(|owner| self.next_diagnostic(buffer, owner, point, forward))
            .min_by_key(|d| match forward {
                // The nearest after point, else (wrapped) the first of all.
                true if d.start > point => (0, d.start),
                true => (1, d.start),
                false if d.start < point => (0, usize::MAX - d.start),
                false => (1, usize::MAX - d.start),
            });
        if let Some(diagnostic) = found {
            self.set_point(buffer, diagnostic.start)?;
            self.set_message(diagnostic.message);
            return Ok(());
        }
        let Some(owner) = self.locations.last.clone() else {
            return Err(WireError::new(NEXT_ERROR, "No errors to go to"));
        };
        match self.next_location(&owner, forward) {
            Some((_, location)) => self.visit_location(&location),
            None => Err(WireError::new(NEXT_ERROR, "No more errors")),
        }
    }
}

pub(crate) fn install(ed: &mut Editor) {
    ed.define_command(
        Command::new(
            "next-error",
            Effect::Local,
            "Go to the next diagnostic of this buffer, wrapping round; in a buffer with none, \
             to the next location of the list a build or search set last, and say what is \
             there.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "M-g n"), (GLOBAL_LAYER, "M-g M-n")])
        .run(|ed, _| ed.next_error(true)),
    );
    ed.define_command(
        Command::new(
            "previous-error",
            Effect::Local,
            "Go to the diagnostic before point in this buffer, wrapping round; in a buffer \
             with none, to the location before in the list set last.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "M-g p"), (GLOBAL_LAYER, "M-g M-p")])
        .run(|ed, _| ed.next_error(false)),
    );
    ed.define_command(
        Command::new(
            "first-error",
            Effect::Local,
            "Go to the first location of the list a build or search set last.",
            here!(),
        )
        .run(|ed, _| {
            let Some(owner) = ed.locations.last.clone() else {
                return Err(WireError::new(NEXT_ERROR, "No errors to go to"));
            };
            if let Some(list) = ed.locations.lists.get_mut(&owner) {
                list.at = None;
            }
            match ed.next_location(&owner, true) {
                Some((_, location)) => ed.visit_location(&location),
                None => Err(WireError::new(NEXT_ERROR, "No more errors")),
            }
        }),
    );
}
