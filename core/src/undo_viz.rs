//! The undo tree's visualizer (docs/design/decisions/undo-tree.md, UT-0001).
//!
//! `undo-tree-visualize` shows the current buffer's undo tree in the read-only buffer
//! [`UNDO_TREE_BUFFER`], in a window below the selected one, drawn as undo-tree draws it: the
//! root at the top, one row per depth, `o` for a step and `x` for the current one. Moving in it
//! is undo and redo of that buffer. The text is a view, written by the editor and not a
//! transaction, and drawn again after any command that changed the tree.

use std::collections::HashMap;
use std::path::PathBuf;

use edom_protocol::{BufferId, Effect, WireError};

use crate::buffer::Change;
use crate::command::Command;
use crate::editor::{Editor, GLOBAL_LAYER};
use crate::focus::NODE_PRECEDENCE;
use crate::here;
use crate::txn::{UndoNodeId, UndoTree};
use crate::window::{Direction, WindowId};

/// The layer of the visualizer, in every input state.
pub const UNDO_TREE_LAYER: &str = "undo-tree";
/// The visualizer's layer in evil's normal state: evil's remaps of the visualizer's keys.
pub const UNDO_TREE_NORMAL_LAYER: &str = "undo-tree/normal";
/// The visualizer's layer when evil is off.
pub const UNDO_TREE_EMACS_LAYER: &str = "undo-tree/emacs";
/// The visualizer's buffer.
pub const UNDO_TREE_BUFFER: &str = "*undo-tree*";
/// Error kind of a visualizer command used outside the visualizer.
pub const NOT_UNDO_TREE: &str = "not-undo-tree";

/// Texts in the list of a step's changes are cut at this many characters.
const DIFF_TEXT_MAX: usize = 200;

/// An open visualizer.
#[derive(Debug, Clone)]
struct Viz {
    buffer: BufferId,
    /// The buffer it was opened from.
    parent: BufferId,
    /// The window made for it, if one was.
    window: Option<WindowId>,
    /// The step that was current when it opened, for `C-q`.
    initial: UndoNodeId,
    timestamps: bool,
    diff: bool,
    /// What the drawing shows: the tree's size, its current step and where redo goes.
    drawn: Option<(usize, UndoNodeId, Option<UndoNodeId>)>,
    /// Where each step is drawn: line, column.
    places: HashMap<UndoNodeId, (usize, usize)>,
}

/// The visualizer and where file histories are kept.
#[derive(Debug, Default)]
pub(crate) struct VizState {
    /// The directory of saved file histories ([`Editor::set_undo_history_dir`]).
    pub(crate) history_dir: Option<PathBuf>,
    /// The thread that writes them, when the host asked for one.
    pub(crate) history_writer: Option<crate::undo_history::HistoryWriter>,
    viz: Option<Viz>,
}

impl VizState {
    pub(crate) fn forget(&mut self, buffer: BufferId) {
        if self.viz.as_ref().is_some_and(|v| v.buffer == buffer) {
            self.viz = None;
        }
    }
}

/// `-5s`, `-3m`, `-2h`, `-4d`, `-1y`, `-ages`: how undo-tree writes a relative time.
fn relative_time(seconds: u64) -> String {
    const YEAR: u64 = 315_360_000;
    if seconds / YEAR > 999 {
        "-ages".to_owned()
    } else if seconds / YEAR > 0 {
        format!("-{}y", seconds / YEAR)
    } else if seconds / 86_400 > 0 {
        format!("-{}d", seconds / 86_400)
    } else if seconds / 3_600 > 0 {
        format!("-{}h", seconds / 3_600)
    } else if seconds / 60 > 0 {
        format!("-{}m", seconds / 60)
    } else {
        format!("-{seconds}s")
    }
}

fn cut(text: &str) -> String {
    let shown: String = text
        .chars()
        .take(DIFF_TEXT_MAX)
        .flat_map(char::escape_debug)
        .collect();
    if text.chars().count() > DIFF_TEXT_MAX {
        format!("\"{shown}\"...")
    } else {
        format!("\"{shown}\"")
    }
}

/// A grid of characters that grows as it is written to.
struct Canvas {
    rows: Vec<Vec<char>>,
}

