//! `display-line-numbers-mode` (docs/design/decisions/engine.md, EN-0018): line numbers in a
//! column left of a window's text, as Emacs draws them.
//!
//! A buffer shows numbers when its own mode says so, or, when it says nothing, when
//! `global-display-line-numbers-mode` is on and applies to it: every buffer of text but the
//! minibuffer's input, terminals and pages (Emacs's `display-line-numbers-exempt-modes` are
//! its terminal and shell modes). Turning the global mode on or off sets every buffer, as
//! Emacs's globalized modes do; a buffer's own toggle after that is its own, and the session
//! keeps it where it differs from what the global mode gives.
//!
//! The core decides what a window shows ([`LineNumbers`] on [`crate::WindowView`]): the
//! kind of numbers and their width in digits. The column is the width and a blank on each
//! side, as Emacs pads it, and the window's text is that much narrower: `visual-line-mode`
//! wraps at the window's columns less the column (and visual-fill-column centres its text
//! column in what is left, with the numbers just left of it). The engine draws the numbers.

use std::collections::HashMap;

use edom_protocol::{BufferId, Effect, Value, WireError};

use crate::command::Command;
use crate::command::Invocation;
use crate::editor::Editor;
use crate::here;
use crate::minibuffer::BAD_INPUT;

/// `display-line-numbers-type`: what the numbers count.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum LineNumberType {
    /// Each line's number from 1 (Emacs's `t`).
    #[default]
    Absolute,
    /// Lines from the current line, on the first row of each line.
    Relative,
    /// Screen rows from the cursor's row, on every row: in `visual-line-mode` a wrapped
    /// line's rows are counted one by one.
    Visual,
}

impl LineNumberType {
    /// The name Emacs gives the value: `t`, `relative` or `visual`.
    pub fn name(self) -> &'static str {
        match self {
            LineNumberType::Absolute => "t",
            LineNumberType::Relative => "relative",
            LineNumberType::Visual => "visual",
        }
    }

    /// Read a value: `t`, `absolute`, `relative` or `visual`.
    pub fn parse(text: &str) -> Option<LineNumberType> {
        match text.trim() {
            "t" | "absolute" => Some(LineNumberType::Absolute),
            "relative" => Some(LineNumberType::Relative),
            "visual" => Some(LineNumberType::Visual),
            _ => None,
        }
    }
}

/// What a window shows of its buffer's line numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LineNumbers {
    pub kind: LineNumberType,
    /// Digits the numbers are right-aligned in.
    pub digits: usize,
    /// In the relative kinds, the current line (the cursor's row in `visual`) shows its
    /// own number rather than 0 (`display-line-numbers-current-absolute`).
    pub current_absolute: bool,
}

impl LineNumbers {
    /// The column's width in cells: the digits and a blank on each side, as Emacs pads
    /// them.
    pub fn gutter(&self) -> usize {
        self.digits + 2
    }

    /// The text of a number in the column: right-aligned, a blank on each side.
    pub fn label(&self, number: usize) -> String {
        format!(" {number:>width$} ", width = self.digits)
    }

    /// The number of a screen row. `line` is the row's line, `row` its row in the line;
    /// `current` is the window's point's line; `rows_from_cursor` is the rows between this
    /// row and the cursor's (for `visual`). `None` for a row that shows no number: a
    /// wrapped line's later rows, but in `visual`.
    pub fn number(
        &self,
        line: usize,
        row: usize,
        current: usize,
        rows_from_cursor: usize,
    ) -> Option<usize> {
        match self.kind {
            LineNumberType::Absolute => (row == 0).then_some(line + 1),
            LineNumberType::Relative => (row == 0).then(|| match line.abs_diff(current) {
                0 if self.current_absolute => line + 1,
                n => n,
            }),
            LineNumberType::Visual => Some(match rows_from_cursor {
                0 if self.current_absolute => line + 1,
                n => n,
            }),
        }
    }

    /// Whether the number of that row is in `line-number-current-line`: the current line's
    /// (the cursor's row in `visual`).
    pub fn is_current(
        &self,
        line: usize,
        row: usize,
        current: usize,
        rows_from_cursor: usize,
    ) -> bool {
        match self.kind {
            LineNumberType::Visual => rows_from_cursor == 0,
            _ => row == 0 && line == current,
        }
    }
}

/// Digits of `n`, at least one.
pub fn digits(n: usize) -> usize {
    let mut digits = 1;
    let mut n = n / 10;
    while n > 0 {
        digits += 1;
        n /= 10;
    }
    digits
}

