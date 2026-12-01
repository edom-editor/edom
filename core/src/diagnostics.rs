//! An owner's ranges replaced at once, and diagnostics: Emacs's flymake for packages
//! (spec/packages/model.md#R39 to R41, decision 0179).
//!
//! - [`Editor::replace_ranges_of`] makes `owner`'s ranges of a buffer the ones given,
//!   removing and adding only what differs, so a redraw of many ranges that mostly stay
//!   costs what changed.
//! - [`Editor::set_diagnostics`] is that for diagnostics: each a range drawn with its
//!   severity's face (`error`, `warning`, `info`, `hint`), its value `(SEVERITY MESSAGE)`;
//!   [`Editor::diagnostics_of`] reads them back where the edits since have moved them,
//!   [`Editor::diagnostic_counts`] gives the errors and warnings as they were reported,
//!   and [`Editor::next_diagnostic`] is what `flymake-goto-next-error` moves to.

use std::collections::HashMap;

use edom_protocol::{BufferId, Value};

use crate::editor::Editor;

/// When more than this many of an owner's ranges go, they are all cleared and the new set
/// added, which is cheaper than removing them one at a time.
const REMOVE_ONE_BY_ONE: usize = 64;

/// A range to have: `[start, end)` in characters, its face and its value.
#[derive(Debug, Clone, PartialEq)]
pub struct RangeSpec {
    pub start: usize,
    pub end: usize,
    pub face: Option<String>,
    pub value: Value,
}

impl RangeSpec {
    /// A range drawn with `face`, of no value.
    pub fn face(start: usize, end: usize, face: impl Into<String>) -> RangeSpec {
        RangeSpec {
            start,
            end,
            face: Some(face.into()),
            value: Value::nil(),
        }
    }
}

/// How bad a diagnostic is: LSP's and flymake's four.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Severity {
    Error,
    Warning,
    Info,
    Hint,
}

impl Severity {
    /// Its name, which is also the face its range is drawn with.
    pub fn name(self) -> &'static str {
        match self {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Info => "info",
            Severity::Hint => "hint",
        }
    }

    /// The severity of `name`; an unknown one is an error.
    pub fn named(name: &str) -> Severity {
        match name {
            "warning" => Severity::Warning,
            "info" => Severity::Info,
            "hint" => Severity::Hint,
            _ => Severity::Error,
        }
    }
}

/// A diagnostic of a buffer: `[start, end)` in characters, how bad, and what it says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub start: usize,
    pub end: usize,
    pub severity: Severity,
    pub message: String,
}

/// The errors and warnings each owner last reported for each buffer.
#[derive(Debug, Default)]
pub(crate) struct Diagnostics {
    counts: HashMap<(BufferId, String), (usize, usize)>,
}

impl Editor {
    /// Make `owner`'s ranges of `buffer` exactly `ranges` (R39): one already there with the
    /// same start, end, face and value stays as it is, the rest of the owner's go and the
    /// missing ones are added. Other owners' ranges are not touched.
    pub fn replace_ranges_of(&mut self, buffer: BufferId, owner: &str, ranges: Vec<RangeSpec>) {
        type Key = (usize, usize, Option<String>);
        let mut existing: HashMap<Key, Vec<(Value, u64)>> = HashMap::new();
        for r in self.ranges(buffer).iter().filter(|r| &*r.owner == owner) {
            let key = (r.start, r.end, r.face.as_deref().map(str::to_owned));
            existing
                .entry(key)
                .or_default()
                .push((r.value.clone(), r.id));
        }
        let mut add = Vec::new();
        for range in &ranges {
            let key = (range.start, range.end, range.face.clone());
            let kept = existing.get_mut(&key).and_then(|same| {
                let at = same.iter().position(|(value, _)| *value == range.value)?;
                Some(same.swap_remove(at))
            });
            if kept.is_none() {
                add.push(range.clone());
            }
        }
        let gone: Vec<u64> = existing.into_values().flatten().map(|(_, id)| id).collect();
        if gone.len() > REMOVE_ONE_BY_ONE {
            self.clear_ranges(buffer, owner);
            add = ranges;
        } else {
            for id in gone {
                self.remove_range(buffer, id);
            }
        }
        for range in add {
            let _ = self.add_range(
                buffer,
                range.start,
                range.end,
                owner,
                range.face.as_deref(),
                range.value,
            );
        }
    }

