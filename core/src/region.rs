//! The mark and the region, as the Emacs manual describes them (decision 0141).
//!
//! Every buffer has a mark: a position that follows the buffer's edits, as point does, set
//! by `set-mark-command` (`C-SPC`, `C-@`) and the commands that push one (`yank`,
//! `beginning-of-buffer`, `mark-whole-buffer`). The text between point and the mark is the
//! region. With `transient-mark-mode` (on, as in Emacs) the region is *active* only after a
//! command activated the mark, and it is drawn as the selection is drawn; `C-g`, any command
//! that edits the buffer and leaving evil's insert state deactivate it. A command that acts
//! on the region (`kill-region`, `upcase-region`) acts on the text between point and the mark
//! whether or not the region is active, as Emacs's do; `use-region-p` asks whether it is
//! active and not empty.
//!
//! The previous marks of a buffer are its mark ring (`mark-ring-max` of them): setting the
//! mark pushes the old one, and `C-u C-SPC` jumps to the mark and takes the next one off the
//! ring, so that repeating it goes back through them.
//!
//! One region concept serves evil and Emacs: with evil on, the region is evil's visual
//! selection, `C-SPC` in normal state starts one (`v`), and the Emacs region exists only in
//! insert state. [`Editor::selection`] reports whichever there is, and everything that acts
//! on "what is selected" (`region-beginning`, Command-C, the renderers) sees it.

use std::collections::HashMap;

use edom_protocol::{BufferId, Effect, WireError};

use crate::buffer::MarkId;
use crate::command::{Command, Invocation};
use crate::editor::{Editor, GLOBAL_LAYER};
use crate::evil::{EvilState, Selection};
use crate::here;

/// How many earlier marks a buffer's mark ring keeps (Emacs's `mark-ring-max`).
pub const MARK_RING_MAX: usize = 16;

/// What `region-beginning` and the region commands say without a mark.
pub const NO_MARK: &str = "The mark is not set now, so there is no region";

/// One buffer's mark and mark ring.
#[derive(Debug, Default)]
struct BufferMark {
    mark: Option<MarkId>,
    active: bool,
    /// Earlier marks, newest last.
    ring: Vec<MarkId>,
}

/// The marks of every buffer, and what the command loop needs to keep the region as Emacs
/// does: whether the running command edited, and the last command's name.
#[derive(Debug)]
pub(crate) struct Regions {
    buffers: HashMap<BufferId, BufferMark>,
    /// Emacs's `transient-mark-mode`.
    transient: bool,
    /// The log's length when the outermost command started: an edit after it deactivates
    /// the mark of the buffer it edited.
    log_start: usize,
    this_command: Option<String>,
    last_command: Option<String>,
    /// How many outermost commands have ended.
    commands_ended: u64,
}

impl Default for Regions {
    fn default() -> Regions {
        Regions {
            buffers: HashMap::new(),
            transient: true,
            log_start: 0,
            this_command: None,
            last_command: None,
            commands_ended: 0,
        }
    }
}

impl Editor {
    // ----- the mark --------------------------------------------------------------------

    /// Where the mark of `buffer` is, if it has been set.
    pub fn mark(&self, buffer: BufferId) -> Option<usize> {
        let id = self.regions.buffers.get(&buffer)?.mark?;
        self.buffer(buffer)?.mark(id)
    }

    /// Whether the mark of `buffer` is active (Emacs's `mark-active`).
    pub fn mark_active(&self, buffer: BufferId) -> bool {
        self.regions
            .buffers
            .get(&buffer)
            .is_some_and(|marks| marks.active)
            && self.mark(buffer).is_some()
    }

    /// The previous marks of `buffer`, newest first.
    pub fn mark_ring(&self, buffer: BufferId) -> Vec<usize> {
        let (Some(marks), Some(buf)) = (self.regions.buffers.get(&buffer), self.buffer(buffer))
        else {
            return Vec::new();
        };
        marks
            .ring
            .iter()
            .rev()
            .filter_map(|id| buf.mark(*id))
            .collect()
    }

