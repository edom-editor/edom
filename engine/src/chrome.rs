//! The window as a document.
//!
//! edom's own interface (the windows with their mode lines, the which-key panel, the echo
//! area, the minibuffer with its candidates) is a tree of
//! elements, styled by the built-in stylesheet `ui.css` and laid out and painted like any
//! other document. [`Chrome`] owns that tree and keeps it in step with the editor: each
//! frame it writes what the editor now says into the tree (a text here, a class there), and
//! the tree's change journal tells the style and layout engines what to redo. A frame in
//! which nothing the chrome shows has changed changes nothing in the tree.
//!
//! The tree is a detached [`Tree`], not part of the editor's content tree: it is derived
//! state, rebuilt from the editor by any front end's engine, and nothing in it is the user's
//! to undo. See docs/design/decisions/object-model.md.
//!
//! The windows are in [`crate::windows`] and the which-key panel in [`crate::which_key`].
//!
//! Some things here are decided in code rather than in the stylesheet, because they depend
//! on how much fits: how many candidate rows there are (only the rows shown exist as
//! elements), how many rows and columns the which-key panel has, which workspaces the row
//! names when there are many, and whether mode lines are shown at all in a very small
//! window.
//!
//! The row of workspaces is not always there: the current workspace is in every mode line,
//! so the row is shown at the end of the echo line for [`ROW_SHOWN`] after the workspaces
//! changed (another one current, one made, closed, renamed or moved, a terminal of one
//! waiting), as tabspaces and persp-mode do (decision 0022).

use edom_core::{
    BufferId, Editor, Minibuffer, NodeId, Placement, Tree, WindowLayout, WindowView,
    WorkspacePreview,
};

use crate::leaf::one_line;
use crate::text::Metrics;
use std::time::{Duration, Instant};

use crate::view::{
    buffer_list, echo_note, prompt_prefix, set_chrome_text, workspace_list, workspace_row_for,
    ListItem, RowMark,
};
use crate::which_key::{Panel, Shown, MAX_ROWS};
use crate::windows::WindowArea;

/// A mode line's height in lines of text: a band taller than a line, its parts centred.
pub(crate) const MODE_LINE_LINES: f32 = 1.4;

/// A mode line's height in pixels for lines `line_h` high: whole pixels.
pub(crate) fn mode_line_height(line_h: f32) -> f32 {
    (MODE_LINE_LINES * line_h).round()
}

/// How long the row of workspaces stays after they changed.
pub(crate) const ROW_SHOWN: Duration = Duration::from_millis(800);

/// An element with one text leaf in it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Span {
    pub element: NodeId,
    pub text: NodeId,
}

/// What is shown for [`ROW_SHOWN`] after s-h, s-l, s-j or s-k (R88).
enum Transient {
    /// In the rows a prompt's candidates take.
    List(Vec<ListItem>),
    /// The workspaces side by side, as s-h and s-l move along them.
    Row(Vec<RowMark>),
}

/// What the box over the windows holds (R89).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Floating {
    Nothing,
    /// The candidates or the row of workspaces; the echo line is at the bottom.
    List,
    /// The input, and the candidates under it.
    Prompt,
}

/// One candidate row: a cell in each of the two columns.
#[derive(Debug, Clone, Copy)]
struct Row {
    text: Span,
    annotation: Span,
}

/// What the chrome decided for this frame.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct ChromeFrame {
    /// Whether a prompt is open.
    pub prompt: bool,
    /// Candidate rows shown.
    pub shown: usize,
    /// Which match the first row shows.
    pub first: usize,
    /// The row of the selected candidate, among those shown.
    pub selected: Option<usize>,
    /// Whether mode lines have room.
    pub mode_line: bool,
    /// When the clock next changes what a mode line shows: the time a terminal's command
    /// has run, a job's shimmer.
    pub mode_line_due: Option<std::time::Instant>,
}

