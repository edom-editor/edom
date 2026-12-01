//! `evil-mode`, the global minor mode that turns evil on and off at run time (decision 0143,
//! EV-0030).
//!
//! Evil's commands and layers are defined from the start, off ([`Editor::install_evil`]).
//! `evil-mode` turns them on or off as Emacs's global minor modes are: `M-x evil-mode`
//! toggles, a positive argument turns it on, zero or a negative one off; an init file says
//! `(evil-mode -1)` or `(setopt evil-mode #f)`. The front end's `--emacs` sets only its
//! value before the init files run.
//!
//! Turning it on puts every buffer in normal state, and a buffer whose region was active in
//! visual state over the region; turning it off makes a visual selection the active region.

use crate::editor::Editor;
use crate::here;
use crate::mode::Mode;

impl Editor {
    /// Turn evil on or off at run time, the selection carried across: a visual selection
    /// becomes the active region, and an active region a visual selection.
    pub fn evil_mode(&mut self, on: bool) {
        if on == self.evil_enabled() {
            return;
        }
        let visual = if on {
            None
        } else {
            self.selection().filter(|s| !s.region)
        };
        self.set_evil(on);
        self.region_evil_toggled(on, visual);
    }
}

pub(crate) fn install(ed: &mut Editor) {
    let mode = Mode::new(
        "evil-mode",
        "Toggle evil, Vim's modal editing: normal, insert and visual states, operators and \
         text objects, and the SPC leader. With a positive argument turn it on, with zero or a \
         negative one off; (evil-mode -1) in an init file starts edom with Emacs's keys only. \
         Turning it off makes a visual selection the active region; turning it on puts every \
         buffer in normal state.",
        here!(),
    )
    .global()
    .global_state(
        |ed| ed.evil_enabled(),
        |ed, on| {
            ed.evil_mode(on);
            Ok(())
        },
    );
    ed.define_mode(mode).expect("evil-mode is a mode");
}
