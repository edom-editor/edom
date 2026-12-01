//! The window commands and their keys.
//!
//! The commands exist with evil on or off and are named as in evil and Emacs. The keys are
//! the owner's: evil's `C-w` map (evil-maps.el of evil 1.15.0) with `u` and `U` for the
//! winner commands, the same map under `SPC w`, `C-h/j/k/l` to move between windows outside
//! insert state, and the `C-x` keys of Emacs. See docs/design/decisions/windows.md.

use edom_protocol::{Effect, Value, WireError};

use crate::command::Command;
use crate::command::Invocation;
use crate::editor::{Editor, KeyOutcome, GLOBAL_LAYER};
use crate::evil::{EVIL_LEADER_LAYER, EVIL_MOTION_LAYER};
use crate::here;
use crate::minibuffer::{Prompt, PromptAction, BAD_INPUT};

use super::{window_error, Axis, Direction, WindowId};

type Outcome = Result<(), WireError>;

/// The count of a command, if a positive one was given.
fn count_of(inv: &Invocation) -> Option<usize> {
    inv.prefix_arg
        .filter(|n| *n > 0)
        .map(|n| usize::try_from(n).unwrap_or(usize::MAX))
}

fn string_arg(inv: &Invocation) -> Result<Option<&str>, WireError> {
    match inv.args.first() {
        None => Ok(None),
        Some(Value::Str(text)) => Ok(Some(text)),
        Some(other) => Err(WireError::new(
            BAD_INPUT,
            format!("{} takes a string, not {other:?}", inv.command),
        )),
    }
}

/// The arguments of the edge commands: a window, an axis (`columns` for its right edge,
/// `rows` for its bottom edge) and then whole millionths of the window area.
fn edge_args(inv: &Invocation, numbers: usize) -> Result<(WindowId, Axis, Vec<f64>), WireError> {
    let bad = || {
        WireError::new(
            BAD_INPUT,
            format!(
                "{} takes a window, columns or rows, and {numbers} numbers at most",
                inv.command
            ),
        )
    };
    let window = match inv.args.first() {
        Some(Value::Int(id)) => WindowId::try_from(*id).map_err(|_| bad())?,
        _ => return Err(bad()),
    };
    let axis = match inv.args.get(1) {
        Some(Value::Str(name)) if name == "columns" => Axis::Columns,
        Some(Value::Str(name)) if name == "rows" => Axis::Rows,
        _ => return Err(bad()),
    };
    let rest = &inv.args[2..];
    if rest.len() > numbers {
        return Err(bad());
    }
    let numbers = rest
        .iter()
        .map(|value| match value {
            Value::Int(n) => Ok(*n as f64 / 1e6),
            _ => Err(bad()),
        })
        .collect::<Result<Vec<f64>, WireError>>()?;
    Ok((window, axis, numbers))
}

/// Run another command as part of this one.
fn run_nested(ed: &mut Editor, name: &str, args: Vec<Value>) -> Outcome {
    match ed.run_command_with_args(name, None, args) {
        KeyOutcome::Failed { error, .. } => Err(error),
        _ => Ok(()),
    }
}

impl Editor {
    /// Split the selected window on `side` and select the new window. With a count the new
    /// window is that many lines high or columns wide; without one the split the window is
    /// in is balanced afterwards, as with `evil-auto-balance-windows`.
    fn split_and_select(
        &mut self,
        side: Direction,
        count: Option<usize>,
    ) -> Result<WindowId, WireError> {
        let window = self.selected_window();
        let share = count.and_then(|count| {
            let (lines, columns) = self.window_size(window)?;
            let cells = match side.axis() {
                Axis::Rows => lines,
                Axis::Columns => columns,
            };
            Some(count as f64 / cells as f64)
        });
        let new = self.split_window(window, side, share)?;
        if count.is_none() {
            self.balance_around(new);
        }
        self.select_window(new)?;
        Ok(new)
    }