pub(crate) struct Chrome {
    pub tree: Tree,
    pub window: NodeId,
    /// The window area: the editor's windows.
    pub windows: WindowArea,
    /// The which-key panel.
    pub which: Panel,
    /// Not displayed; its style carries the selection and cursor-text colours.
    pub theme: NodeId,
    candidates: NodeId,
    text_column: NodeId,
    annotation_column: NodeId,
    rows: Vec<Row>,
    /// The row of workspaces after s-h and s-l (R88), and its marks.
    strip: NodeId,
    marks: Vec<Span>,
    /// The workspaces always at the top, when `workspace-preview` is `strip`.
    top_strip: NodeId,
    top_marks: Vec<Span>,
    minibuffer: NodeId,
    /// The box over the windows (R89), and what it holds: the rest is in `minibuffer`.
    float: NodeId,
    floating: Floating,
    /// Keeps the input's place at the bottom while the input is in the box.
    room: NodeId,
    /// The echo area or prompt line.
    pub line: NodeId,
    prompt: Span,
    /// The view of the minibuffer's input.
    pub input: NodeId,
    note: Span,
    /// How many commands had ended at the last frame, to see one end.
    commands_seen: Option<u64>,
    /// Until when the row is shown.
    row_until: Option<Instant>,
    /// The row shown is of the workspace's buffers, not of the workspaces.
    row_of_buffers: bool,
    /// The element with the attribute `hover`: a part of a mode line, a mark of the row.
    hovered: Option<NodeId>,
    /// The prompt the candidate scroll offset belongs to.
    serial: Option<u64>,
    /// First candidate row's index into the matches.
    candidate_top: usize,
    /// How wide the open prompt's box is, in cells: it grows with its candidates and does
    /// not shrink while the prompt is open.
    prompt_cells: usize,
    /// The time the frame is for, as the view's clock says; the system's when it has none.
    pub clock: Option<std::time::Instant>,
    /// Where the top-left window's text is to start from the top, in pixels, when that is
    /// more than the margin (`--corner-pad`, decision 0023).
    pub corner: f32,
}

/// The window's buttons, over the frame's top-left corner, in points.
const BUTTONS_WIDTH: f32 = 78.0;

/// How wide the box of a prompt is at least, in cells, where there is room.
const PROMPT_CELLS: usize = 100;

/// How many cells `text` takes, about: enough to size a box.
fn cells_of(text: &str) -> usize {
    text.chars().map(cells_of_char).sum()
}

/// Two cells for the East Asian wide characters and emoji, one for any other.
fn cells_of_char(c: char) -> usize {
    match c {
        '\u{1100}'..='\u{115f}'
        | '\u{2e80}'..='\u{a4cf}'
        | '\u{ac00}'..='\u{d7a3}'
        | '\u{f900}'..='\u{faff}'
        | '\u{fe30}'..='\u{fe6f}'
        | '\u{ff00}'..='\u{ff60}'
        | '\u{ffe0}'..='\u{ffe6}'
        | '\u{1f300}'..='\u{1faff}'
        | '\u{20000}'..='\u{3fffd}' => 2,
        _ => 1,
    }
}

/// Cut `text` to `cells` cells, the last one "…", if it takes more.
fn cut_to(text: &mut String, cells: usize) {
    if cells_of(text) <= cells {
        return;
    }
    let mut taken = 0;
    let end = text.char_indices().find_map(|(at, c)| {
        taken += cells_of_char(c);
        (taken + 1 > cells).then_some(at)
    });
    text.truncate(end.unwrap_or(0));
    text.push('…');
}

/// How many cells the candidates and their annotations get of `room`, the widest of each
/// being `text` and `note` cells. Where both do not fit, the annotations keep two fifths, or
/// what they need if that is less, so that neither column is pushed out of view.
fn share_cells(text: usize, note: usize, room: usize) -> (usize, usize) {
    if note == 0 || text + note <= room {
        return (text, note);
    }
    let note = note.min((room * 2 / 5).max(room.saturating_sub(text)));
    (room - note, note)
}

/// The style of a box `wanted` wide and `tall`, at `placement` in a frame `width` wide whose
/// windows are between `top` and `bottom`, the last mode line's top edge. The box of a prompt
/// (`grows`) has its top edge at one place, whatever the number of its candidates.
fn place(
    placement: Placement,
    (width, top, bottom): (f32, f32, f32),
    wanted: f32,
    tall: f32,
    grows: bool,
) -> String {
    let across = wanted.min(width * 0.9).round();
    let middle = ((width - across) / 2.0).round();
    let lowest = (bottom - tall).max(top);
    let (x, y, across) = match placement {
        Placement::Bottom | Placement::Above => (0.0, lowest, width),
        Placement::Top => (middle, top, across),
        Placement::Side => {
            let half = (width / 2.0).round();
            (width - half, top, half)
        }
        Placement::Center => {
            let room = bottom - top;
            let from = match grows {
                true => room * 0.2,
                false => (room - tall) / 2.0,
            };
            (middle, (top + from).round().min(lowest).max(top), across)
        }
    };
    format!("left: {x}px; top: {y}px; width: {across}px; height: {tall}px")
}

