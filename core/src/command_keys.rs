//! Command-C, Command-V, Command-X and Command-A in every buffer, as macOS programs have
//! them. These are edom's defaults (docs/notes/owner-keys.md).
//!
//! - `s-c` copies what is selected (evil's visual selection, of any kind, in a text buffer,
//!   the minibuffer or a terminal's scrollback) to the kill ring, and so to the system
//!   clipboard under its rules ([`crate::clipboard`]), and leaves visual state as `y` does.
//!   With nothing selected it says so and copies nothing.
//! - `s-v` pastes the clipboard: before point in normal state (`P`), over the selection in
//!   visual state (`p`), at the cursor in insert state, the minibuffer and without evil.
//!   In a terminal it goes to the program (`terminal-paste`).
//! - `s-x` cuts what is selected (`d`); with nothing selected it says so and cuts nothing,
//!   as macOS programs do. A terminal's scrollback and read-only buffers are copied instead.
//!   `cut-selection-or-execute-extended-command`, bound to no key, is `M-x` when nothing is
//!   selected, for an init file that wants it on Command-X.
//! - `s-a` selects the whole buffer, as linewise visual state.
//!
//! Without evil, or in insert state, what is selected is the active region (decision 0141):
//! `s-c` is `M-w` on it, `s-x` is `C-w`, and `s-a` is `C-x h`. Web pages keep their own
//! bindings of these keys ([`crate::web`]).

use edom_protocol::{Effect, TxnSource, WireError};

use crate::command::Command;
use crate::command::Invocation;
use crate::editor::{Editor, GLOBAL_LAYER};
use crate::evil::{paste_or_replace, selection_operate, EvilState};
use crate::here;
use crate::terminal::{TERMINAL_INSERT_LAYER, TERMINAL_LAYER};

/// What `s-c` and `s-x` say when nothing is selected.
pub const NOTHING_SELECTED: &str = "Nothing selected";

/// Copy the selection of `inv.buffer`, if there is one; whether there was.
fn copy_selection(ed: &mut Editor, inv: &Invocation) -> Result<bool, WireError> {
    let Some(selection) = ed.selection().filter(|_| ed.current_buffer() == inv.buffer) else {
        return Ok(false);
    };
    if selection.region {
        crate::region::run_inner(ed, "kill-ring-save")?;
        return Ok(true);
    }
    selection_operate(ed, inv, false)?;
    Ok(true)
}

fn read_only(ed: &Editor, inv: &Invocation) -> bool {
    ed.buffer(inv.buffer).is_some_and(|buf| buf.is_read_only())
}

/// Cut the selection of `inv.buffer`, if there is one (copied in a terminal's scrollback and
/// a read-only buffer, saying so); whether there was.
fn cut_selection(ed: &mut Editor, inv: &Invocation) -> Result<bool, WireError> {
    let selected = ed.current_buffer() == inv.buffer && ed.selection().is_some();
    if !selected {
        return Ok(false);
    }
    if ed.is_terminal(inv.buffer) {
        copy_selection(ed, inv)?;
        ed.set_message("Copied: a terminal's scrollback cannot be cut");
        return Ok(true);
    }
    if read_only(ed, inv) {
        copy_selection(ed, inv)?;
        ed.set_message("Buffer is read-only: copied");
        return Ok(true);
    }
    if ed.selection().is_some_and(|s| s.region) {
        crate::region::run_inner(ed, "kill-region")?;
        return Ok(true);
    }
    selection_operate(ed, inv, true)?;
    Ok(true)
}

pub(crate) fn install(ed: &mut Editor) {
    use Effect::{Local, Reversible};
    ed.define_command(
        Command::new(
            "copy-selection",
            Local,
            "Copy what is selected (the visual selection, of any kind) to the kill ring and the \
             system clipboard, and leave visual state, as y does (Command-C). With nothing \
             selected nothing is copied.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "s-c"), (TERMINAL_INSERT_LAYER, "s-c")])
        .run(|ed, inv| {
            if !copy_selection(ed, inv)? {
                ed.set_message(NOTHING_SELECTED);
            }
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "paste-clipboard",
            Reversible,
            "Paste the clipboard (the newest kill): before point in normal state, as P does; over \
             the selection in visual state, as p does; at the cursor in insert state, in the \
             minibuffer and without evil (Command-V). In a terminal, terminal-paste sends it to \
             the program.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "s-v")])
        .run(|ed, inv| {
            if read_only(ed, inv) {
                ed.set_message("Buffer is read-only");
                return Ok(());
            }
            let normal_or_visual = ed.evil_enabled()
                && ed.current_buffer() == inv.buffer
                && matches!(
                    ed.evil_state(),
                    Some(EvilState::Normal | EvilState::Visual { .. } | EvilState::VisualBlock)
                );
            if normal_or_visual {
                return paste_or_replace(ed, inv);
            }
            let Some(text) = ed.take_yank().filter(|text| !text.is_empty()) else {
                ed.set_message("Nothing to paste");
                return Ok(());
            };
            ed.edit(inv.buffer, TxnSource::User, None, |rec| {
                rec.insert(rec.buffer().point(), &text)
            })?;
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "cut-selection",
            Reversible,
            "Cut what is selected to the kill ring and the system clipboard, as d does \
             (Command-X). With nothing selected nothing is cut. A terminal's scrollback and \
             read-only buffers cannot be cut: what is selected there is copied.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "s-x"), (TERMINAL_INSERT_LAYER, "s-x")])
        .run(|ed, inv| {
            if !cut_selection(ed, inv)? {
                ed.set_message(NOTHING_SELECTED);
            }
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "cut-selection-or-execute-extended-command",
            Reversible,
            "Cut what is selected, as cut-selection does; with nothing selected, read a command \
             name and run it, as M-x does. Bound to no key: for an init file that wants M-x on \
             Command-X.",
            here!(),
        )
        .run(|ed, inv| {
            if !cut_selection(ed, inv)? {
                return ed.execute_extended_command(inv.prefix_arg);
            }
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "select-whole-buffer",
            Local,
            "Select the whole buffer, as linewise visual state from the first line to the last \
             (Command-A); without evil, make it the region, as C-x h does.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "s-a")])
        .run(|ed, inv| {
            if ed.current_buffer() != inv.buffer {
                return Ok(());
            }
            if !ed.evil_enabled() {
                let len = ed.buf(inv.buffer)?.len_chars();
                ed.push_mark(inv.buffer, len, true);
                return ed.set_point(inv.buffer, 0);
            }
            // To the last line with text, as G goes: the line break that ends the buffer
            // does not start a line of its own to select.
            let buf = ed.buf(inv.buffer)?;
            let len = buf.len_chars();
            let end = if len > 0 && buf.substring(len - 1, len)? == "\n" {
                len - 1
            } else {
                len
            };
            if ed.evil_state().is_some_and(EvilState::is_visual) {
                ed.evil_set_state(EvilState::Normal);
            }
            ed.set_point(inv.buffer, 0)?;
            ed.evil_set_state(EvilState::Visual { linewise: true });
            ed.set_point(inv.buffer, end)
        }),
    );
    // A terminal sends what is pasted to its program, in every state.
    ed.bind_key_str(TERMINAL_LAYER, "s-v", "terminal-paste")
        .expect("the terminal layer and terminal-paste are defined");
}