    /// Select the window `count` places on in cyclic order (negative: back), wrapping.
    fn cycle_window(&mut self, by: i64) -> Outcome {
        let windows = self.windows();
        let at = windows
            .iter()
            .position(|w| *w == self.selected_window())
            .unwrap_or(0) as i64;
        let next = at.saturating_add(by).rem_euclid(windows.len() as i64) as usize;
        self.select_window(windows[next])
    }

    /// `evil-window-next` and `evil-window-prev`: without a count the next or previous
    /// window; with one, the count-th window from the top left, the last one for a count
    /// past the number of windows (evil's `(min count (length (window-list)))`).
    fn nth_or_cycle(&mut self, inv: &Invocation, by: i64) -> Outcome {
        match count_of(inv) {
            None => self.cycle_window(by),
            Some(count) => {
                let windows = self.windows();
                let nth = count.min(windows.len()).saturating_sub(1);
                self.select_window(windows[nth])
            }
        }
    }

    /// Select the window `count` moves in `direction` from the selected one.
    fn move_to_window(&mut self, direction: Direction, count: usize) -> Outcome {
        for _ in 0..count {
            let from = self.selected_window();
            let next = match self.window_in_direction(from, direction) {
                Some(next) => Some(next),
                // No window that way in this frame: the frame that lies that way on the
                // screen, at the window by its near edge (WIN-0018).
                None => self.window_in_other_frame(from, direction),
            };
            let Some(next) = next else {
                return Err(window_error(format!(
                    "No window {} from selected window",
                    direction.name()
                )));
            };
            self.select_window(next)?;
        }
        Ok(())
    }

    /// The window a move in `direction` from `from`, at the edge of its frame, arrives in
    /// in another frame: the frame that lies that way on the screen, level with the
    /// cursor, and its window at the edge the move enters it by.
    fn window_in_other_frame(&self, from: WindowId, direction: Direction) -> Option<WindowId> {
        let frame = self.window_frame(from)?;
        let unit = self.windmove_reference(from, direction)?;
        let across = match direction.axis() {
            Axis::Columns => Axis::Rows,
            Axis::Rows => Axis::Columns,
        };
        let at = self.frame_screen_coordinate(frame, across, unit)?;
        self.frame_in_direction(frame, direction, at)
            .map(|(_, window)| window)
    }

    /// Exchange the selected window with the one in `direction`. The selection goes along.
    fn swap_in_direction(&mut self, direction: Direction) -> Outcome {
        let from = self.selected_window();
        let Some(other) = self.window_in_direction(from, direction) else {
            return Err(window_error(format!(
                "No window {} from selected window",
                direction.name()
            )));
        };
        self.swap_windows(from, other)
    }

    /// What one text line (for [`Axis::Rows`]) or column of the selected window is as a
    /// share of the window area, and how many of them the window has.
    fn cell_share(&self, axis: Axis) -> (f64, usize) {
        let window = self.selected_window();
        let rect = self.window_rect(window).unwrap_or(super::Rect::UNIT);
        let (lines, columns) = self.window_size(window).unwrap_or((1, 1));
        let cells = match axis {
            Axis::Rows => lines,
            Axis::Columns => columns,
        };
        (rect.extent(axis) / cells as f64, cells)
    }

    /// Grow the selected window by `cells` lines or columns (negative: shrink).
    fn resize_by_cells(&mut self, axis: Axis, cells: i64) -> Outcome {
        let (share, _) = self.cell_share(axis);
        self.resize_window(self.selected_window(), axis, cells as f64 * share)
            .map(|_| ())
    }

    /// Make the selected window `count` lines or columns large, or as large as it can be.
    fn resize_to_cells(&mut self, axis: Axis, count: Option<usize>) -> Outcome {
        let (share, cells) = self.cell_share(axis);
        let delta = match count {
            Some(count) => (count as f64 - cells as f64) * share,
            None => 1.0,
        };
        self.resize_window(self.selected_window(), axis, delta)
            .map(|_| ())
    }