/// Show `marks` side by side in `strip`, whose class is `base`; without any it is hidden.
fn sync_marks(
    tree: &mut Tree,
    strip: NodeId,
    spans: &mut Vec<Span>,
    base: &str,
    marks: &[RowMark],
) {
    let class = match (marks.is_empty(), base.is_empty()) {
        (false, _) => base.to_owned(),
        (true, true) => "hidden".to_owned(),
        (true, false) => format!("{base} hidden"),
    };
    let set = |tree: &mut Tree, node: NodeId, class: &str| {
        tree.set_attr(node, "class", (!class.is_empty()).then_some(class))
            .expect("an element of this tree");
    };
    set(tree, strip, &class);
    while spans.len() > marks.len() {
        let mark = spans.pop().expect("not empty");
        tree.remove(mark.element).expect("a mark of this tree");
    }
    while spans.len() < marks.len() {
        spans.push(span(tree, strip, "ws", ""));
    }
    for (shown, mark) in spans.iter().zip(marks) {
        set_chrome_text(tree, shown.text, &mark.text);
        let class = match (mark.current, mark.waiting) {
            (true, true) => "current waiting",
            (true, false) => "current",
            (false, true) => "waiting",
            (false, false) => "",
        };
        set(tree, shown.element, class);
    }
}

pub(crate) fn element(
    tree: &mut Tree,
    parent: NodeId,
    name: &str,
    attrs: &[(&str, &str)],
) -> NodeId {
    tree.append_element(parent, name, attrs)
        .expect("the parent is an element of this tree")
}

pub(crate) fn span(tree: &mut Tree, parent: NodeId, name: &str, class: &str) -> Span {
    let attrs: &[(&str, &str)] = if class.is_empty() {
        &[]
    } else {
        &[("class", class)]
    };
    let element = element(tree, parent, name, attrs);
    let text = tree
        .append_text(element, "")
        .expect("the parent is an element of this tree");
    Span { element, text }
}

impl Chrome {
    pub fn new() -> Chrome {
        let mut tree = Tree::detached();
        let t = &mut tree;
        let window = element(t, Tree::ROOT, "window", &[]);
        let top_strip = element(t, window, "workspaces", &[("class", "strip hidden")]);
        let main = element(t, window, "main", &[]);
        let which = Panel::new(t, window);
        let minibuffer = element(t, window, "minibuffer", &[]);
        let candidates = element(t, minibuffer, "candidates", &[("class", "hidden")]);
        let text_column = element(t, candidates, "column", &[("class", "text")]);
        let annotation_column = element(t, candidates, "column", &[("class", "annotation")]);
        let strip = element(t, minibuffer, "workspaces", &[("class", "hidden")]);
        let line = element(t, minibuffer, "line", &[]);
        let prompt = span(t, line, "span", "prompt hidden");
        let input = element(t, line, "view", &[("id", "input"), ("class", "hidden")]);
        let note = span(t, line, "span", "note");
        element(t, line, "spacer", &[]);
        let room = element(t, minibuffer, "room", &[("class", "hidden")]);
        let float = element(t, window, "float", &[("class", "hidden")]);
        let theme = element(t, window, "theme", &[]);
        Chrome {
            tree,
            window,
            windows: WindowArea::new(main),
            which,
            theme,
            candidates,
            text_column,
            annotation_column,
            rows: Vec::new(),
            strip,
            marks: Vec::new(),
            top_strip,
            top_marks: Vec::new(),
            minibuffer,
            float,
            floating: Floating::Nothing,
            room,
            line,
            prompt,
            input,
            note,
            commands_seen: None,
            row_until: None,
            row_of_buffers: false,
            hovered: None,
            serial: None,
            candidate_top: 0,
            prompt_cells: PROMPT_CELLS,
            clock: None,
            corner: 0.0,
        }
    }