impl Canvas {
    fn put(&mut self, line: usize, column: usize, c: char) {
        if self.rows.len() <= line {
            self.rows.resize(line + 1, Vec::new());
        }
        let row = &mut self.rows[line];
        if row.len() <= column {
            row.resize(column + 1, ' ');
        }
        row[column] = c;
    }

    fn put_str(&mut self, line: usize, column: usize, text: &str) {
        for (i, c) in text.chars().enumerate() {
            self.put(line, column + i, c);
        }
    }
}

/// Where each step of `tree` goes: depth and column. Leaves take columns `spacing` apart in
/// the order of a walk that visits the older branches first; a step with branches stands
/// midway between its first and its last.
fn layout(tree: &UndoTree, spacing: usize) -> HashMap<UndoNodeId, (usize, usize)> {
    let mut places = HashMap::new();
    let mut next_leaf = 0;
    // (node, depth, children done)
    let mut stack = vec![(UndoTree::ROOT, 0, false)];
    while let Some((node, depth, done)) = stack.pop() {
        let children = tree.children(node);
        if children.is_empty() {
            places.insert(node, (depth, next_leaf * spacing));
            next_leaf += 1;
        } else if done {
            let first = places[&children[0]].1;
            let last = places[&children[children.len() - 1]].1;
            places.insert(node, (depth, (first + last) / 2));
        } else {
            stack.push((node, depth, true));
            stack.extend(children.iter().rev().map(|c| (*c, depth + 1, false)));
        }
    }
    places
}

impl Editor {
    /// Whether the visualizer is open: its places name undo steps.
    pub(crate) fn undo_viz_open(&self) -> bool {
        self.undo_viz.viz.is_some()
    }

    /// Whether `buffer` is the undo tree's visualizer.
    pub fn is_undo_visualizer(&self, buffer: BufferId) -> bool {
        self.undo_viz
            .viz
            .as_ref()
            .is_some_and(|v| v.buffer == buffer)
    }

    /// If `buffer` is the visualizer, the buffer whose history it shows.
    pub(crate) fn undo_viz_parent(&self, buffer: BufferId) -> Option<BufferId> {
        self.undo_viz
            .viz
            .as_ref()
            .filter(|v| v.buffer == buffer)
            .map(|v| v.parent)
    }

    /// The visualizer's buffer, while it is open.
    pub fn undo_visualizer(&self) -> Option<BufferId> {
        self.undo_viz.viz.as_ref().map(|v| v.buffer)
    }

    /// The step drawn nearest point in the visualizer, on point's line.
    fn viz_step_at_point(&self) -> Option<UndoNodeId> {
        let viz = self.undo_viz.viz.as_ref()?;
        let leaf = self.buffer(viz.buffer)?;
        let line = leaf.line_of(leaf.point());
        let column = leaf.point() - leaf.line_start(line);
        viz.places
            .iter()
            .filter(|(_, (l, _))| *l == line)
            .min_by_key(|(_, (_, c))| c.abs_diff(column))
            .map(|(node, _)| *node)
    }