    /// The window to show something in "another window": the least recently selected
    /// other window, or, when there is only one, a new one made by splitting it the way
    /// `split-window-sensibly` would (below if it is at least 80 lines high, else to the
    /// right if it is at least 160 columns wide, else below). The second value says whether
    /// the window is new.
    pub fn other_window_for_display(&mut self) -> Result<(WindowId, bool), WireError> {
        let selected = self.selected_window();
        let windows = self.current_windows();
        if let Some(other) = windows.recent.iter().rev().find(|w| **w != selected) {
            return Ok((*other, false));
        }
        let (lines, columns) = self.window_size(selected).unwrap_or((1, 1));
        let side = if lines < 80 && columns >= 160 {
            Direction::Right
        } else {
            Direction::Down
        };
        Ok((self.split_window(selected, side, None)?, true))
    }

    /// Run `act` with another window selected. If it fails, the windows are put back as
    /// they were.
    fn in_other_window(&mut self, act: impl FnOnce(&mut Editor) -> Outcome) -> Outcome {
        let from = self.selected_window();
        let (other, new) = self.other_window_for_display()?;
        self.select_window(other)?;
        let result = act(self);
        if result.is_err() && self.minibuffer().is_none() {
            let _ = self.select_window(from);
            if new {
                let _ = self.delete_window(other);
            }
        }
        result
    }
}

/// Where a direction leads, in words.
fn place(direction: Direction) -> &'static str {
    match direction {
        Direction::Left => "to the left of",
        Direction::Down => "below",
        Direction::Up => "above",
        Direction::Right => "to the right of",
    }
}

const DIRECTIONS: [Direction; 4] = [
    Direction::Left,
    Direction::Down,
    Direction::Up,
    Direction::Right,
];