/// Each buffer's own mode and the global mode; the numbers' settings are the registry's.
#[derive(Debug, Default)]
pub(crate) struct LineNumberState {
    /// A buffer's own `display-line-numbers-mode`, where it was set since the global mode
    /// last was.
    buffers: HashMap<BufferId, bool>,
    global: bool,
}

impl Editor {
    /// Whether `buffer` is lines of text that can show numbers: not a terminal, a page or
    /// the minibuffer's input.
    fn line_numbers_apply(&self, buffer: BufferId) -> bool {
        Some(buffer) != self.minibuffer_buffer()
            && !self.is_terminal(buffer)
            && !self.is_rendered(buffer)
            && !self.is_web_page(buffer)
    }

    /// Whether `buffer` shows line numbers: its own `display-line-numbers-mode`, or the
    /// global mode's.
    pub fn display_line_numbers_mode(&self, buffer: BufferId) -> bool {
        self.line_numbers_apply(buffer)
            && self
                .line_numbers
                .buffers
                .get(&buffer)
                .copied()
                .unwrap_or(self.line_numbers.global)
    }

    /// Turn `display-line-numbers-mode` on or off in `buffer`. A terminal, a page and the
    /// minibuffer's input are refused.
    pub fn set_display_line_numbers_mode(
        &mut self,
        buffer: BufferId,
        on: bool,
    ) -> Result<(), WireError> {
        self.buf(buffer)?;
        if on && !self.line_numbers_apply(buffer) {
            return Err(WireError::new(
                "not-text",
                "display-line-numbers-mode is for buffers of text",
            ));
        }
        self.line_numbers.buffers.insert(buffer, on);
        self.wrap_keep_window_starts(buffer, std::iter::empty(), on);
        Ok(())
    }

    /// Whether `global-display-line-numbers-mode` is on.
    pub fn global_display_line_numbers_mode(&self) -> bool {
        self.line_numbers.global
    }

    /// Turn `global-display-line-numbers-mode` on or off: numbers in every buffer of text
    /// (not terminals, pages or the minibuffer's input), and in those made or visited while
    /// it is on. Every buffer's own setting goes, as Emacs's globalized mode sets the mode
    /// in each buffer.
    pub fn set_global_display_line_numbers_mode(&mut self, on: bool) {
        self.line_numbers.global = on;
        let set: Vec<BufferId> = self.line_numbers.buffers.drain().map(|(b, _)| b).collect();
        for buffer in self.buffers() {
            if self.line_numbers_apply(buffer) || set.contains(&buffer) {
                self.wrap_keep_window_starts(buffer, std::iter::empty(), on);
            }
        }
        self.note_session_change();
    }

    /// `display-line-numbers-type`.
    pub fn display_line_numbers_type(&self) -> LineNumberType {
        self.setting_str_in(TYPE, None)
            .and_then(|s| LineNumberType::parse(&s))
            .unwrap_or_default()
    }

    /// The setting `display-line-numbers-type`.
    pub fn set_display_line_numbers_type(&mut self, kind: LineNumberType) {
        let _ = self.set_setting(TYPE, Value::Str(kind.name().to_owned()));
    }

    /// `display-line-numbers-current-absolute`: in the relative kinds the current line
    /// shows its own number (on unless set, as in Emacs).
    pub fn display_line_numbers_current_absolute(&self) -> bool {
        self.setting_bool(CURRENT_ABSOLUTE)
    }

    pub fn set_display_line_numbers_current_absolute(&mut self, on: bool) {
        let _ = self.set_setting(CURRENT_ABSOLUTE, Value::Bool(on));
    }

    /// `display-line-numbers-width-start`: `Some(extra)` sizes the numbers from the
    /// buffer's line count plus `extra`, so that the column does not change as the window
    /// scrolls; `None` from the largest number shown, as Emacs's default does. The setting
    /// is `#t` for `Some(0)`, `#f` for `None`, or the number.
    pub fn display_line_numbers_width_start(&self) -> Option<usize> {
        match self.setting_value(WIDTH_START) {
            Some(Value::Bool(false)) => None,
            Some(Value::Int(n)) => Some(usize::try_from(n).unwrap_or(0)),
            _ => Some(0),
        }
    }

