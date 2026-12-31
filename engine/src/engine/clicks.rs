//! Clicks on the window's own interface (decision 0022): every part of a mode line runs a
//! command, as doom-modeline's segments do, and a mark of the row of workspaces goes to its
//! workspace. The commands run through the session's command path, as a key's would, so
//! undo, describe-key and the Lisp side see nothing new. The part under the pointer has
//! the attribute `hover`, and the front end shows a pointing hand over it.
//!
//! Kept apart from the rest of the engine's mouse handling: [`Engine::click_at`] hands a
//! click here once it found the window's interface under it.

use std::time::Instant;

use edom_core::{BufferId, Editor, EvilState, TerminalLink, Value};
use edom_lisp_host::SessionOutcome;

use super::Engine;
use crate::modeline::ModeLinePart;
use crate::view::Hit;

/// The name a package knows a part the core draws by ([`edom_core::package::service::ModeLineClick`]).
fn part_name(part: ModeLinePart) -> &'static str {
    match part {
        ModeLinePart::State => "state",
        ModeLinePart::Workspace => "workspace",
        ModeLinePart::Bar => "bar",
        ModeLinePart::Name => "name",
        ModeLinePart::Dir => "dir",
        ModeLinePart::Host => "host",
        ModeLinePart::Running => "running",
        ModeLinePart::Waiting => "waiting",
        ModeLinePart::Matches => "matches",
        ModeLinePart::Position => "position",
        ModeLinePart::Crumb(_) => "crumb",
        ModeLinePart::Job => "job",
        ModeLinePart::Awake => "awake",
        ModeLinePart::Mode => "mode",
        ModeLinePart::Segment(name, _) => name,
    }
}

/// The command a click on `part` of the mode line of a window showing `buffer` runs, and
/// its prefix argument. `None` for a part a click does nothing with. A segment's click is
/// its own (decision 0150); a part the core draws runs what a package says for it (dired
/// takes the directory), else the core's command.
pub(crate) fn mode_line_command(
    editor: &Editor,
    buffer: BufferId,
    part: ModeLinePart,
) -> Option<(String, Option<i64>)> {
    if let ModeLinePart::Segment(name, index) = part {
        return editor.mode_line_segment_command(buffer, name, usize::from(index));
    }
    if let Some(command) = editor.packages_mode_line_click(buffer, part_name(part)) {
        return Some(command);
    }
    let command = match part {
        ModeLinePart::State => {
            let normal = editor.evil_state_of(buffer)? == EvilState::Normal;
            match (
                editor.is_terminal(buffer),
                editor.is_web_page(buffer),
                normal,
            ) {
                (true, _, true) => "terminal-insert",
                (true, _, false) => "terminal-normal-state",
                (false, true, true) => "web-insert",
                (false, true, false) => "web-normal",
                (false, false, true) => "evil-insert",
                (false, false, false) => "evil-normal-state",
            }
        }
        ModeLinePart::Workspace => "workspace-switch",
        ModeLinePart::Name => "switch-to-buffer",
        ModeLinePart::Bar => "web-page-info",
        // A file in that directory; dired lists the directory itself.
        ModeLinePart::Dir => "find-file",
        ModeLinePart::Waiting => "terminal-insert",
        ModeLinePart::Matches => "search-next",
        ModeLinePart::Position if editor.is_pdf(buffer) => "pdf-goto-page",
        ModeLinePart::Position => "goto-line",
        ModeLinePart::Crumb(index) => {
            return Some(("breadcrumb-jump".to_owned(), i64::try_from(index + 1).ok()));
        }
        // Says the time left and offers to stop it.
        ModeLinePart::Awake => return Some(("caffeinate-status".to_owned(), Some(4))),
        ModeLinePart::Mode => "describe-mode",
        // What these say is all there is to them.
        ModeLinePart::Host | ModeLinePart::Running | ModeLinePart::Job => return None,
        ModeLinePart::Segment(..) => unreachable!("answered above"),
    };
    Some((command.to_owned(), None))
}