    fn class(&mut self, node: NodeId, class: &str) {
        let value = (!class.is_empty()).then_some(class);
        self.tree
            .set_attr(node, "class", value)
            .expect("an element of this tree");
    }

    /// Set the classes of `node` to `base` plus `hidden` if it is not to be shown.
    fn show(&mut self, node: NodeId, base: &str, shown: bool) {
        match (shown, base.is_empty()) {
            (true, _) => self.class(node, base),
            (false, true) => self.class(node, "hidden"),
            (false, false) => self.class(node, &format!("{base} hidden")),
        }
    }

    /// The list of candidates.
    pub fn candidates(&self) -> NodeId {
        self.candidates
    }

    /// The first candidate row's element, for reading back where the rows were drawn.
    pub fn row_cell(&self, row: usize) -> Option<NodeId> {
        self.rows.get(row).map(|r| r.text.element)
    }

    /// The text of each candidate row shown and whether it is drawn selected: a prompt's
    /// matches, or the list after s-h, s-l, s-j or s-k (R88).
    #[cfg(test)]
    pub fn row_texts(&self) -> Vec<(String, bool)> {
        self.rows
            .iter()
            .map(|row| {
                let text = self.tree.text_content(row.text.element);
                let selected = self
                    .tree
                    .element(row.text.element)
                    .and_then(|e| e.attr("class"))
                    .is_some_and(|class| class.split(' ').any(|c| c == "selected"));
                (text, selected)
            })
            .collect()
    }

    /// The annotations of the rows shown.
    #[cfg(test)]
    pub fn annotation_texts(&self) -> Vec<String> {
        let text = |row: &Row| self.tree.text_content(row.annotation.element);
        self.rows.iter().map(text).collect()
    }

    /// The marks of the row of workspaces, if it is shown, and which is the current one.
    #[cfg(test)]
    pub fn strip_texts(&self) -> Vec<(String, bool)> {
        self.marks
            .iter()
            .map(|mark| {
                let current = self
                    .tree
                    .element(mark.element)
                    .and_then(|e| e.attr("class"))
                    .is_some_and(|class| class.split(' ').any(|c| c == "current"));
                (self.tree.text_content(mark.element), current)
            })
            .collect()
    }

    /// The box over the windows, when something is in it (R89).
    pub fn float(&self) -> Option<NodeId> {
        (self.floating != Floating::Nothing).then_some(self.float)
    }

    /// The marks of the workspaces always at the top.
    #[cfg(test)]
    pub fn top_strip_len(&self) -> usize {
        self.top_marks.len()
    }

    /// Take the row as it is for the next frame's starting point: an editor that is
    /// another one does not count as a change.
    pub fn forget_row(&mut self) {
        self.commands_seen = None;
        self.row_until = None;
    }

    /// Give `element` the attribute `hover` and take it from the one that had it. Returns
    /// whether anything changed.
    pub fn set_hover(&mut self, element: Option<NodeId>) -> bool {
        if self.hovered == element {
            return false;
        }
        if let Some(old) = self.hovered.take() {
            // It may have gone with the part or the row it was in.
            let _ = self.tree.set_attr(old, "hover", None);
        }
        if let Some(new) = element {
            if self.tree.set_attr(new, "hover", Some("")).is_ok() {
                self.hovered = Some(new);
            }
        }
        true
    }