    /// The visualizer's text and where each step is in it.
    fn viz_draw(
        &self,
        viz: &Viz,
        tree: &UndoTree,
    ) -> (String, HashMap<UndoNodeId, (usize, usize)>) {
        let spacing = if viz.timestamps { 8 } else { 4 };
        let places = layout(tree, spacing);
        let current = tree.current();
        let now = self.now();
        let mut canvas = Canvas { rows: Vec::new() };
        let mut drawn = HashMap::new();
        for (node, (depth, column)) in &places {
            let line = depth * 2;
            canvas.put(line, *column, if *node == current { 'x' } else { 'o' });
            drawn.insert(*node, (line, *column));
            if viz.timestamps {
                if let Some(time) = tree.time(*node) {
                    let label = relative_time(now.saturating_sub(time));
                    canvas.put_str(line, column + 2, &label);
                }
            }
            let children = tree.children(*node);
            for child in children {
                let c = places[child].1;
                let row = line + 1;
                match c.cmp(column) {
                    std::cmp::Ordering::Equal => canvas.put(row, c, '|'),
                    std::cmp::Ordering::Less => {
                        canvas.put(row, c + 1, '/');
                        for x in c + 2..*column {
                            canvas.put(row, x, '_');
                        }
                    }
                    std::cmp::Ordering::Greater => {
                        canvas.put(row, c - 1, '\\');
                        for x in column + 1..c - 1 {
                            canvas.put(row, x, '_');
                        }
                    }
                }
            }
        }
        let mut text: String = canvas
            .rows
            .iter()
            .map(|row| {
                let line: String = row.iter().collect();
                format!("{}\n", line.trim_end())
            })
            .collect();
        text.push('\n');
        let steps = tree.len() - 1;
        let depth = tree.depth(current);
        let branches = tree.children(current).len();
        text.push_str(&format!(
            "Step {depth} of the {steps} in this buffer's history; {branches} branch{} below\n",
            if branches == 1 { "" } else { "es" }
        ));
        if viz.diff && current != UndoTree::ROOT {
            if let Some(time) = tree.time(current) {
                text.push_str(&format!(
                    "Changes of this step ({}):\n",
                    relative_time(now.saturating_sub(time))
                ));
            }
            for id in tree.transactions(current) {
                let Some(txn) = self.log.get(*id) else {
                    continue;
                };
                let name = self.buffer_name(txn.buffer).unwrap_or("(a removed buffer)");
                // A secret being typed is drawn as bullets, as its prompt draws it
                // (spec/input/minibuffer.md#R94).
                let concealed = self
                    .tree
                    .buffer(txn.buffer)
                    .is_some_and(crate::buffer::Buffer::is_concealed);
                let shown = |text: &str| {
                    if concealed {
                        cut(&"\u{2022}".repeat(text.chars().count()))
                    } else {
                        cut(text)
                    }
                };
                for change in &txn.changes {
                    let line = match change {
                        Change::Insert { pos, text } => {
                            format!("  {name} +{pos}: {}", shown(text))
                        }
                        Change::Delete { pos, text, .. } => {
                            format!("  {name} -{pos}: {}", shown(text))
                        }
                        Change::SetProp {
                            start,
                            end,
                            name: prop,
                            ..
                        } => format!("  {name} property {prop} on {start}..{end}"),
                        _ => format!("  a change to the tree of node {}", txn.buffer),
                    };
                    text.push_str(&line);
                    text.push('\n');
                }
            }
        }
        (text, drawn)
    }

    /// Draw the visualizer again if the tree has changed since it was drawn, or `force`.
    fn viz_redraw(&mut self, force: bool) {
        let Some(viz) = self.undo_viz.viz.clone() else {
            return;
        };
        if self.buffer(viz.buffer).is_none() {
            self.undo_viz.viz = None;
            return;
        }
        let scope = self.undo_scope_of(viz.buffer);
        let Some(tree) = self.scope_history(scope) else {
            return;
        };
        let signature = (tree.len(), tree.current(), tree.redo_target(tree.current()));
        if !force && viz.drawn == Some(signature) {
            return;
        }
        let (text, places) = self.viz_draw(&viz, tree);
        let current = tree.current();
        let Some(leaf) = self.tree.buffer_mut(viz.buffer) else {
            return;
        };
        leaf.replace_all(&text);
        if let Some((line, column)) = places.get(&current) {
            let pos = leaf.line_start(*line) + column;
            leaf.set_point(pos.min(leaf.len_chars()));
        }
        self.tree.note_text(viz.buffer);
        if let Some(open) = self.undo_viz.viz.as_mut() {
            open.drawn = Some(signature);
            open.places = places;
        }
    }

    /// Called after every command: keep an open visualizer in step with its tree.
    pub(crate) fn undo_viz_refresh(&mut self) {
        if self.undo_viz.viz.is_some() {
            self.viz_redraw(false);
        }
    }