impl Engine {
    /// A click at (`x`, `y`) on the window's interface, after the window under it was
    /// selected: run what the part of the mode line or the mark of the row stands for.
    pub(super) fn click_chrome(
        &mut self,
        x: f32,
        y: f32,
        received: Instant,
    ) -> Option<SessionOutcome> {
        let (command, prefix_arg) = self.click_command_at(x, y)?;
        let outcome = self.session.run_command(&command, prefix_arg);
        self.serve_requests();
        self.sync_which_key(received);
        Some(outcome)
    }

    /// The command a click at (`x`, `y`) of the last frame runs on the window's interface,
    /// and its prefix argument: a part of a mode line's (for the buffer of that mode
    /// line's window). `None` over anything else, or a part a click does nothing with.
    pub fn click_command_at(&self, x: f32, y: f32) -> Option<(String, Option<i64>)> {
        let editor = &self.session.editor;
        let (window, part, _) = self.renderer.mode_line_part_at(x, y)?;
        let buffer = editor.window_buffer(window)?;
        mode_line_command(editor, buffer, part)
    }

    /// The pointer is at (`x`, `y`) of the last frame. Gives the part of a mode line under it, if a click there does something, the attribute `hover`,
    /// and returns whether there is one: a front end shows a pointing hand then. A frame is
    /// due when the highlight moved ([`Engine::needs_redraw`]).
    pub fn hover_at(&mut self, x: f32, y: f32) -> bool {
        let editor = &self.session.editor;
        let target = if editor.minibuffer().is_some() {
            // A click does nothing while a prompt is open.
            None
        } else if let Some((window, part, element)) = self.renderer.mode_line_part_at(x, y) {
            editor
                .window_buffer(window)
                .and_then(|buffer| mode_line_command(editor, buffer, part))
                .map(|_| element)
        } else {
            None
        };
        if self.renderer.set_hover(target) {
            self.redraw = true;
        }
        target.is_some() || self.over_terminal_link(x, y)
    }

    /// What is under (`x`, `y`) of the last frame. A terminal's text is placed by its grid's
    /// cells and the line its view starts at.
    pub(super) fn hit(&mut self, x: f32, y: f32) -> Option<Hit> {
        let hit = self.renderer.hit(&self.session.editor, x, y)?;
        if let Some((buffer, offset, _)) = self.terminal_text_at(x, y) {
            if matches!(hit, Hit::Text { node, .. } if node == buffer) {
                return Some(Hit::Text {
                    node: buffer,
                    offset,
                });
            }
        }
        Some(hit)
    }

    /// The terminal whose grid is under (`x`, `y`), the position of its text there, and
    /// whether a character is there.
    fn terminal_text_at(&self, x: f32, y: f32) -> Option<(BufferId, usize, bool)> {
        let window = self.renderer.window_at(x, y)?;
        let panes = self.renderer.terminal_panes();
        let pane = panes.iter().find(|pane| pane.window == window)?;
        let shown = self.terminals.get(&pane.buffer)?;
        let (cell_w, cell_h) = self.renderer.terminal_cell_size();
        let column = (x - pane.rect.x as f32).max(0.0) / cell_w.max(1) as f32;
        let row = (y - pane.rect.y as f32 + shown.offset).max(0.0) / cell_h.max(1) as f32;
        let top = shown.view.as_ref().map(|view| view.top);
        let cell = (column as usize, row as usize);
        let editor = &self.session.editor;
        let (offset, on_text) = editor.terminal_position_at(pane.buffer, top, cell)?;
        Some((pane.buffer, offset, on_text))
    }

    /// The link of a terminal's text under (`x`, `y`): what a click there opens.
    pub(super) fn terminal_link_under(&self, x: f32, y: f32) -> Option<TerminalLink> {
        let (buffer, offset, _) = self.terminal_text_at(x, y).filter(|at| at.2)?;
        self.session.editor.terminal_url_at(buffer, offset)
    }

    /// Whether the pointer at (`x`, `y`) is over a link of a terminal's text, with nothing
    /// of the interface over it. Looks at the rows around that position only.
    fn over_terminal_link(&mut self, x: f32, y: f32) -> bool {
        self.session.editor.minibuffer().is_none()
            && self
                .terminal_text_at(x, y)
                .filter(|at| at.2)
                .is_some_and(|(buffer, offset, _)| {
                    self.session.editor.terminal_url_under(buffer, offset)
                })
            && matches!(self.hit(x, y), Some(Hit::Text { .. }))
    }

