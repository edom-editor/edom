//! Small commands of Emacs and of common Emacs configurations (decision 0027): `ignore`,
//! `describe-char`, `rename-buffer`, killing the other buffers, and edom's quit keys. Keys
//! beyond these are an init file's to bind (decision 0035).

use edom_protocol::{BufferId, Effect, Value, WireError};

use crate::command::Command;
use crate::command::Invocation;
use crate::editor::{Editor, GLOBAL_LAYER};
use crate::evil::EVIL_LEADER_LAYER;
use crate::here;
use crate::minibuffer::{AfterPrompt, Prompt, PromptAction, BAD_INPUT};

/// The command that removes buffers after the question about their unsaved changes.
const KILL_BUFFERS_DISCARD: &str = "kill-buffers-discard-changes";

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

/// How Emacs's `single-key-description` writes a character.
fn char_name(c: char) -> String {
    match c {
        '\t' => "TAB".to_owned(),
        '\r' => "RET".to_owned(),
        '\u{1b}' => "ESC".to_owned(),
        ' ' => "SPC".to_owned(),
        '\u{7f}' => "DEL".to_owned(),
        '\0' => "C-@".to_owned(),
        c if (c as u32) < 32 => {
            let letter = char::from_u32(c as u32 + 96).unwrap_or('?');
            format!("C-{letter}")
        }
        c => c.to_string(),
    }
}

impl Editor {
    /// Emacs's `what-cursor-position`: the character after point, its code in decimal,
    /// octal and hex, where point is and its column.
    pub(crate) fn describe_char_text(&self, buffer: BufferId) -> Result<String, WireError> {
        let buf = self.buf(buffer)?;
        let (point, len) = (buf.point(), buf.len_chars());
        let column = point - buf.line_start(buf.line_of(point));
        let percent = (point * 100).checked_div(len).unwrap_or(0);
        let place = format!("point={} of {len} ({percent}%) column={column}", point + 1);
        Ok(match buf.char_at(point) {
            Some(c) => {
                let code = c as u32;
                format!(
                    "Char: {} ({code}, #o{code:o}, #x{code:x}) {place}",
                    char_name(c)
                )
            }
            None => place,
        })
    }

    /// Give `buffer` another name. Refused when another buffer of the current workspace
    /// already has it.
    fn rename_buffer_to(&mut self, buffer: BufferId, name: &str) -> Result<(), WireError> {
        if Some(buffer) == self.minibuffer_buffer() {
            return Err(WireError::new(BAD_INPUT, "The minibuffer keeps its name"));
        }
        if name.is_empty() {
            return Err(WireError::new(BAD_INPUT, "Empty buffer name"));
        }
        if self.buffer_name(buffer) == Some(name) {
            return Ok(());
        }
        if self.find_buffer_here(name).is_some() {
            return Err(WireError::new(
                BAD_INPUT,
                format!("Buffer name `{name}' is in use"),
            ));
        }
        self.buf(buffer)?;
        self.rename_node(buffer, name);
        Ok(())
    }

    /// Remove `ids`, asking first when some have unsaved changes to their files. `place`
    /// ends the message: " in notes", or nothing.
    fn kill_buffers_asking(&mut self, ids: Vec<BufferId>, place: String) -> Result<(), WireError> {
        let unsaved = ids
            .iter()
            .filter(|id| self.holds_unsaved_work(**id))
            .count();
        if unsaved == 0 {
            return self.kill_buffers(&ids, &place);
        }
        let question = match unsaved {
            1 => "1 buffer has unsaved changes; kill anyway?".to_owned(),
            n => format!("{n} buffers have unsaved changes; kill anyway?"),
        };
        self.confirm(&question, move |_| {
            Ok(AfterPrompt::Run {
                command: KILL_BUFFERS_DISCARD.to_owned(),
                prefix_arg: None,
                args: ids.iter().map(|id| Value::Int(*id as i64)).collect(),
            })
        })
    }

    /// Remove the buffers of `ids` that still exist and say how many went.
    fn kill_buffers(&mut self, ids: &[BufferId], place: &str) -> Result<(), WireError> {
        let mut killed = 0;
        for id in ids {
            if self.buffer(*id).is_some() && Some(*id) != self.minibuffer_buffer() {
                self.remove_buffer(*id)?;
                killed += 1;
            }
        }
        let plural = if killed == 1 { "" } else { "s" };
        self.set_message(format!("Killed {killed} buffer{plural}{place}"));
        Ok(())
    }
}