    /// Make `owner`'s diagnostics of `buffer` these (R40): each a range of the owner drawn
    /// with its severity's face, valued `(SEVERITY MESSAGE)`, and the errors and warnings
    /// among them counted.
    pub fn set_diagnostics(&mut self, buffer: BufferId, owner: &str, diagnostics: Vec<Diagnostic>) {
        let count = |severity| {
            diagnostics
                .iter()
                .filter(|d| d.severity == severity)
                .count()
        };
        let counts = (count(Severity::Error), count(Severity::Warning));
        // The counts of buffers that are gone go too.
        let live: Vec<(BufferId, String)> = self
            .diagnostics
            .counts
            .keys()
            .filter(|(b, _)| self.tree.buffer(*b).is_some())
            .cloned()
            .collect();
        self.diagnostics.counts.retain(|key, _| live.contains(key));
        self.diagnostics
            .counts
            .insert((buffer, owner.to_owned()), counts);
        let ranges = diagnostics
            .into_iter()
            .map(|d| RangeSpec {
                start: d.start,
                end: d.end,
                face: Some(d.severity.name().to_owned()),
                value: Value::List(vec![
                    Value::Str(d.severity.name().into()),
                    Value::Str(d.message),
                ]),
            })
            .collect();
        self.replace_ranges_of(buffer, owner, ranges);
    }

    /// Take away `owner`'s diagnostics of `buffer`: its ranges and its counts.
    pub fn clear_diagnostics(&mut self, buffer: BufferId, owner: &str) {
        self.diagnostics.counts.remove(&(buffer, owner.to_owned()));
        self.clear_ranges(buffer, owner);
    }

    /// `owner`'s diagnostics of `buffer` where they are now, in order of position.
    pub fn diagnostics_of(&self, buffer: BufferId, owner: &str) -> Vec<Diagnostic> {
        let mut all: Vec<Diagnostic> = self
            .ranges(buffer)
            .iter()
            .filter(|r| &*r.owner == owner)
            .map(|r| {
                let text = |i: usize| match &r.value {
                    Value::List(items) => match items.get(i) {
                        Some(Value::Str(s)) => Some(s.as_str()),
                        _ => None,
                    },
                    _ => None,
                };
                Diagnostic {
                    start: r.start,
                    end: r.end,
                    severity: Severity::named(text(0).unwrap_or("error")),
                    message: text(1).unwrap_or("").to_owned(),
                }
            })
            .collect();
        all.sort_by_key(|d| (d.start, d.end));
        all
    }

    /// The owners with diagnostics of `buffer`, by name.
    pub fn diagnostic_owners(&self, buffer: BufferId) -> Vec<String> {
        let mut owners: Vec<String> = self
            .diagnostics
            .counts
            .keys()
            .filter(|(b, _)| *b == buffer)
            .map(|(_, owner)| owner.clone())
            .collect();
        owners.sort();
        owners
    }

    /// The errors and warnings `owner` last reported for `buffer`.
    pub fn diagnostic_counts(&self, buffer: BufferId, owner: &str) -> (usize, usize) {
        self.diagnostics
            .counts
            .get(&(buffer, owner.to_owned()))
            .copied()
            .unwrap_or((0, 0))
    }

    /// The diagnostic of `owner` that `flymake-goto-next-error` moves to from `pos` (R41):
    /// the first that starts after it (`forward`) or the last that starts before it,
    /// wrapping round to the first or last.
    pub fn next_diagnostic(
        &self,
        buffer: BufferId,
        owner: &str,
        pos: usize,
        forward: bool,
    ) -> Option<Diagnostic> {
        let all = self.diagnostics_of(buffer, owner);
        let found = if forward {
            all.iter().find(|d| d.start > pos).or_else(|| all.first())
        } else {
            all.iter()
                .rev()
                .find(|d| d.start < pos)
                .or_else(|| all.last())
        };
        found.cloned()
    }
}