/// Define the window commands that exist with evil on or off, named as in Emacs, and
/// their keys in the `global` layer.
pub(crate) fn install(ed: &mut Editor) {
    use Direction::{Down, Right};
    use Effect::{External, Local};

    super::prev_buffers::install(ed);

    ed.define_command(
        Command::new(
            "split-window-below",
            Local,
            "Split the selected window in two, one above the other, both showing the same \
             buffer. The selected window stays selected. A count is the height of the upper \
             window in lines. A web page or a PDF stays in the selected window and the other \
             shows the most recently used buffer that no window shows.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-x 2")])
        .run(|ed, inv| emacs_split(ed, inv, Down)),
    );
    ed.define_command(
        Command::new(
            "split-window-right",
            Local,
            "Split the selected window in two, side by side, both showing the same buffer. The \
             selected window stays selected. A count is the width of the left window in columns. \
             A web page or a PDF stays in the selected window and the other shows the most \
             recently used buffer that no window shows.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-x 3")])
        .run(|ed, inv| emacs_split(ed, inv, Right)),
    );
    ed.define_command(
        Command::new(
            "delete-window",
            Local,
            "Remove the selected window; its space goes to a window beside it. The buffer \
             stays. The only window of a workspace cannot be removed.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-x 0")])
        .run(|ed, _| ed.delete_window(ed.selected_window())),
    );
    // Bound by the read-only views that want it (dired's `q`, the vc views'); defined here
    // since several packages bind it.
    ed.define_command(
        Command::new(
            "quit-window",
            Local,
            "Show in the selected window the buffer it showed before. The buffer that was shown \
             stays.",
            here!(),
        )
        .run(|ed, _| ed.quit_window()),
    );
    ed.define_command(
        Command::new(
            "delete-other-windows",
            Local,
            "Make the selected window the only window of the workspace. The buffers stay.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-x 1")])
        .run(|ed, _| ed.delete_other_windows(ed.selected_window())),
    );
    for direction in DIRECTIONS {
        ed.define_command(
            Command::new(
                format!("windmove-{}", direction.name()),
                Local,
                format!(
                    "Select the window {} the selected one; with a count, that many windows \
                     away. Where several windows lie on that side, the one level with the cursor \
                     is taken. Fails at the edge of the window area.",
                    place(direction)
                ),
                here!(),
            )
            .run(move |ed, inv| ed.move_to_window(direction, count_of(inv).unwrap_or(1))),
        );
        ed.define_command(
            Command::new(
                format!("windmove-swap-states-{}", direction.name()),
                Local,
                format!(
                    "Exchange the selected window with the window {} it. The selection moves \
                     with the window's content.",
                    place(direction)
                ),
                here!(),
            )
            .run(move |ed, _| ed.swap_in_direction(direction)),
        );
    }
    ed.define_command(
        Command::new(
            "other-window",
            Local,
            "Select the next window in cyclic order (top left to bottom right); with a count, \
             the window that many places on, or back for a negative count.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-x o")])
        .run(|ed, inv| ed.cycle_window(inv.prefix_arg.unwrap_or(1))),
    );
    ed.define_command(
        Command::new(
            "balance-windows",
            Local,
            "Give the windows equal sizes: the windows of every split share it equally.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-x +")])
        .run(|ed, _| ed.balance_windows(ed.selected_window())),
    );
    ed.define_command(
        Command::new(
            "move-window-edge",
            Local,
            "Move the right edge (columns) or the bottom edge (rows) of a window to a place in \
             the window area, as dragging the border with the mouse does. Arguments: the window, \
             columns or rows, the place in millionths of the window area from its left or top, \
             and optionally the least size a window may be given, in millionths too. Only the \
             windows on the two sides of that border change size.",
            here!(),
        )
        .run(|ed, inv| {
            let (window, axis, numbers) = edge_args(inv, 2)?;
            let Some(position) = numbers.first() else {
                return Err(WireError::new(BAD_INPUT, "move-window-edge needs a place"));
            };
            let min = numbers.get(1).copied().unwrap_or(0.0);
            ed.set_window_edge(window, axis, *position, min).map(|_| ())
        }),
    );
    ed.define_command(
        Command::new(
            "balance-window-edge",
            Local,
            "Give the windows on the two sides of a window's right edge (columns) or bottom \
             edge (rows), and their neighbours in the same split, equal sizes, as \
             double-clicking the border does. Arguments: the window, columns or rows.",
            here!(),
        )
        .run(|ed, inv| {
            let (window, axis, _) = edge_args(inv, 0)?;
            ed.balance_window_edge(window, axis)
        }),
    );
    for (name, key, axis, sign, doc) in [
        (
            "enlarge-window",
            "C-x ^",
            Axis::Rows,
            1i64,
            "Make the selected window a line higher",
        ),
        (
            "shrink-window",
            "",
            Axis::Rows,
            -1,
            "Make the selected window a line lower",
        ),
        (
            "enlarge-window-horizontally",
            "C-x }",
            Axis::Columns,
            1,
            "Make the selected window a column wider",
        ),
        (
            "shrink-window-horizontally",
            "C-x {",
            Axis::Columns,
            -1,
            "Make the selected window a column narrower",
        ),
    ] {
        let bindings: &[(&str, &str)] = if key.is_empty() {
            &[]
        } else {
            &[(GLOBAL_LAYER, key)]
        };
        ed.define_command(
            Command::new(
                name,
                Local,
                format!(
                    "{doc}; with a count, by that many. The space comes from or goes to the \
                     windows beside it."
                ),
                here!(),
            )
            .keys(bindings)
            .run(move |ed, inv| {
                let count = inv.prefix_arg.unwrap_or(1);
                ed.resize_by_cells(axis, count.saturating_mul(sign))
            }),
        );
    }
    ed.define_command(
        Command::new(
            "fit-window-to-buffer",
            Local,
            "Make the selected window just big enough for its buffer: as high as its lines \
             when windows are above or below it, as wide as its widest line when they are \
             beside it. The space comes from or goes to the windows beside it.",
            here!(),
        )
        .run(|ed, _| {
            let window = ed.selected_window();
            let Some(axis) = ed.window_split_axis(window) else {
                return Err(window_error("The window fills the window area"));
            };
            let (_, cells) = ed.cell_share(axis);
            let extent = ed.window_rect(window).map_or(1.0, |r| r.extent(axis));
            let area = (cells as f64 / extent.max(f64::EPSILON)).round() as usize;
            ed.fit_window_to_buffer(window, axis, 1, area).map(|_| ())
        }),
    );
    ed.define_command(
        Command::new(
            "winner-undo",
            Local,
            "Go back to the window configuration (splits, sizes, buffers shown) from before the \
             last command that changed it. Repeating goes further back. This history is the \
             workspace's own; undo does not touch it.",
            here!(),
        )
        .run(|ed, _| ed.winner_undo()),
    );
    ed.define_command(
        Command::new(
            "winner-redo",
            Local,
            "Go forward again to the window configuration winner-undo left.",
            here!(),
        )
        .run(|ed, _| ed.winner_redo()),
    );
    ed.define_command(
        Command::new(
            "find-file-other-window",
            External,
            "Read a file name in the minibuffer and visit the file in another window: the least \
             recently selected other window, or a new one if the workspace has only one. Given \
             a file name as an argument, visits it without asking. Reads the file system.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-x 4 f"), (GLOBAL_LAYER, "C-x 4 C-f")])
        .run(|ed, inv| match string_arg(inv)? {
            Some(answer) => {
                let answer = answer.to_owned();
                ed.in_other_window(move |ed| run_nested(ed, "find-file", vec![Value::Str(answer)]))
            }
            None => ed.prompt_for_path(
                "Find file in other window: ",
                inv.buffer,
                "find-file-other-window",
            ),
        }),
    );
    ed.define_command(
        Command::new(
            "switch-to-buffer-other-window",
            Local,
            "Read the name of a buffer of the current workspace in the minibuffer and show that \
             buffer in another window, which is selected: the least recently selected other \
             window, or a new one if the workspace has only one. Given a name as an argument, \
             does not read one.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-x 4 b")])
        .run(|ed, inv| match string_arg(inv)? {
            Some(name) => {
                let id = ed
                    .find_buffer_here(name)
                    .ok_or_else(|| WireError::new(BAD_INPUT, format!("No buffer named {name}")))?;
                ed.in_other_window(move |ed| ed.switch_to_buffer(id))
            }
            None => {
                let candidates = ed.buffer_candidates(false);
                let action = PromptAction::Command("switch-to-buffer-other-window".to_owned());
                ed.prompt(
                    Prompt::new("Switch to buffer in other window: ", action)
                        .candidates(candidates)
                        .category(crate::minibuffer::Category::Buffers)
                        .require_match(true)
                        .keep_order(),
                )
            }
        }),
    );
    ed.define_command(
        Command::new(
            "find-file-other-frame",
            External,
            "Read a file name in the minibuffer and visit the file in another frame: a new \
             one, as make-frame makes, which shows the file's buffer. Given a file name as an \
             argument, visits it without asking. Reads the file system.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-x 5 f"), (GLOBAL_LAYER, "C-x 5 C-f")])
        .run(|ed, inv| match string_arg(inv)? {
            Some(answer) => {
                let path = ed.expand_path(answer, &ed.default_directory(inv.buffer));
                if let Some(buffer) = ed.find_file_buffer(&path) {
                    return ed.make_frame_showing(buffer).map(|_| ());
                }
                let answer = answer.to_owned();
                ed.make_frame()?;
                run_nested(ed, "find-file", vec![Value::Str(answer)])
            }
            None => ed.prompt_for_path(
                "Find file in other frame: ",
                inv.buffer,
                "find-file-other-frame",
            ),
        }),
    );
    ed.define_command(
        Command::new(
            "switch-to-buffer-other-frame",
            Local,
            "Read the name of a buffer in the minibuffer and show it in another frame: a new \
             one, as make-frame makes, which shows that buffer. Given a name as an argument, \
             does not read one.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-x 5 b")])
        .run(|ed, inv| match string_arg(inv)? {
            Some(name) => {
                let id = ed
                    .find_buffer_here(name)
                    .ok_or_else(|| WireError::new(BAD_INPUT, format!("No buffer named {name}")))?;
                ed.make_frame_showing(id).map(|_| ())
            }
            None => {
                let candidates = ed.buffer_candidates(false);
                let action = PromptAction::Command("switch-to-buffer-other-frame".to_owned());
                ed.prompt(
                    Prompt::new("Switch to buffer in other frame: ", action)
                        .candidates(candidates)
                        .category(crate::minibuffer::Category::Buffers)
                        .require_match(true)
                        .keep_order(),
                )
            }
        }),
    );
}