    /// Set the mark of `buffer` at `pos`, pushing the old one onto the mark ring, and
    /// activate it when `activate` says so (Emacs's `push-mark`).
    pub fn push_mark(&mut self, buffer: BufferId, pos: usize, activate: bool) {
        let Some(buf) = self.tree.buffer_mut(buffer) else {
            return;
        };
        let new = buf.add_mark(pos);
        let marks = self.regions.buffers.entry(buffer).or_default();
        if let Some(old) = marks.mark.replace(new) {
            marks.ring.push(old);
            if marks.ring.len() > MARK_RING_MAX {
                let dropped = marks.ring.remove(0);
                buf.remove_mark(dropped);
            }
        }
        marks.active = activate;
    }

    /// Push a mark at point, inactive, unless the region is active: what the commands that
    /// jump far do (`M-<`, `M->`), so that `C-u C-SPC` comes back.
    pub(crate) fn push_mark_unless_active(&mut self, buffer: BufferId) {
        if self.mark_active(buffer) || self.evil_state().is_some_and(|s| s != EvilState::Insert) {
            return;
        }
        if let Some(point) = self.buffer(buffer).map(|b| b.point()) {
            self.push_mark(buffer, point, false);
        }
    }

    /// Activate the mark of `buffer`, if it is set.
    pub fn activate_mark(&mut self, buffer: BufferId) {
        if self.mark(buffer).is_some() {
            self.regions.buffers.entry(buffer).or_default().active = true;
        }
    }

    /// Deactivate the mark of `buffer` (Emacs's `deactivate-mark`). The mark stays where it
    /// is.
    pub fn deactivate_mark(&mut self, buffer: BufferId) {
        if let Some(marks) = self.regions.buffers.get_mut(&buffer) {
            marks.active = false;
        }
    }

    /// The text between point and the mark of `buffer`, as `(start, end)`, whether or not
    /// the region is active. An error without a mark.
    pub fn region_bounds(&self, buffer: BufferId) -> Result<(usize, usize), WireError> {
        let mark = self
            .mark(buffer)
            .ok_or_else(|| WireError::new(crate::minibuffer::BAD_INPUT, NO_MARK))?;
        let point = self.buf(buffer)?.point();
        Ok((mark.min(point), mark.max(point)))
    }

    /// Whether the region of `buffer` is active and not empty (Emacs's `use-region-p`), or a
    /// visual selection is there.
    pub fn use_region_p(&self, buffer: BufferId) -> bool {
        let head = self.buffer(buffer).map_or(0, |b| b.point());
        self.selection_in(buffer, head)
            .is_some_and(|s| !s.region || s.start < s.end)
    }

    /// How many outermost commands have ended: with [`Editor::last_command`], what a front
    /// end reads to act once after a command (the list after s-j, faces-themes R88).
    pub fn commands_ended(&self) -> u64 {
        self.regions.commands_ended
    }

    /// Whether `transient-mark-mode` is on.
    pub fn transient_mark_mode(&self) -> bool {
        self.regions.transient
    }

    /// The command that ran before the running one, as Emacs's `last-command`.
    pub fn last_command(&self) -> Option<&str> {
        self.regions.last_command.as_deref()
    }

    /// The active region of `buffer` as a selection, with point at `head`: only where the
    /// Emacs region applies (evil off, or the buffer in insert state; the caller checks).
    pub(crate) fn region_selection(&self, buffer: BufferId, head: usize) -> Option<Selection> {
        if !self.regions.transient || !self.mark_active(buffer) {
            return None;
        }
        let len = self.buffer(buffer)?.len_chars();
        let anchor = self.mark(buffer)?.min(len);
        let head = head.min(len);
        Some(Selection {
            buffer,
            anchor,
            head,
            linewise: false,
            start: anchor.min(head),
            end: anchor.max(head),
            block: None,
            region: true,
        })
    }

    /// `buffer` was removed: forget its marks.
    pub(crate) fn region_forget_buffer(&mut self, buffer: BufferId) {
        self.regions.buffers.remove(&buffer);
    }

    // ----- the command loop ------------------------------------------------------------

    /// The outermost command `name` is about to run.
    pub(crate) fn region_command_start(&mut self, name: &str) {
        self.regions.log_start = self.log.len();
        self.regions.this_command = Some(name.to_owned());
    }