    pub fn set_display_line_numbers_width_start(&mut self, start: Option<usize>) {
        let value = match start {
            None => Value::Bool(false),
            Some(0) => Value::Bool(true),
            Some(n) => Value::Int(i64::try_from(n).unwrap_or(i64::MAX)),
        };
        let _ = self.set_setting(WIDTH_START, value);
    }

    /// What a window of `buffer` `rows` rows high whose lines reach `bottom` (the number
    /// of the last line it can show) shows of its numbers, if any. Relative and visual
    /// numbers count up to the window's rows, which a short buffer's lines may not reach
    /// (a wrapped line's rows in `visual`).
    pub(crate) fn line_numbers_for(
        &self,
        buffer: BufferId,
        bottom: usize,
        rows: usize,
    ) -> Option<LineNumbers> {
        if !self.display_line_numbers_mode(buffer) {
            return None;
        }
        let lines = self.buffer(buffer)?.len_lines();
        let mut largest = match self.display_line_numbers_width_start() {
            Some(extra) => lines.saturating_add(extra),
            None => bottom.clamp(1, lines.max(1)),
        };
        let kind = self.display_line_numbers_type();
        if kind != LineNumberType::Absolute {
            largest = largest.max(rows);
        }
        Some(LineNumbers {
            kind,
            digits: digits(largest),
            current_absolute: self.display_line_numbers_current_absolute(),
        })
    }

    /// The buffer's own setting, for the session: `Some` where it differs from what the
    /// global mode gives.
    pub(crate) fn line_numbers_saved(&self, buffer: BufferId) -> Option<bool> {
        let own = *self.line_numbers.buffers.get(&buffer)?;
        let global = self.line_numbers.global && self.line_numbers_apply(buffer);
        (own != global).then_some(own)
    }

    pub(crate) fn line_numbers_forget_buffer(&mut self, buffer: BufferId) {
        self.line_numbers.buffers.remove(&buffer);
    }
}

/// A mode's argument ([`crate::mode::mode_arg`]): a prefix argument, or from Lisp
/// `(run-command "...-mode" 1)`; none toggles.
fn toggled(inv: &Invocation, on: bool) -> Result<bool, WireError> {
    crate::mode::mode_arg(inv, on)
}

/// The settings.
pub const TYPE: &str = "display-line-numbers-type";
pub const CURRENT_ABSOLUTE: &str = "display-line-numbers-current-absolute";
pub const WIDTH_START: &str = "display-line-numbers-width-start";

/// The width's start changed: windows showing numbers keep their starts.
fn apply_width_start(ed: &mut Editor, _: Option<BufferId>) -> Result<(), WireError> {
    if matches!(ed.setting_value(WIDTH_START), Some(Value::Int(n)) if n < 0) {
        return Err(WireError::new(
            BAD_INPUT,
            "display-line-numbers-width-start takes #t, #f or a number of lines",
        ));
    }
    for buffer in ed.buffers() {
        if ed.display_line_numbers_mode(buffer) {
            ed.wrap_keep_window_starts(buffer, std::iter::empty(), true);
        }
    }
    Ok(())
}