    /// Write the editor's state into the tree for a `width` x `height` frame. `layout` is
    /// the editor's window layout and `windows` its windows in order; `which` is what the
    /// which-key panel shows, if it is up.
    #[allow(clippy::too_many_arguments)]
    pub fn sync(
        &mut self,
        editor: &Editor,
        target: crate::view::Target,
        layout: &WindowLayout<'_>,
        windows: &[&WindowView<'_>],
        which: Option<&Shown>,
        width: f32,
        height: f32,
        m: Metrics,
        font_px: f32,
        scale: f32,
    ) -> ChromeFrame {
        let mut frame = ChromeFrame::default();
        let pad = (4.0 * scale).round();
        let gap = scale.round().max(1.0);
        // The workspaces always at the top: beside the window's buttons when those are over
        // the frame, and then as tall as they are.
        let tabs = editor.workspace_preview() == WorkspacePreview::Strip
            && height > 4.0 * (m.line_h + self.corner);
        let strip_height = match tabs {
            true => self.corner.max(m.line_h + pad),
            false => 0.0,
        };
        let strip_start = match self.corner > pad {
            true => (BUTTONS_WIDTH * scale).round(),
            false => pad,
        };
        let style = format!(
            "font-size: {font_px}px; --line: {}px; --mode-line: {}px; --cell: {}px; \
             --pad: {pad}px; --half-pad: {}px; --gap: {gap}px; --strip: {strip_height}px; \
             --strip-start: {strip_start}px; --corner-pad: {}px",
            m.line_h,
            mode_line_height(m.line_h),
            m.cell_w,
            (pad / 2.0).floor(),
            match tabs {
                true => pad,
                false => self.corner.max(pad),
            },
        );
        self.tree
            .set_attr(self.window, "style", Some(&style))
            .expect("an element of this tree");

        // How much fits. The echo line always has its place; the mode line takes a row once
        // a text row is left besides it; candidates take rows while one text row remains.
        let echo_height = (m.line_h + pad).min(height);
        let echo_top = height - echo_height;
        let text_top = (strip_height + pad).min(echo_top);
        let room = echo_top - text_top;
        let fit = (room / m.line_h).floor() as usize;
        // The mode line, taller than a line, comes once a text row is left besides it.
        let mode_h = mode_line_height(m.line_h);
        frame.mode_line = room >= m.line_h + mode_h;
        // The rows for text and candidates besides the mode line.
        let below = match frame.mode_line {
            true => ((room - mode_h) / m.line_h).floor() as usize,
            false => fit,
        };
        // The prompt, and the messages, are the focused frame's (WIN-0018).
        let prompt = editor.minibuffer().filter(|_| target.focused);
        // As many rows as there are matches, up to the rows the setting gives of the text
        // area (decision 0047): the list shrinks to fit, and no match takes no row. A
        // picker's note (why there is nothing) takes one.
        let placed = |placement: Placement| match frame.mode_line {
            true => placement,
            false => Placement::Bottom,
        };
        let prompt_at = placed(editor.prompt_placement());
        let preview_at = placed(editor.preview_placement());
        let which_at = placed(editor.which_key_placement());
        let most = match prompt_at {
            // As tall as the windows, but for the box's own input and edges.
            Placement::Side if prompt.is_some() => below.saturating_sub(3).max(1),
            _ => editor.candidate_rows().rows(fit),
        };
        let wanted = prompt.map_or(0, |p| {
            let note = p.progress().is_some_and(|progress| progress.note.is_some());
            match p.matches().len() {
                0 => usize::from(note),
                n => n.min(most),
            }
        });
        let rows = wanted.min(below.saturating_sub(1));
        frame.prompt = prompt.is_some();

        let now = self.clock.unwrap_or_else(std::time::Instant::now);
        frame.mode_line_due = self.windows.sync(
            &mut self.tree,
            editor,
            target.workspace,
            layout,
            windows,
            frame.mode_line,
            now,
            (width / m.cell_w, pad / m.cell_w),
        );
        // The panel may take a third of the rows, its heading included. When it is hidden
        // this is one comparison.
        let cells = ((width - 2.0 * pad) / m.cell_w).floor().max(1.0) as usize;
        let panel_rows = (fit / 3).saturating_sub(1).min(MAX_ROWS);
        self.which.sync(&mut self.tree, which, cells, panel_rows);
        // On the mode line's top edge, over the windows, or below them.
        let mode_top = echo_top - if frame.mode_line { mode_h } else { 0.0 };
        self.which.place(
            &mut self.tree,
            (which_at == Placement::Above).then_some(height - mode_top),
        );
        // The list after s-h, s-l, s-j or s-k (R88), in the candidates' rows while no prompt
        // is open; the engine comes back when it is to go.
        let selected = windows.iter().find(|w| w.selected).map(|w| w.buffer);
        let list = self.transient_list(editor, target.workspace, selected, now);
        if let Some(until) = self.row_until {
            let due = frame.mode_line_due.map_or(until, |due| due.min(until));
            frame.mode_line_due = Some(due);
        }
        let strip = match &list {
            Some(Transient::Row(marks)) if prompt.is_none() && below > 1 => marks.as_slice(),
            _ => &[],
        };
        let marks_width = strip
            .iter()
            .map(|mark| cells_of(&mark.text) + 4)
            .sum::<usize>();
        let marked = !strip.is_empty();
        sync_marks(&mut self.tree, self.strip, &mut self.marks, "", strip);
        let tabs = match tabs {
            true => workspace_row_for(editor, target.workspace),
            false => Vec::new(),
        };
        sync_marks(
            &mut self.tree,
            self.top_strip,
            &mut self.top_marks,
            "strip",
            &tabs,
        );
        let list_width = match &list {
            Some(Transient::List(list)) => {
                let widest = |f: fn(&ListItem) -> &str| {
                    list.iter().map(|item| cells_of(f(item))).max().unwrap_or(0)
                };
                widest(|item| &item.text) + widest(|item| &item.annotation) + 6
            }
            _ => marks_width + 2,
        };
        match (prompt, list) {
            (Some(prompt), _) => {
                // The widest the list may be, less its paddings and the box's edges.
                let widest = match prompt_at {
                    Placement::Bottom | Placement::Above => width,
                    Placement::Center | Placement::Top => width * 0.9,
                    Placement::Side => width / 2.0,
                };
                let edges = ((2.0 * pad + 2.0 * gap) / m.cell_w).ceil() as usize + 2;
                let room = ((widest / m.cell_w).floor() as usize).saturating_sub(edges);
                self.sync_candidates(editor, prompt, rows, m.line_h, (room, edges), &mut frame);
            }
            (None, Some(Transient::List(list))) => {
                self.serial = None;
                let room = most.min(below.saturating_sub(1));
                self.sync_list(&list, room, m.line_h);
            }
            (None, _) => {
                self.serial = None;
                self.set_rows(0);
                self.show(self.candidates, "", false);
            }
        }

        // The box over the windows, if what is shown goes in one.
        let listed = self.rows.len();
        let shown = listed > 0 || marked;
        let floating = match (prompt.is_some(), prompt_at, preview_at) {
            (true, Placement::Bottom, _) | (false, _, Placement::Bottom) => Floating::Nothing,
            (true, Placement::Above, _) | (false, ..) if shown => Floating::List,
            (true, Placement::Above, _) | (false, ..) => Floating::Nothing,
            (true, ..) => Floating::Prompt,
        };
        self.float_what(floating);
        if floating != Floating::Nothing {
            let edges = 2.0 * gap + 2.0 * (pad / 2.0).floor();
            let rows = listed.max(usize::from(marked)) as f32 * m.line_h;
            let input = match floating {
                Floating::Prompt => echo_height,
                _ => 0.0,
            };
            let place = place(
                match prompt.is_some() {
                    true => prompt_at,
                    false => preview_at,
                },
                (width, strip_height + pad, mode_top),
                match prompt.is_some() {
                    true => self.prompt_cells as f32 * m.cell_w,
                    false => list_width as f32 * m.cell_w,
                },
                rows + input + edges,
                prompt.is_some(),
            );
            self.tree
                .set_attr(self.float, "style", Some(&place))
                .expect("an element of this tree");
        }

        // The bottom line: a prompt and its input, then the keys of an unfinished command or
        // the last message, and at the end the row of workspaces for a moment after they
        // changed.
        let note = match target.focused {
            true => echo_note(editor),
            false => String::new(),
        };
        match prompt {
            Some(prompt) => {
                set_chrome_text(&mut self.tree, self.prompt.text, &prompt_prefix(prompt));
                let note = match note.is_empty() {
                    true => String::new(),
                    false => format!("  [{note}]"),
                };
                set_chrome_text(&mut self.tree, self.note.text, &note);
            }
            None => {
                set_chrome_text(&mut self.tree, self.note.text, &note);
            }
        }
        self.show(self.prompt.element, "prompt", frame.prompt);
        self.show(self.input, "", frame.prompt);
        frame
    }

    /// The list at `now`, shown for [`ROW_SHOWN`] after a change, in the rows a prompt's
    /// candidates take (R88): of the workspaces after they change (s-h, s-l), or of the
    /// workspace's buffers after the selected window, showing `buffer`, showed another of
    /// them (s-j, s-k). `None` while nothing is shown. How the workspaces are shown, if at
    /// all, is the setting `workspace-preview`'s.
    fn transient_list(
        &mut self,
        editor: &Editor,
        workspace: NodeId,
        buffer: Option<BufferId>,
        now: Instant,
    ) -> Option<Transient> {
        // Only after the commands of s-h, s-l, s-j and s-k (and s-H, s-L, which make a
        // workspace): no other change of buffer or window brings it up.
        let ended = editor.commands_ended();
        if self.commands_seen.is_some_and(|seen| seen != ended) {
            match editor.last_command() {
                Some(
                    "next-buffer"
                    | "previous-buffer"
                    | "workspace-next-buffer"
                    | "workspace-previous-buffer",
                ) => {
                    self.row_until = Some(now + ROW_SHOWN);
                    self.row_of_buffers = true;
                }
                Some(
                    "workspace-left" | "workspace-right" | "workspace-new" | "workspace-new-left",
                ) => {
                    self.row_until = Some(now + ROW_SHOWN);
                    self.row_of_buffers = false;
                }
                _ => {}
            }
        }
        self.commands_seen = Some(ended);
        if !self.row_until.is_some_and(|until| now < until) {
            self.row_until = None;
            return None;
        }
        Some(match (self.row_of_buffers, buffer) {
            (true, Some(buffer)) => Transient::List(buffer_list(editor, workspace, buffer)),
            _ => match editor.workspace_preview() {
                WorkspacePreview::Row => Transient::Row(workspace_row_for(editor, workspace)),
                WorkspacePreview::List => Transient::List(workspace_list(editor, workspace)),
                WorkspacePreview::Strip | WorkspacePreview::None => {
                    self.row_until = None;
                    return None;
                }
            },
        })
    }

    /// Move the candidates, the row of workspaces and the input into the box over the
    /// windows or back below them, as `what` says, if they are not there already.
    fn float_what(&mut self, what: Floating) {
        self.show(self.float, "", what != Floating::Nothing);
        self.show(self.room, "", what == Floating::Prompt);
        if self.floating == what {
            return;
        }
        self.floating = what;
        let lists = match what {
            Floating::Nothing => self.minibuffer,
            _ => self.float,
        };
        let line = match what {
            Floating::Prompt => self.float,
            _ => self.minibuffer,
        };
        // The input comes first in the box, and last at the bottom.
        let order = match what {
            Floating::Prompt => [
                (self.line, line),
                (self.candidates, lists),
                (self.strip, lists),
            ],
            _ => [
                (self.candidates, lists),
                (self.strip, lists),
                (self.line, line),
            ],
        };
        for (node, parent) in order {
            self.tree
                .move_node(node, parent, usize::MAX)
                .expect("elements of this tree");
        }
    }

    /// Fill `rows` candidate rows with `list`, the current item among them, drawn as the
    /// selected candidate is.
    fn sync_list(&mut self, list: &[ListItem], rows: usize, line_h: f32) {
        let rows = rows.min(list.len());
        self.show(self.candidates, "", rows > 0);
        let height = format!("height: {}px", rows as f32 * line_h);
        self.tree
            .set_attr(self.candidates, "style", Some(&height))
            .expect("an element of this tree");
        let here = list.iter().position(|item| item.current).unwrap_or(0);
        let first = here
            .saturating_sub(rows / 2)
            .min(list.len().saturating_sub(rows));
        self.set_rows(rows);
        for (index, item) in list.iter().skip(first).take(rows).enumerate() {
            let row = self.rows[index];
            set_chrome_text(&mut self.tree, row.text.text, &item.text);
            set_chrome_text(&mut self.tree, row.annotation.text, &item.annotation);
            let class = if item.current { "selected" } else { "" };
            self.class(row.text.element, class);
            self.class(row.annotation.element, class);
        }
    }

    /// Make there be exactly `count` candidate rows.
    fn set_rows(&mut self, count: usize) {
        while self.rows.len() > count {
            let row = self.rows.pop().expect("not empty");
            for cell in [row.text.element, row.annotation.element] {
                self.tree.remove(cell).expect("a cell of this tree");
            }
        }
        while self.rows.len() < count {
            let text = span(&mut self.tree, self.text_column, "cell", "");
            let annotation = span(&mut self.tree, self.annotation_column, "cell", "");
            self.rows.push(Row { text, annotation });
        }
    }

    /// The list scrolled by `by` matches (positive: towards the end). Move the rows that
    /// scrolled out to the other end, so the rows that stay keep their elements and, if the
    /// matches are the same, their text: scrolling by one row then changes one row.
    fn rotate_rows(&mut self, by: i64, shown: usize) {
        let count = self.rows.len();
        let steps = by.unsigned_abs() as usize;
        if by == 0 || count != shown || steps >= count {
            return;
        }
        for _ in 0..steps {
            let (row, index) = if by > 0 {
                (self.rows.remove(0), usize::MAX)
            } else {
                (self.rows.pop().expect("not empty"), 0)
            };
            let moves = [
                (row.text.element, self.text_column),
                (row.annotation.element, self.annotation_column),
            ];
            for (cell, column) in moves {
                self.tree
                    .move_node(cell, column, index)
                    .expect("a cell and its column");
            }
            if by > 0 {
                self.rows.push(row);
            } else {
                self.rows.insert(0, row);
            }
        }
    }

    /// Fill the candidate rows: the window of matches around the selected one. Only the rows
    /// shown exist.
    fn sync_candidates(
        &mut self,
        editor: &Editor,
        prompt: &Minibuffer,
        rows: usize,
        line_h: f32,
        (room, edges): (usize, usize),
        frame: &mut ChromeFrame,
    ) {
        if self.serial != Some(prompt.serial()) {
            self.serial = Some(prompt.serial());
            self.candidate_top = 0;
            self.prompt_cells = PROMPT_CELLS;
        }
        let total = prompt.matches().len();
        let old_top = self.candidate_top;
        // Scroll with the selection.
        if let Some(selected) = prompt.selected() {
            if selected < self.candidate_top {
                self.candidate_top = selected;
            } else if selected >= self.candidate_top + rows {
                self.candidate_top = (selected + 1).saturating_sub(rows);
            }
        }
        self.candidate_top = self.candidate_top.min(total.saturating_sub(rows));
        frame.first = self.candidate_top;
        self.show(self.candidates, "", rows > 0);
        let height = format!("height: {}px", rows as f32 * line_h);
        self.tree
            .set_attr(self.candidates, "style", Some(&height))
            .expect("an element of this tree");
        if rows > 0 && total == 0 {
            self.set_rows(1);
            let row = self.rows[0];
            // A picker says why there is nothing.
            let none = prompt
                .progress()
                .and_then(|progress| progress.note.as_deref())
                .map(|note| one_line(note).into_owned())
                .unwrap_or_default();
            set_chrome_text(&mut self.tree, row.text.text, &none);
            set_chrome_text(&mut self.tree, row.annotation.text, "");
            self.class(row.text.element, "none");
            self.class(row.annotation.element, "");
            return;
        }
        let shown = rows.min(total - self.candidate_top.min(total));
        self.rotate_rows(self.candidate_top as i64 - old_top as i64, shown);
        self.set_rows(shown);
        frame.shown = shown;
        // The annotation of a row shown, worked out now and kept by the editor while the
        // prompt is open: the rows not shown cost nothing (decision 0058).
        let top = self.candidate_top;
        let mut cells: Vec<(String, String)> = (top..top + shown)
            .map(|number| match prompt.matched(number) {
                Some(candidate) => (
                    one_line(&candidate.text).into_owned(),
                    editor
                        .candidate_annotation(number)
                        .map(|a| one_line(&a).into_owned())
                        .unwrap_or_default(),
                ),
                None => (String::new(), String::new()),
            })
            .collect();
        let text = cells.iter().map(|c| cells_of(&c.0)).max().unwrap_or(0);
        let note = cells.iter().map(|c| cells_of(&c.1)).max().unwrap_or(0);
        self.prompt_cells = self.prompt_cells.max(text + note + edges);
        let (text_room, note_room) = share_cells(text, note, room);
        for (index, (text, annotation)) in cells.iter_mut().enumerate() {
            let row = self.rows[index];
            let number = top + index;
            cut_to(text, text_room);
            cut_to(annotation, note_room);
            set_chrome_text(&mut self.tree, row.text.text, text);
            set_chrome_text(&mut self.tree, row.annotation.text, annotation);
            let selected = prompt.selected() == Some(number);
            if selected {
                frame.selected = Some(index);
            }
            let class = if selected { "selected" } else { "" };
            self.class(row.text.element, class);
            self.class(row.annotation.element, class);
        }
    }
}
