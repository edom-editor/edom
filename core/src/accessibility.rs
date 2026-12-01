//! What a frame exposes to the system's accessibility API (VoiceOver, Zoom's
//! follow-the-cursor): the text around point of the buffer the selected window shows, with
//! its selection and insertion point, the mode line and the echo area as static text, and
//! a secret prompt as a secure field with no value (spec/shell/app.md#R114, #R116 to
//! #R119). The front end hands it to the window's view; this says what it is.
//!
//! Only the lines around point are exposed ([`ACCESSIBLE_LINES`] each way, at most
//! [`ACCESSIBLE_CHARS`] characters), as a terminal application exposes its screen: what is
//! read is where the owner is, and a large buffer costs nothing more per keystroke.

use crate::editor::Editor;

/// Lines exposed on each side of point's.
pub const ACCESSIBLE_LINES: usize = 100;
/// The most characters of the buffer exposed.
pub const ACCESSIBLE_CHARS: usize = 64 * 1024;

/// What the front end exposes of the selected window and the echo area.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AccessibleView {
    /// What the text area is called: the buffer's name.
    pub label: String,
    /// The lines around point.
    pub text: String,
    /// The selection in `text`, in UTF-16 code units: start and length. With no active
    /// region it is the insertion point (length 0).
    pub selection: (usize, usize),
    /// The line of `text` the insertion point is on, from 0.
    pub insertion_line: usize,
    /// What the mode line says.
    pub mode_line: String,
    /// What the echo area says: the message, or an open prompt's question and input.
    pub echo: String,
    /// A prompt is open: `echo` is its question and input, not a message.
    pub prompt: bool,
    /// The open prompt reads a secret: the echo area is a secure field and `echo` holds
    /// only its question, never the input.
    pub echo_secret: bool,
}

fn utf16_len(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

impl Editor {
    // See spec/shell/app.md#R114 to #R119.
    /// What the front end exposes to the accessibility API now ([`AccessibleView`]).
    /// Asked after each change the front end draws; cheap: a bounded slice of the buffer.
    pub fn accessible_view(&self) -> AccessibleView {
        let buffer = self.main_buffer();
        let mut view = AccessibleView {
            label: self.buffer_name(buffer).unwrap_or_default().to_owned(),
            ..AccessibleView::default()
        };
        if let Some(leaf) = self.buffer(buffer) {
            let point = leaf.point().min(leaf.len_chars());
            let line = leaf.line_of(point);
            let first = line.saturating_sub(ACCESSIBLE_LINES);
            let last = (line + ACCESSIBLE_LINES).min(leaf.len_lines().saturating_sub(1));
            let mut start = leaf.line_start(first);
            let mut end = leaf.line_end(last);
            // At most ACCESSIBLE_CHARS, kept around point.
            if end - start > ACCESSIBLE_CHARS {
                let half = ACCESSIBLE_CHARS / 2;
                start = point.saturating_sub(half).max(start);
                end = (start + ACCESSIBLE_CHARS).min(end);
            }
            view.text = leaf.substring(start, end).unwrap_or_default();
            let (from, to) = if self.mark_active(buffer) {
                self.region_bounds(buffer).unwrap_or((point, point))
            } else {
                (point, point)
            };
            let units = |pos: usize| -> usize {
                let pos = pos.clamp(start, end);
                utf16_len(&leaf.substring(start, pos).unwrap_or_default())
            };
            let (a, b) = (units(from), units(to));
            view.selection = (a, b - a);
            view.insertion_line = leaf.line_of(point.clamp(start, end)) - leaf.line_of(start);
        }
        view.mode_line = self
            .mode_line_segments(buffer)
            .into_iter()
            .map(|segment| segment.text.text)
            .collect::<Vec<_>>()
            .join("  ");
        view.prompt = self.minibuffer().is_some();
        match self.minibuffer() {
            Some(prompt) if prompt.is_secret() => {
                view.echo = prompt.prompt().to_owned();
                view.echo_secret = true;
            }
            Some(prompt) => {
                let input = self
                    .buffer(prompt.buffer())
                    .map(|leaf| leaf.text())
                    .unwrap_or_default();
                view.echo = format!("{}{input}", prompt.prompt());
            }
            None => view.echo = self.message().unwrap_or_default().to_owned(),
        }
        view
    }
}