    /// Open the visualizer for the current buffer below the selected window.
    pub fn undo_tree_visualize(&mut self) -> Result<(), WireError> {
        let parent = self.current_buffer();
        if self.is_undo_visualizer(parent) {
            return Ok(());
        }
        if let Some(old) = self.undo_viz.viz.as_ref().map(|v| v.buffer) {
            self.undo_tree_quit_viz(false)?;
            let _ = self.remove_buffer(old);
        }
        let buffer = self.create_buffer(UNDO_TREE_BUFFER);
        self.set_buffer_read_only(buffer, true)?;
        self.give_major_mode(buffer, "undo-tree-visualizer-mode");
        // Known as the visualizer before it is shown, so that showing it keeps the parent's
        // history the one undo walks (UT-0003).
        self.undo_viz.viz = Some(Viz {
            buffer,
            parent,
            window: None,
            initial: self.history.current(),
            timestamps: true,
            diff: true,
            drawn: None,
            places: HashMap::new(),
        });
        let window = match self.split_window(self.selected_window(), Direction::Down, None) {
            Ok(window) => {
                self.select_window(window)?;
                Some(window)
            }
            Err(_) => None,
        };
        self.switch_to_buffer(buffer)?;
        if let Some(viz) = self.undo_viz.viz.as_mut() {
            viz.window = window;
        }
        self.viz_redraw(true);
        Ok(())
    }

    /// Close the visualizer: its window if it made one, else show the buffer it was opened
    /// from; then remove its buffer. With `abort`, first go back to the step that was
    /// current when it opened.
    fn undo_tree_quit_viz(&mut self, abort: bool) -> Result<(), WireError> {
        let Some(viz) = self.undo_viz.viz.clone() else {
            return Err(WireError::new(
                NOT_UNDO_TREE,
                "Undo-tree visualizer is not open",
            ));
        };
        if abort {
            self.undo_goto(viz.initial);
        }
        let own_window = viz
            .window
            .filter(|w| self.window_buffer(*w) == Some(viz.buffer));
        match own_window {
            Some(window) if self.window_count() > 1 => self.delete_window(window)?,
            _ => {
                if self.buffer(viz.parent).is_some() {
                    self.switch_to_buffer(viz.parent)?;
                }
            }
        }
        self.undo_viz.viz = None;
        self.remove_buffer(viz.buffer)
    }

    fn require_viz(&self, buffer: BufferId) -> Result<(), WireError> {
        if self.is_undo_visualizer(buffer) {
            Ok(())
        } else {
            Err(WireError::new(
                NOT_UNDO_TREE,
                "Not in the undo-tree visualizer",
            ))
        }
    }

    /// Make the next (`by` 1) or previous (`by` -1) branch the one redo follows.
    fn viz_switch_branch(&mut self, by: i64) -> bool {
        let branches = self.redo_branches().to_vec();
        if branches.is_empty() {
            return false;
        }
        let current = self.history.redo_target(self.history.current());
        let at = current
            .and_then(|c| branches.iter().position(|b| *b == c))
            .unwrap_or(0) as i64;
        let next = (at + by).clamp(0, branches.len() as i64 - 1) as usize;
        self.select_redo_branch(branches[next])
    }
}