    /// The outermost command has run: a buffer it edited loses its active region.
    pub(crate) fn region_command_end(&mut self) {
        let start = self.regions.log_start.min(self.log.len());
        let edited: Vec<BufferId> = self.log[start..].iter().map(|t| t.buffer).collect();
        for buffer in edited {
            self.deactivate_mark(buffer);
        }
        self.regions.log_start = self.log.len();
        self.regions.last_command = self.regions.this_command.take();
        self.regions.commands_ended += 1;
    }

    /// A Lisp command's batch edited `buffer`: its region is no longer active.
    pub(crate) fn region_after_lisp_edit(&mut self, buffer: BufferId) {
        self.deactivate_mark(buffer);
        self.regions.log_start = self.log.len();
    }

    /// Evil was turned off or on (decision 0143): a visual selection becomes the active
    /// region, and the region a visual selection.
    pub(crate) fn region_evil_toggled(&mut self, on: bool, visual: Option<Selection>) {
        let buffer = self.current;
        if on {
            let had = self
                .mark_active(buffer)
                .then(|| self.mark(buffer))
                .flatten();
            for marks in self.regions.buffers.values_mut() {
                marks.active = false;
            }
            if let Some(mark) = had {
                let point = self.point();
                if mark != point {
                    self.evil.anchor = mark;
                    self.evil_set_state(EvilState::Visual { linewise: false });
                    self.evil.anchor = mark;
                    // Visual state covers the character under point; the region ended before it.
                    if point > mark {
                        let _ = self.set_point(buffer, point - 1);
                    }
                }
            }
        } else if let Some(selection) = visual {
            let (mark, point) = if selection.head >= selection.anchor {
                (selection.start, selection.end)
            } else {
                (selection.end, selection.start)
            };
            self.push_mark(selection.buffer, mark, true);
            let _ = self.set_point(selection.buffer, point);
        }
    }
}

/// Run the native command `name` inside the running one, its failure this one's.
pub(crate) fn run_inner(ed: &mut Editor, name: &str) -> Result<(), WireError> {
    match ed.run_command_with_args(name, None, Vec::new()) {
        crate::KeyOutcome::Failed { error, .. } => Err(error),
        _ => Ok(()),
    }
}

/// The repeat count of a command: the prefix argument, or 1.
fn count(inv: &Invocation) -> i64 {
    inv.prefix_arg.unwrap_or(1)
}

/// Whether the buffer keys act on is in one of evil's states that are not insert state:
/// there the region is evil's visual selection.
fn evil_modal(ed: &Editor) -> bool {
    matches!(
        ed.evil_state(),
        Some(EvilState::Normal | EvilState::Visual { .. } | EvilState::VisualBlock)
    )
}