    /// Open the link the main button went down on, if the pointer has not left it: the
    /// address seen at the press, whatever the program has drawn there since.
    pub(super) fn open_pressed_link(&mut self) -> Option<SessionOutcome> {
        let TerminalLink { uri, text } = self.pressed_link.take()?;
        let args = vec![Value::Str(uri), Value::Str(text)];
        let outcome = self
            .session
            .run_command_with_args("terminal-follow-link", args);
        self.serve_requests();
        self.sync_which_key(Instant::now());
        self.redraw = true;
        Some(outcome)
    }

    /// The pointer left the window: nothing is under it.
    pub fn pointer_left(&mut self) {
        if self.renderer.set_hover(None) {
            self.redraw = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every part's command is one the editor has, under the name the click runs.
    // spec: engine/faces-themes#R60
    #[test]
    fn every_part_names_a_command_the_editor_has() {
        let mut editor = edom_dist::editor();
        editor.set_evil(true);
        let buffer = editor.current_buffer();
        let parts = [
            ModeLinePart::State,
            ModeLinePart::Workspace,
            ModeLinePart::Bar,
            ModeLinePart::Name,
            ModeLinePart::Dir,
            ModeLinePart::Host,
            ModeLinePart::Running,
            ModeLinePart::Waiting,
            ModeLinePart::Matches,
            ModeLinePart::Position,
            ModeLinePart::Crumb(2),
            ModeLinePart::Job,
            ModeLinePart::Awake,
            ModeLinePart::Mode,
        ];
        let mut named = 0;
        for part in parts {
            let Some((command, _)) = mode_line_command(&editor, buffer, part) else {
                continue;
            };
            assert!(editor.command(&command).is_some(), "{part:?}: {command}");
            named += 1;
        }
        assert_eq!(
            named, 11,
            "all but the host, the running command and the job"
        );
        assert_eq!(
            mode_line_command(&editor, buffer, ModeLinePart::Crumb(2)),
            Some(("breadcrumb-jump".to_owned(), Some(3)))
        );
        assert_eq!(
            mode_line_command(&editor, buffer, ModeLinePart::Awake),
            Some(("caffeinate-status".to_owned(), Some(4))),
            "it says the time left and offers to stop"
        );
        // Without a package that shows directories (edom-dired takes the directory, checked in
        // a distribution, decision 0182), a file is read there.
        assert_eq!(
            mode_line_command(&editor, buffer, ModeLinePart::Dir),
            Some(("find-file".to_owned(), None))
        );
        // The state's block toggles: normal to insert, anything else to normal.
        assert_eq!(
            mode_line_command(&editor, buffer, ModeLinePart::State),
            Some(("evil-insert".to_owned(), None))
        );
        editor.run_command("evil-insert", None);
        assert_eq!(
            mode_line_command(&editor, buffer, ModeLinePart::State),
            Some(("evil-normal-state".to_owned(), None))
        );
        for command in [
            "terminal-insert",
            "terminal-normal-state",
            "web-insert",
            "web-normal",
        ] {
            assert!(editor.command(command).is_some(), "{command}");
        }
    }

    /// A segment's piece runs the command its segment says, and the commands of every
    /// segment the core and the packages show are the editor's.
    // spec: engine/faces-themes#R59
    #[test]
    fn a_segment_runs_its_own_command() {
        let mut editor = edom_dist::editor();
        let buffer = editor.current_buffer();
        editor
            .activate_input_method(buffer, edom_core::InputMethod::TEX)
            .unwrap();
        let shown = editor.mode_line_segments(buffer);
        let method = shown
            .iter()
            .find(|s| s.name == "input-method")
            .expect("the input method's segment");
        assert_eq!(
            mode_line_command(
                &editor,
                buffer,
                ModeLinePart::Segment(method.name, method.index as u16)
            ),
            Some(("toggle-input-method".to_owned(), None))
        );
        for s in &shown {
            if let Some((command, _)) = &s.text.command {
                assert!(editor.command(command).is_some(), "{}: {command}", s.name);
            }
        }
        assert_eq!(
            mode_line_command(&editor, buffer, ModeLinePart::Segment("no-such", 0)),
            None
        );
    }
}