/// Define the visualizer's layers and commands and their keys.
pub(crate) fn install(ed: &mut Editor) {
    use Effect::{Local, Reversible};
    const N: &str = UNDO_TREE_NORMAL_LAYER;
    const E: &str = UNDO_TREE_EMACS_LAYER;
    const A: &str = UNDO_TREE_LAYER;

    for layer in [
        UNDO_TREE_LAYER,
        UNDO_TREE_NORMAL_LAYER,
        UNDO_TREE_EMACS_LAYER,
    ] {
        ed.define_layer(layer, NODE_PRECEDENCE);
    }
    // undo-tree's name of the keymap (decision 0125).
    ed.alias_layer("undo-tree-visualizer-mode-map", UNDO_TREE_LAYER);
    ed.define_command(
        Command::new(
            "undo-tree-visualize",
            Local,
            "Show the current buffer's undo tree in a window below: every step of its \
             history with its branches, the current step drawn x. Moving in it undoes and redoes \
             (j/k up and down the tree, h/l to choose a branch, RET to go to the step at point, \
             q to leave, C-q to leave where it opened).",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-x u")])
        .run(|ed, _| ed.undo_tree_visualize()),
    );
    ed.define_command(
        Command::new(
            "undo-tree-visualize-undo",
            Reversible,
            "Undo one step: move up the tree.",
            here!(),
        )
        .keys(&[(N, "k"), (A, "C-p"), (A, "<up>"), (E, "p")])
        .run(|ed, inv| {
            ed.require_viz(inv.buffer)?;
            for _ in 0..inv.prefix_arg.unwrap_or(1).max(1) {
                if !ed.undo() {
                    if !ed.undo_refused() {
                        ed.set_message("No further undo information");
                    }
                    break;
                }
            }
            ed.undo_denial()
        }),
    );
    ed.define_command(
        Command::new(
            "undo-tree-visualize-redo",
            Reversible,
            "Redo one step: move down the tree, along the branch redo follows.",
            here!(),
        )
        .keys(&[(N, "j"), (A, "C-n"), (A, "<down>"), (E, "n")])
        .run(|ed, inv| {
            ed.require_viz(inv.buffer)?;
            for _ in 0..inv.prefix_arg.unwrap_or(1).max(1) {
                if !ed.redo() {
                    if !ed.undo_refused() {
                        ed.set_message("No further redo information");
                    }
                    break;
                }
            }
            ed.undo_denial()
        }),
    );
    ed.define_command(
        Command::new(
            "undo-tree-visualize-switch-branch-right",
            Local,
            "Make the next newer branch below the current step the one redo follows.",
            here!(),
        )
        .keys(&[(N, "l"), (A, "C-f"), (A, "<right>"), (E, "f")])
        .run(|ed, inv| {
            ed.require_viz(inv.buffer)?;
            ed.viz_switch_branch(1);
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "undo-tree-visualize-switch-branch-left",
            Local,
            "Make the next older branch below the current step the one redo follows.",
            here!(),
        )
        .keys(&[(N, "h"), (A, "C-b"), (A, "<left>"), (E, "b")])
        .run(|ed, inv| {
            ed.require_viz(inv.buffer)?;
            ed.viz_switch_branch(-1);
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "undo-tree-visualizer-set",
            Reversible,
            "Go to the step drawn at point, undoing and redoing on the way.",
            here!(),
        )
        .keys(&[(N, "RET"), (A, "RET")])
        .run(|ed, inv| {
            ed.require_viz(inv.buffer)?;
            if let Some(step) = ed.viz_step_at_point() {
                ed.undo_goto(step);
            }
            ed.viz_redraw(true);
            ed.undo_denial()
        }),
    );
    ed.define_command(
        Command::new(
            "undo-tree-visualizer-toggle-timestamps",
            Local,
            "Show or hide when each step was made.",
            here!(),
        )
        .keys(&[(N, "t"), (A, "t")])
        .run(|ed, inv| {
            ed.require_viz(inv.buffer)?;
            if let Some(viz) = ed.undo_viz.viz.as_mut() {
                viz.timestamps = !viz.timestamps;
            }
            ed.viz_redraw(true);
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "undo-tree-visualizer-toggle-diff",
            Local,
            "Show or hide the changes the current step made.",
            here!(),
        )
        .keys(&[(N, "d"), (A, "d")])
        .run(|ed, inv| {
            ed.require_viz(inv.buffer)?;
            if let Some(viz) = ed.undo_viz.viz.as_mut() {
                viz.diff = !viz.diff;
            }
            ed.viz_redraw(true);
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "undo-tree-visualizer-quit",
            Local,
            "Close the visualizer, keeping the state it shows.",
            here!(),
        )
        .keys(&[(N, "q"), (A, "q")])
        .run(|ed, inv| {
            ed.require_viz(inv.buffer)?;
            ed.undo_tree_quit_viz(false)
        }),
    );
    ed.define_command(
        Command::new(
            "undo-tree-visualizer-abort",
            Reversible,
            "Close the visualizer and go back to the state it was opened in.",
            here!(),
        )
        .keys(&[(N, "C-q"), (A, "C-q")])
        .run(|ed, inv| {
            ed.require_viz(inv.buffer)?;
            ed.undo_tree_quit_viz(true)
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: core/transactions#R27
    #[test]
    // spec: core/transactions#R28, core/transactions#R49
    fn relative_times_are_written_as_undo_tree_writes_them() {
        assert_eq!(relative_time(5), "-5s");
        assert_eq!(relative_time(125), "-2m");
        assert_eq!(relative_time(7_300), "-2h");
        assert_eq!(relative_time(200_000), "-2d");
        assert_eq!(relative_time(315_360_000 * 2), "-2y");
        assert_eq!(relative_time(315_360_000 * 1000), "-ages");
    }
}