/// Define evil's window commands. They are defined with evil, like every `evil-` command.
fn install_evil(ed: &mut Editor) {
    use Direction::{Down, Left, Right, Up};
    use Effect::{External, Local};

    ed.define_command(
        Command::new(
            "evil-window-split",
            Local,
            "Split the selected window: a new window below it shows the same buffer and is \
             selected. With a count the new window is that many lines high; without one the \
             windows beside it are given equal sizes. A web page or a PDF goes to the new \
             window and the old one shows the most recently used buffer that no window shows.",
            here!(),
        )
        .run(|ed, inv| ed.split_and_select(Down, count_of(inv)).map(|_| ())),
    );
    ed.define_command(
        Command::new(
            "evil-window-vsplit",
            Local,
            "Split the selected window: a new window to its right shows the same buffer and is \
             selected. With a count the new window is that many columns wide; without one the \
             windows beside it are given equal sizes. A web page or a PDF goes to the new \
             window and the old one shows the most recently used buffer that no window shows.",
            here!(),
        )
        .run(|ed, inv| ed.split_and_select(Right, count_of(inv)).map(|_| ())),
    );
    ed.define_command(
        Command::new(
            "evil-window-new",
            Local,
            "Split the selected window and show a new empty buffer, *new*, in the new window \
             below, which is selected. A count is the new window's height in lines.",
            here!(),
        )
        .run(|ed, inv| {
            let from = ed.selected_window();
            let new = ed.split_and_select(Down, count_of(inv))?;
            let buffer = ed.create_buffer("*new*");
            let shown = ed.switch_to_buffer(buffer);
            if shown.is_err() {
                let _ = ed.select_window(from);
                let _ = ed.delete_window(new);
                let _ = ed.remove_buffer(buffer);
            }
            shown
        }),
    );
    ed.define_command(
        Command::new(
            "evil-window-delete",
            Local,
            "Remove the selected window and give the windows beside it equal sizes. The buffer \
             stays. The only window of a workspace cannot be removed.",
            here!(),
        )
        .run(|ed, _| ed.delete_window_then(ed.selected_window(), true)),
    );
    ed.define_command(
        Command::new(
            "evil-quit",
            External,
            "Remove the selected window (:q). If it is the workspace's only window, quit \
             instead, through save-buffers-kill-terminal, which asks about unsaved changes; \
             from :q! without asking.",
            here!(),
        )
        .run(|ed, inv| {
            // `:q!` quits without asking.
            let call = crate::evil::ex::take_call(ed, inv);
            if ed.window_count() > 1 {
                return ed.delete_window(ed.selected_window());
            }
            if call.bang {
                ed.request_quit();
                return Ok(());
            }
            run_nested(ed, "save-buffers-kill-terminal", Vec::new())
        }),
    );
    for direction in DIRECTIONS {
        ed.define_command(
            Command::new(
                format!("evil-window-{}", direction.name()),
                Local,
                format!(
                    "Select the window {} the selected one; with a count, that many windows \
                     away. Where several windows lie on that side, the one level with the cursor \
                     is taken. Fails at the edge of the window area.",
                    place(direction)
                ),
                here!(),
            )
            .run(move |ed, inv| ed.move_to_window(direction, count_of(inv).unwrap_or(1))),
        );
    }
    ed.define_command(
        Command::new(
            "evil-window-next",
            Local,
            "Select the next window in cyclic order (top left to bottom right), wrapping. With \
             a count, select the count-th window in that order.",
            here!(),
        )
        .run(|ed, inv| ed.nth_or_cycle(inv, 1)),
    );
    ed.define_command(
        Command::new(
            "evil-window-prev",
            Local,
            "Select the previous window in cyclic order, wrapping. With a count, select the \
             count-th window in that order.",
            here!(),
        )
        .run(|ed, inv| ed.nth_or_cycle(inv, -1)),
    );
    ed.define_command(
        Command::new(
            "evil-window-top-left",
            Local,
            "Select the top left window.",
            here!(),
        )
        .run(|ed, _| {
            let first = ed.windows()[0];
            ed.select_window(first)
        }),
    );
    ed.define_command(
        Command::new(
            "evil-window-bottom-right",
            Local,
            "Select the bottom right window.",
            here!(),
        )
        .run(|ed, _| {
            let windows = ed.windows();
            ed.select_window(windows[windows.len() - 1])
        }),
    );
    ed.define_command(
        Command::new(
            "evil-window-mru",
            Local,
            "Select the window that was selected before this one.",
            here!(),
        )
        .run(|ed, _| {
            let selected = ed.selected_window();
            let windows = ed.current_windows();
            match windows.recent.iter().copied().find(|w| *w != selected) {
                Some(last) => ed.select_window(last),
                None => Err(window_error("No other window")),
            }
        }),
    );
    ed.define_command(
        Command::new(
            "evil-window-rotate-downwards",
            Local,
            "Rotate the windows: every window moves to the next place in cyclic order and the \
             last to the first. The places keep their sizes; the selected window stays selected.",
            here!(),
        )
        .run(|ed, _| ed.rotate_windows(true)),
    );
    ed.define_command(
        Command::new(
            "evil-window-rotate-upwards",
            Local,
            "Rotate the windows: every window moves to the previous place in cyclic order and \
             the first to the last. The places keep their sizes; the selected window stays \
             selected.",
            here!(),
        )
        .run(|ed, _| ed.rotate_windows(false)),
    );
    for (name, direction, doc) in [
        (
            "evil-window-move-far-left",
            Left,
            "Move the selected window to the far left, at full height",
        ),
        (
            "evil-window-move-very-bottom",
            Down,
            "Move the selected window to the very bottom, at full width",
        ),
        (
            "evil-window-move-very-top",
            Up,
            "Move the selected window to the very top, at full width",
        ),
        (
            "evil-window-move-far-right",
            Right,
            "Move the selected window to the far right, at full height",
        ),
    ] {
        ed.define_command(
            Command::new(
                name,
                Local,
                format!(
                    "{doc}. The other windows keep their arrangement in the rest, and all \
                     windows are given balanced sizes."
                ),
                here!(),
            )
            .run(move |ed, _| ed.move_window_to_edge(ed.selected_window(), direction)),
        );
    }
    for (name, axis, sign, doc) in [
        (
            "evil-window-increase-height",
            Axis::Rows,
            1i64,
            "Make the selected window a line higher",
        ),
        (
            "evil-window-decrease-height",
            Axis::Rows,
            -1,
            "Make the selected window a line lower",
        ),
        (
            "evil-window-increase-width",
            Axis::Columns,
            1,
            "Make the selected window a column wider",
        ),
        (
            "evil-window-decrease-width",
            Axis::Columns,
            -1,
            "Make the selected window a column narrower",
        ),
    ] {
        ed.define_command(
            Command::new(
                name,
                Local,
                format!(
                    "{doc}; with a count, by that many. The space comes from or goes to the \
                     windows beside it."
                ),
                here!(),
            )
            .run(move |ed, inv| {
                let count = i64::try_from(count_of(inv).unwrap_or(1)).unwrap_or(i64::MAX);
                ed.resize_by_cells(axis, count.saturating_mul(sign))
            }),
        );
    }
    ed.define_command(
        Command::new(
            "evil-window-set-height",
            Local,
            "Make the selected window as high as the count says, in lines; without a count, as \
             high as it can be.",
            here!(),
        )
        .run(|ed, inv| ed.resize_to_cells(Axis::Rows, count_of(inv))),
    );
    ed.define_command(
        Command::new(
            "evil-window-set-width",
            Local,
            "Make the selected window as wide as the count says, in columns; without a count, \
             as wide as it can be.",
            here!(),
        )
        .run(|ed, inv| ed.resize_to_cells(Axis::Columns, count_of(inv))),
    );
}