/// Define the commands and bind the global keys.
pub(crate) fn install(ed: &mut Editor) {
    use Effect::{External, Local, Pure};

    ed.define_command(
        Command::new(
            "ignore",
            Pure,
            "Do nothing. An init file may bind a key to it to make that key do nothing (s-q, \
             say, to quit only with C-x C-c).",
            here!(),
        )
        .run(|_, _| Ok(())),
    );
    ed.define_command(
        Command::new(
            "describe-char",
            Pure,
            "Say in the echo area which character is after point: its code in decimal, octal and \
             hex, where point is in the buffer and its column, as what-cursor-position does.",
            here!(),
        )
        .run(|ed, inv| {
            let text = ed.describe_char_text(inv.buffer)?;
            ed.set_message(text);
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "rename-buffer",
            Local,
            "Read a new name for the current buffer in the minibuffer and give it to the buffer. \
             A name another buffer of this workspace has is refused. Given a name as an argument, \
             does not read one.",
            here!(),
        )
        .run(|ed, inv| match string_arg(inv)? {
            Some(name) => ed.rename_buffer_to(inv.buffer, name),
            None => {
                let current = ed.buffer_name(inv.buffer).unwrap_or("").to_owned();
                let action = PromptAction::Command("rename-buffer".to_owned());
                ed.prompt(
                    Prompt::new("Rename buffer (to new name): ", action).initial_input(current),
                )
            }
        }),
    );
    ed.define_command(
        Command::new(
            "kill-other-buffers-in-workspace",
            Local,
            "Remove the current workspace's buffers other than the current one, leaving other \
             workspaces alone; buffers that belong to no workspace stay. Asks first if some \
             have unsaved changes to their files. Removing a buffer cannot be undone.",
            here!(),
        )
        .run(|ed, inv| {
            let workspace = ed.current_workspace();
            let ids: Vec<BufferId> = ed
                .workspace_buffers(workspace)
                .into_iter()
                .filter(|id| *id != inv.buffer)
                .collect();
            let name = ed.workspace_name(workspace).unwrap_or("").to_owned();
            ed.kill_buffers_asking(ids, format!(" in {name}"))
        }),
    );
    ed.define_command(
        Command::new(
            "kill-other-buffers",
            Local,
            "Remove every buffer but the current one, in every workspace. A workspace left \
             without buffers gets a new *scratch*. Asks first if some have unsaved changes to \
             their files. Removing a buffer cannot be undone.",
            here!(),
        )
        .run(|ed, inv| {
            let ids: Vec<BufferId> = ed
                .all_buffers()
                .into_iter()
                .filter(|id| *id != inv.buffer)
                .collect();
            ed.kill_buffers_asking(ids, String::new())
        }),
    );
    ed.define_command(
        Command::new(
            KILL_BUFFERS_DISCARD,
            External,
            "Remove the buffers whose ids are given without asking, discarding any unsaved \
             changes. This cannot be undone, which is why it is declared external although no \
             file changes.",
            here!(),
        )
        .run(|ed, inv| {
            let mut ids = Vec::new();
            for arg in &inv.args {
                match arg {
                    Value::Int(id) => ids.push(BufferId::try_from(*id).unwrap_or(0)),
                    other => {
                        return Err(WireError::new(
                            BAD_INPUT,
                            format!("{KILL_BUFFERS_DISCARD} takes buffer ids, not {other:?}"),
                        ));
                    }
                }
            }
            ed.kill_buffers(&ids, "")
        }),
    );
    // Emacs's quit and macOS's. An init file may make s-q do nothing (`ignore`).
    for (key, command) in [
        ("C-x C-c", "save-buffers-kill-terminal"),
        ("s-q", "save-buffers-kill-terminal"),
    ] {
        ed.bind_key_str(GLOBAL_LAYER, key, command)
            .expect("global binding is valid");
    }
}

/// edom's leader keys for help on modes and themes (doom's `SPC h m` and `SPC h t`).
/// Called when evil defines its layers.
pub(crate) fn bind_evil(ed: &mut Editor) {
    for (key, command) in [("SPC h m", "describe-mode"), ("SPC h t", "load-theme")] {
        ed.bind_key_str(EVIL_LEADER_LAYER, key, command)
            .expect("leader binding is valid");
    }
}