pub(crate) fn install(ed: &mut Editor) {
    use crate::package::SettingKind;
    use crate::settings::spec;
    ed.define_core_setting(
        spec(
            TYPE,
            SettingKind::Choice(&["t", "absolute", "relative", "visual"]),
            Value::Str("t".to_owned()),
            "How lines are numbered: t (or absolute) numbers each line, relative counts lines \
             from the current one, visual counts screen rows from the cursor's (every row of a \
             wrapped line).",
        ),
        None,
    );
    ed.define_core_setting(
        spec(
            CURRENT_ABSOLUTE,
            SettingKind::Bool,
            Value::Bool(true),
            "Whether the current line shows its own number in the relative kinds of \
             display-line-numbers-type, rather than 0.",
        ),
        None,
    );
    ed.define_core_setting(
        spec(
            WIDTH_START,
            SettingKind::Or(&[SettingKind::Int, SettingKind::Bool]),
            Value::Bool(true),
            "How wide line numbers are: #t from the buffer's line count (the default), so \
             that the column keeps its width as the window scrolls; a number, lines added to \
             the count; #f from the largest number shown, as Emacs's default is.",
        ),
        Some(apply_width_start),
    );
    ed.define_mode(
        crate::mode::Mode::new(
            "display-line-numbers-mode",
            "Toggle display-line-numbers-mode in the current buffer: the number of each line \
             in a column left of the text, of the kind display-line-numbers-type says. With a \
             positive prefix argument (or argument) turn it on, with zero or a negative one \
             off.",
            here!(),
        )
        .buffer_state(
            |ed, buffer| ed.display_line_numbers_mode(buffer),
            |ed, buffer, on| ed.set_display_line_numbers_mode(buffer, on),
        )
        .globalized(
            "Toggle display-line-numbers-mode in every buffer of text, and in the buffers made \
             or visited while it is on; terminals, pages and the minibuffer are left out. With \
             a positive prefix argument (or argument) turn it on, with zero or a negative one \
             off. From an init file: (run-command \"global-display-line-numbers-mode\" 1), or \
             (setopt global-display-line-numbers-mode #t).",
            |ed| ed.global_display_line_numbers_mode(),
            |ed, on| {
                ed.set_global_display_line_numbers_mode(on);
                Ok(())
            },
        ),
    )
    .expect("display-line-numbers-mode is a mode");
    ed.define_command(
        Command::new(
            "set-display-line-numbers-type",
            Effect::Local,
            "Set display-line-numbers-type: t (or absolute) numbers each line, relative counts \
             lines from the current one, visual counts screen rows from the cursor's (every row \
             of a wrapped line). Without an argument, read it in the minibuffer. From an init \
             file: (run-command \"set-display-line-numbers-type\" \"relative\").",
            here!(),
        )
        .run(|ed, inv| {
            let set = |ed: &mut Editor, text: &str| -> Result<(), WireError> {
                let kind = LineNumberType::parse(text).ok_or_else(|| {
                    WireError::new(
                        BAD_INPUT,
                        format!("Give t, relative or visual, not {text:?}"),
                    )
                })?;
                ed.set_display_line_numbers_type(kind);
                ed.set_message(format!("display-line-numbers-type set to {}", kind.name()));
                Ok(())
            };
            match inv.args.first() {
                Some(Value::Str(text)) => set(ed, text),
                Some(Value::Bool(true)) => set(ed, "t"),
                Some(other) => Err(WireError::new(
                    BAD_INPUT,
                    format!("Give t, relative or visual, not {other:?}"),
                )),
                None => {
                    let now = ed.display_line_numbers_type().name();
                    let prompt = crate::minibuffer::Prompt::call(
                        format!("display-line-numbers-type (now {now}): "),
                        move |ed, answer| {
                            set(ed, answer)?;
                            Ok(crate::minibuffer::AfterPrompt::Done)
                        },
                    )
                    .candidates(
                        ["t", "relative", "visual"]
                            .into_iter()
                            .map(crate::minibuffer::Candidate::new)
                            .collect(),
                    )
                    .require_match(true);
                    ed.prompt(prompt)
                }
            }
        }),
    );
    ed.define_command(
        Command::new(
            "set-display-line-numbers-current-absolute",
            Effect::Local,
            "Say whether the current line shows its own number in the relative kinds of \
             display-line-numbers-type (yes unless set) or 0: an argument #t, 1 or \"yes\" for \
             its number, #f, 0 or \"no\" for 0; without one, toggle.",
            here!(),
        )
        .run(|ed, inv| {
            let on = toggled(inv, ed.display_line_numbers_current_absolute())?;
            ed.set_display_line_numbers_current_absolute(on);
            ed.set_message(format!(
                "display-line-numbers-current-absolute {}",
                if on { "on" } else { "off" }
            ));
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "set-display-line-numbers-width-start",
            Effect::Local,
            "Say how wide line numbers are: from the buffer's line count (the default), so that \
             the column keeps its width as the window scrolls, or with #f, 0 or \"no\" from the \
             largest number shown, as Emacs's default is. A number above 1 is lines added to the \
             count, as in Emacs. Without an argument, toggle.",
            here!(),
        )
        .run(|ed, inv| {
            let start = match (inv.prefix_arg, inv.args.first()) {
                (None, None) => match ed.display_line_numbers_width_start() {
                    Some(_) => None,
                    None => Some(0),
                },
                (_, Some(Value::Int(n))) if *n > 1 => Some(usize::try_from(*n).unwrap_or(0)),
                _ => toggled(inv, false)?.then_some(0),
            };
            ed.set_display_line_numbers_width_start(start);
            ed.set_message(match start {
                Some(0) => "Line numbers as wide as the buffer's line count".to_owned(),
                Some(n) => format!("Line numbers as wide as the buffer's line count plus {n}"),
                None => "Line numbers as wide as the largest number shown".to_owned(),
            });
            Ok(())
        }),
    );
}