/// `C-x 2` and `C-x 3`: split without selecting the new window and without balancing.
fn emacs_split(ed: &mut Editor, inv: &Invocation, side: Direction) -> Outcome {
    let window = ed.selected_window();
    // The count is the size of the window that stays, so the new one gets the rest.
    let share = count_of(inv).and_then(|count| {
        let (lines, columns) = ed.window_size(window)?;
        let cells = match side.axis() {
            Axis::Rows => lines,
            Axis::Columns => columns,
        };
        Some(1.0 - count as f64 / cells as f64)
    });
    ed.split_window(window, side, share).map(|_| ())
}

/// evil's window map (evil-maps.el), with the owner's `u` and `U`. `C-S-h` is the same
/// chord as `C-H` here: shift is folded into letters.
const WINDOW_MAP: &[(&str, &str)] = &[
    ("b", "evil-window-bottom-right"),
    ("c", "evil-window-delete"),
    ("h", "evil-window-left"),
    ("H", "evil-window-move-far-left"),
    ("j", "evil-window-down"),
    ("J", "evil-window-move-very-bottom"),
    ("k", "evil-window-up"),
    ("K", "evil-window-move-very-top"),
    ("l", "evil-window-right"),
    ("L", "evil-window-move-far-right"),
    ("n", "evil-window-new"),
    ("o", "delete-other-windows"),
    ("p", "evil-window-mru"),
    ("q", "evil-quit"),
    ("r", "evil-window-rotate-downwards"),
    ("R", "evil-window-rotate-upwards"),
    ("s", "evil-window-split"),
    ("S", "evil-window-split"),
    ("t", "evil-window-top-left"),
    ("v", "evil-window-vsplit"),
    ("w", "evil-window-next"),
    ("W", "evil-window-prev"),
    ("+", "evil-window-increase-height"),
    ("-", "evil-window-decrease-height"),
    ("_", "evil-window-set-height"),
    ("<", "evil-window-decrease-width"),
    (">", "evil-window-increase-width"),
    ("=", "balance-windows"),
    ("|", "evil-window-set-width"),
    ("C-b", "evil-window-bottom-right"),
    ("C-c", "evil-window-delete"),
    ("C-S-h", "evil-window-move-far-left"),
    ("C-S-j", "evil-window-move-very-bottom"),
    ("C-S-k", "evil-window-move-very-top"),
    ("C-S-l", "evil-window-move-far-right"),
    ("C-n", "evil-window-new"),
    ("C-o", "delete-other-windows"),
    ("C-p", "evil-window-mru"),
    ("C-r", "evil-window-rotate-downwards"),
    ("C-S-r", "evil-window-rotate-upwards"),
    ("C-s", "evil-window-split"),
    ("C-S-s", "evil-window-split"),
    ("C-t", "evil-window-top-left"),
    ("C-v", "evil-window-vsplit"),
    ("C-w", "evil-window-next"),
    ("C-S-w", "evil-window-prev"),
    ("C-_", "evil-window-set-height"),
    // The owner's evil.el.
    ("u", "winner-undo"),
    ("U", "winner-redo"),
];