pub(crate) fn install(ed: &mut Editor) {
    use Effect::Local;
    ed.define_command(
        Command::new(
            "set-mark-command",
            Local,
            "Set the mark where point is and activate it, pushing the old mark onto the mark \
             ring; typed again at once, deactivate it, leaving the mark set (C-SPC C-SPC). With \
             a prefix argument (C-u C-SPC), jump to the mark and take the next mark off the \
             mark ring, so that repeating it goes back through the earlier marks. In evil's \
             normal state it starts a visual selection, as v does.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-SPC"), (GLOBAL_LAYER, "C-@")])
        .run(set_mark_command),
    );
    ed.define_command(
        Command::new(
            "exchange-point-and-mark",
            Local,
            "Put point where the mark is and the mark where point was, and activate the mark. \
             With a prefix argument, exchange them without activating it. In visual state, go \
             to the selection's other end, as o does.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-x C-x")])
        .run(|ed, inv| {
            if ed.selection().is_some_and(|s| !s.region) {
                return run_inner(ed, "evil-visual-exchange-ends");
            }
            let buffer = inv.buffer;
            let Some(mark) = ed.mark(buffer) else {
                return Err(WireError::new(
                    crate::minibuffer::BAD_INPUT,
                    "No mark set in this buffer",
                ));
            };
            let point = ed.buf(buffer)?.point();
            let id = ed.regions.buffers.get(&buffer).and_then(|m| m.mark);
            if let (Some(id), Some(buf)) = (id, ed.tree.buffer_mut(buffer)) {
                buf.set_mark(id, point);
            }
            ed.set_point(buffer, mark)?;
            if inv.prefix_arg.is_none() {
                ed.activate_mark(buffer);
            }
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "mark-whole-buffer",
            Local,
            "Put point at the beginning of the buffer and the mark at its end, and activate \
             it: the whole buffer is the region.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-x h")])
        .run(|ed, inv| {
            if evil_modal(ed) {
                return run_inner(ed, "select-whole-buffer");
            }
            let len = ed.buf(inv.buffer)?.len_chars();
            ed.push_mark(inv.buffer, len, true);
            ed.set_point(inv.buffer, 0)
        }),
    );
    ed.define_command(
        Command::new(
            "mark-word",
            Local,
            "Set the mark at the end of the next word (with a prefix argument N, N words; \
             negative, before point) and activate it, leaving point where it is. Typed again, \
             or with the region active, move the mark a word further.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "M-@")])
        .run(|ed, inv| {
            let buffer = inv.buffer;
            let n = count(inv);
            let extend = ed.mark_active(buffer)
                && (ed.last_command() == Some("mark-word") || ed.use_region_p(buffer));
            let from = match ed.mark(buffer) {
                Some(mark) if extend => mark,
                _ => ed.buf(buffer)?.point(),
            };
            let to = crate::simple::word_move(ed.buf(buffer)?, from, n);
            if extend {
                let id = ed.regions.buffers.get(&buffer).and_then(|m| m.mark);
                if let (Some(id), Some(buf)) = (id, ed.tree.buffer_mut(buffer)) {
                    buf.set_mark(id, to);
                }
            } else {
                ed.push_mark(buffer, to, true);
            }
            Ok(())
        }),
    );
    let mode = crate::mode::Mode::new(
        "transient-mark-mode",
        "Toggle transient-mark-mode, which is on: the region is active only after a command \
         activated the mark (C-SPC, C-x h), is drawn as the selection, and is deactivated by \
         C-g and by edits. Off, the region is never drawn and the commands that act on the \
         region use the text between point and the mark.",
        here!(),
    )
    .global()
    .global_state(
        |ed| ed.regions.transient,
        |ed, on| {
            ed.regions.transient = on;
            Ok(())
        },
    );
    ed.define_mode(mode).expect("transient-mark-mode is a mode");
}

/// `C-SPC`: set the mark, deactivate it when typed twice, or pop the mark ring with a prefix
/// argument; in evil's normal state, start a visual selection.
fn set_mark_command(ed: &mut Editor, inv: &Invocation) -> Result<(), WireError> {
    let buffer = inv.buffer;
    if evil_modal(ed) && ed.current_buffer() == buffer {
        if ed.evil_state().is_some_and(EvilState::is_visual) {
            ed.evil_set_state(EvilState::Normal);
            return Ok(());
        }
        ed.evil_set_state(EvilState::Visual { linewise: false });
        return Ok(());
    }
    let point = ed.buf(buffer)?.point();
    if inv.prefix_arg.is_some() {
        let Some(mark) = ed.mark(buffer) else {
            return Err(WireError::new(
                crate::minibuffer::BAD_INPUT,
                "No mark set in this buffer",
            ));
        };
        ed.set_point(buffer, mark)?;
        let Some(marks) = ed.regions.buffers.get_mut(&buffer) else {
            return Ok(());
        };
        marks.active = false;
        // The mark goes to the far end of the ring and the newest earlier one is the mark.
        if let (Some(old), Some(next)) = (marks.mark, marks.ring.pop()) {
            marks.ring.insert(0, old);
            marks.mark = Some(next);
        }
        return Ok(());
    }
    if ed.last_command() == Some("set-mark-command")
        && ed.mark_active(buffer)
        && ed.mark(buffer) == Some(point)
    {
        ed.deactivate_mark(buffer);
        ed.set_message("Mark deactivated");
        return Ok(());
    }
    ed.push_mark(buffer, point, true);
    ed.set_message("Mark set");
    Ok(())
}