/// Evil's window map, as a keymap of its own (evil's `evil-window-map`): enabled nowhere,
/// reached through `C-w` in motion state and `SPC w` in the leader map, and through any key
/// an init file binds to it (`(keymap-set terminal-insert "C-c w" evil-window-map)`).
pub const EVIL_WINDOW_MAP: &str = "evil-window-map";

/// Define evil's window commands and bind evil's window map under `C-w` (motion state, as in
/// evil) and under `SPC w` (the leader). Called when evil defines its layers.
pub(crate) fn bind_evil(ed: &mut Editor) {
    install_evil(ed);
    // Below the global map: where-is lists `C-w v` before the map's own `v`.
    ed.define_layer(EVIL_WINDOW_MAP, -1);
    for (key, command) in WINDOW_MAP {
        ed.bind_key_str(EVIL_WINDOW_MAP, key, command)
            .expect("window binding is valid");
    }
    for (layer, prefix) in [(EVIL_MOTION_LAYER, "C-w"), (EVIL_LEADER_LAYER, "SPC w")] {
        let keys: edom_protocol::KeySeq = prefix.parse().expect("a key");
        ed.bind_keymap(layer, &keys, EVIL_WINDOW_MAP)
            .expect("the window map's keys are keys");
    }
    // Other keys for moving between windows (M-h/j/k/l, say) are an init file's to bind
    // (decision 0035).
}
