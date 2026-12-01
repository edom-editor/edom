//! Hard wrapping: `auto-fill-mode`, `fill-paragraph` and the fill column
//! (docs/design/decisions/evil.md, EV-0022).
//!
//! Filling breaks lines at blanks so that no line is longer than the buffer's fill column
//! (70 unless set, as in Emacs), and joins short ones. A line's fill prefix is kept: its
//! indentation, a line comment's start (`// `, `# `, `;; `, `-- `, `% `), and in prose (Markdown,
//! Typst, text) a list item's marker, whose continuation lines are indented to the item's
//! text. While `auto-fill-mode` is on, typing a space or a newline after the fill column
//! breaks the line there; the break is part of the edit of the key that typed it, so undo
//! takes both back together.

use std::collections::HashMap;

use edom_protocol::{BufferId, Effect, TxnSource, Value, WireError};

use crate::command::Command;
use crate::editor::Editor;
use crate::here;
use crate::wrap::char_cells;

/// The fill column of a buffer nobody set one for, as Emacs's default.
pub const DEFAULT_FILL_COLUMN: usize = 70;

/// Line comment starts tried in a buffer with no known comment syntax.
const ANY_COMMENT: [&str; 5] = ["//", "#", ";", "--", "%"];

/// What one buffer has of the fill modes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct BufferFill {
    pub(crate) auto: bool,
}

/// The fill state of every buffer that has some.
#[derive(Debug, Default)]
pub(crate) struct FillState {
    pub(crate) buffers: HashMap<BufferId, BufferFill>,
}

/// How a line of a buffer starts, for filling: the first so many characters are its prefix,
/// and a line continuing it starts with `rest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Prefix {
    /// Characters of the line that are its prefix.
    pub(crate) len: usize,
    /// The prefix of the lines that continue it.
    pub(crate) rest: String,
    /// Whether the prefix has a comment start in it.
    pub(crate) comment: bool,
    /// Whether the line starts a list item.
    pub(crate) item: bool,
}

/// What decides a buffer's fill prefixes.
#[derive(Debug, Clone)]
pub(crate) struct PrefixRules {
    /// The line comment starts to recognise.
    comments: Vec<String>,
    /// Whether list items continue indented (prose).
    lists: bool,
}

fn cells(text: &str) -> usize {
    let mut col = 0;
    for c in text.chars() {
        col += if c == '\t' {
            crate::wrap::TAB_WIDTH - col % crate::wrap::TAB_WIDTH
        } else {
            char_cells(c)
        };
    }
    col
}

fn is_blank(c: char) -> bool {
    c == ' ' || c == '\t'
}

/// `line` justified to `column`, as `fill-paragraph` with a prefix argument does (Emacs's
/// `full` justification): spaces added to the gaps between its words after its first
/// `prefix` characters, as evenly as they go, the leftmost gaps taking one more. A line
/// with no gap, or that reaches the column already, is kept.
fn justify_line(line: &str, prefix: usize, column: usize) -> String {
    let width = cells(line);
    if width >= column {
        return line.to_owned();
    }
    let chars: Vec<char> = line.chars().collect();
    let head: String = chars[..prefix.min(chars.len())].iter().collect();
    let body = &chars[prefix.min(chars.len())..];
    // The body's words and the blanks between them.
    let mut words: Vec<String> = Vec::new();
    let mut gaps: Vec<String> = Vec::new();
    let mut i = 0;
    while i < body.len() && is_blank(body[i]) {
        i += 1;
    }
    let lead: String = body[..i].iter().collect();
    while i < body.len() {
        let from = i;
        while i < body.len() && !is_blank(body[i]) {
            i += 1;
        }
        words.push(body[from..i].iter().collect());
        let from = i;
        while i < body.len() && is_blank(body[i]) {
            i += 1;
        }
        if i < body.len() {
            gaps.push(body[from..i].iter().collect());
        }
    }
    if gaps.is_empty() {
        return line.to_owned();
    }
    let extra = column - width;
    let (each, more) = (extra / gaps.len(), extra % gaps.len());
    let mut out = head;
    out.push_str(&lead);
    for (n, word) in words.iter().enumerate() {
        out.push_str(word);
        if let Some(gap) = gaps.get(n) {
            out.push_str(gap);
            out.push_str(&" ".repeat(each + usize::from(n < more)));
        }
    }
    out
}

impl PrefixRules {
    /// The fill prefix of `line`.
    pub(crate) fn of(&self, line: &str) -> Prefix {
        let chars: Vec<char> = line.chars().collect();
        let indent = chars.iter().take_while(|c| is_blank(**c)).count();
        let rest: String = chars[indent..].iter().collect();
        for start in &self.comments {
            if !rest.starts_with(start.as_str()) {
                continue;
            }
            let last = start.chars().last().unwrap_or(' ');
            let mut n = indent + start.chars().count();
            // `;;`, `///`, `//!`, `##`, `---`: more of the same start the same comment.
            while n < chars.len() && (chars[n] == last || chars[n] == '!') {
                n += 1;
            }
            while n < chars.len() && is_blank(chars[n]) {
                n += 1;
            }
            return Prefix {
                len: n,
                rest: chars[..n].iter().collect(),
                comment: true,
                item: false,
            };
        }
        if self.lists {
            if let Some(marker) = list_marker(&rest) {
                let n = indent + marker;
                let width = cells(&chars[..n].iter().collect::<String>());
                return Prefix {
                    len: n,
                    rest: " ".repeat(width),
                    comment: false,
                    item: true,
                };
            }
        }
        Prefix {
            len: indent,
            rest: chars[..indent].iter().collect(),
            comment: false,
            item: false,
        }
    }
}

/// The characters of a list item's marker and the blanks after it at the start of `text`:
/// `- `, `* `, `+ `, `1. `, `2) `.
fn list_marker(text: &str) -> Option<usize> {
    let chars: Vec<char> = text.chars().collect();
    let digits = chars.iter().take_while(|c| c.is_ascii_digit()).count();
    let n = match (digits, chars.first()) {
        (0, Some('-' | '*' | '+')) => 1,
        (1..=9, _) if matches!(chars.get(digits), Some('.' | ')')) => digits + 1,
        _ => return None,
    };
    let blanks = chars[n..].iter().take_while(|c| is_blank(**c)).count();
    (blanks > 0 && n + blanks < chars.len()).then_some(n + blanks)
}

/// Whether a line is blank for filling: nothing but blanks after its prefix.
fn is_blank_line(line: &str, prefix: &Prefix) -> bool {
    line.chars().skip(prefix.len).all(is_blank)
}

/// Whether `word` ends a sentence: `.`, `?` or `!`, perhaps before closing quotes or
/// brackets.
fn ends_sentence(word: &str) -> bool {
    let trimmed = word.trim_end_matches(['"', '\'', ')', ']', '\u{201d}', '\u{2019}']);
    trimmed.ends_with(['.', '?', '!'])
}

/// One paragraph's lines filled at `column`: the first line's prefix, then the words packed
/// with one blank between them, two after the end of a sentence that had two or ended a
/// line (`sentence-end-double-space`, on in Emacs), each later line starting with `rest`.
pub(crate) fn fill_paragraph_lines(
    lines: &[String],
    rules: &PrefixRules,
    column: usize,
) -> Vec<String> {
    let Some(first) = lines.first() else {
        return Vec::new();
    };
    let head = rules.of(first);
    let first_prefix: String = first.chars().take(head.len).collect();
    let rest = match lines.get(1) {
        // The second line says how the others start, as Emacs's adaptive fill does, unless
        // it would make a comment of text or the other way round.
        Some(second) => {
            let p = rules.of(second);
            if p.comment == head.comment && !p.item {
                second.chars().take(p.len).collect()
            } else {
                head.rest.clone()
            }
        }
        None => head.rest.clone(),
    };
    // The words, each with whether two blanks may follow it if it ends a sentence.
    let mut words: Vec<(String, bool)> = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let skip = if i == 0 { head.len } else { rules.of(line).len };
        let body: Vec<char> = line.chars().skip(skip).collect();
        let mut i = 0;
        while i < body.len() {
            if is_blank(body[i]) {
                i += 1;
                continue;
            }
            let from = i;
            while i < body.len() && !is_blank(body[i]) {
                i += 1;
            }
            let word: String = body[from..i].iter().collect();
            let gap = i;
            while i < body.len() && is_blank(body[i]) {
                i += 1;
            }
            // The end of a line counts as two blanks.
            words.push((word, i - gap >= 2 || i >= body.len()));
        }
    }
    let mut out: Vec<String> = Vec::new();
    let mut line = first_prefix.clone();
    let mut col = cells(&line);
    let mut empty = true;
    let mut two = false;
    for (word, wide) in words {
        let sep = match (empty, two) {
            (true, _) => 0,
            (false, true) => 2,
            (false, false) => 1,
        };
        let w = cells(&word);
        if !empty && col + sep + w > column {
            out.push(line.trim_end().to_owned());
            line = rest.clone();
            col = cells(&line);
            line.push_str(&word);
            col += w;
        } else {
            line.push_str(&" ".repeat(sep));
            line.push_str(&word);
            col += sep + w;
        }
        empty = false;
        two = wide && ends_sentence(&word);
    }
    if !empty || out.is_empty() {
        out.push(line.trim_end().to_owned());
    }
    out
}

impl Editor {
    /// The column `buffer` is filled at: the setting `fill-column`, the buffer's own or the
    /// global one.
    pub fn fill_column(&self, buffer: BufferId) -> usize {
        self.setting_int_in(FILL_COLUMN, Some(buffer))
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(DEFAULT_FILL_COLUMN)
            .max(1)
    }

    /// `buffer`'s own fill column, if it has one.
    pub(crate) fn own_fill_column(&self, buffer: BufferId) -> Option<usize> {
        self.setting_is_local(FILL_COLUMN, buffer)
            .then(|| self.fill_column(buffer))
    }

    /// Set the column `buffer` is filled at (its own `fill-column`); `None` goes back to the
    /// global one.
    pub fn set_fill_column(&mut self, buffer: BufferId, column: Option<usize>) {
        let value = column.map_or_else(Value::nil, |c| {
            Value::Int(i64::try_from(c.clamp(1, FILL_COLUMN_MAX)).unwrap_or(1))
        });
        let _ = self.set_setting_local(FILL_COLUMN, buffer, value);
    }

    /// Whether `auto-fill-mode` is on in `buffer`.
    pub fn auto_fill(&self, buffer: BufferId) -> bool {
        self.fill.buffers.get(&buffer).is_some_and(|f| f.auto)
    }

    /// Turn `auto-fill-mode` on or off in `buffer`.
    pub fn set_auto_fill(&mut self, buffer: BufferId, on: bool) {
        self.fill.buffers.entry(buffer).or_default().auto = on;
        self.note_session_change();
    }

    pub(crate) fn fill_forget_buffer(&mut self, buffer: BufferId) {
        self.fill.buffers.remove(&buffer);
    }

    /// The rules for the fill prefixes of `buffer`'s lines: its line comments, or the
    /// common ones when its comment syntax is not known (none when its comments are
    /// blocks), and list items in prose.
    pub(crate) fn prefix_rules(&self, buffer: BufferId) -> PrefixRules {
        let comments = match self.comment_syntax(buffer) {
            Some(syntax) if syntax.end.is_empty() => vec![syntax.start],
            Some(_) => Vec::new(),
            None => ANY_COMMENT.iter().map(|s| (*s).to_owned()).collect(),
        };
        PrefixRules {
            comments,
            lists: self.is_prose(buffer),
        }
    }

    /// After a typed space or newline (`newline`): if `auto-fill-mode` is on and the line
    /// it ended reaches past the fill column, break that line at the last blank that leaves
    /// it within the column (or the first blank, if the first word alone is too long), and
    /// the new line too while it is too long. Part of the typing's own undo step.
    pub(crate) fn auto_fill_after(&mut self, buffer: BufferId, newline: bool) {
        if !self.auto_fill(buffer) {
            return;
        }
        let column = self.fill_column(buffer);
        let rules = self.prefix_rules(buffer);
        let Some(buf) = self.buffer(buffer) else {
            return;
        };
        let point = buf.point();
        let mut line = buf.line_of(point);
        if newline {
            if line == 0 {
                return;
            }
            line -= 1;
        }
        // Each break makes a line that may still be too long; a line is never longer than
        // its text, so this ends.
        for _ in 0..1000 {
            let Some(buf) = self.buffer(buffer) else {
                return;
            };
            let start = buf.line_start(line);
            let end = buf.line_end(line);
            let upto = match newline {
                true => end,
                false => buf.point().clamp(start, end),
            } - start;
            let text: String = buf.rope().slice(start..end).chars().collect();
            let Some((from, to, rest)) = break_point(&text, upto, column, &rules) else {
                return;
            };
            let replacement = format!("\n{rest}");
            let result = self.edit(buffer, TxnSource::User, None, |rec| {
                rec.delete(start + from, start + to)?;
                rec.insert(start + from, &replacement)
            });
            if result.is_err() {
                return;
            }
            line += 1;
        }
    }

    /// Fill the paragraphs of lines `first..=last` of `buffer` at its fill column: each run
    /// of lines that are not blank, split where a comment starts or stops and, in prose,
    /// before each list item. Returns where point is to go so that it stays on the same
    /// text: the position after as many non-blank characters of the region as were before
    /// it, if it was in the region.
    pub(crate) fn fill_lines(
        &mut self,
        buffer: BufferId,
        first: usize,
        last: usize,
        justify: bool,
    ) -> Result<FillResult, WireError> {
        let column = self.fill_column(buffer);
        let rules = self.prefix_rules(buffer);
        let buf = self.buf(buffer)?;
        let last = last.min(buf.len_lines() - 1);
        let (start, end) = (buf.line_start(first), buf.line_end(last));
        let point = buf.point();
        let old = buf.substring(start, end)?;
        let lines: Vec<String> = old.split('\n').map(str::to_owned).collect();
        let mut out: Vec<String> = Vec::with_capacity(lines.len());
        let mut paragraph: Vec<String> = Vec::new();
        let mut kind: Option<bool> = None;
        let flush = |paragraph: &mut Vec<String>, out: &mut Vec<String>| {
            if !paragraph.is_empty() {
                let filled = fill_paragraph_lines(paragraph, &rules, column);
                let lines = filled.len();
                out.extend(filled.into_iter().enumerate().map(|(n, line)| {
                    // A paragraph's last line is not justified.
                    if justify && n + 1 < lines {
                        justify_line(&line, rules.of(&line).len, column)
                    } else {
                        line
                    }
                }));
                paragraph.clear();
            }
        };
        for line in lines {
            let prefix = rules.of(&line);
            if is_blank_line(&line, &prefix) {
                flush(&mut paragraph, &mut out);
                kind = None;
                out.push(line);
                continue;
            }
            if kind.is_some_and(|k| k != prefix.comment) || prefix.item {
                flush(&mut paragraph, &mut out);
            }
            kind = Some(prefix.comment);
            paragraph.push(line);
        }
        flush(&mut paragraph, &mut out);
        let new = out.join("\n");
        let inside = (start..=end).contains(&point);
        let kept = old
            .chars()
            .take(point.saturating_sub(start))
            .filter(|c| !c.is_whitespace())
            .count();
        let new_len = new.chars().count();
        if new != old {
            self.edit(buffer, TxnSource::User, None, |rec| {
                rec.delete(start, end)?;
                rec.insert(start, &new)
            })?;
        }
        let mut seen = 0;
        let mut at = start + new_len;
        for (i, c) in new.chars().enumerate() {
            if seen == kept && !c.is_whitespace() {
                at = start + i;
                break;
            }
            if !c.is_whitespace() {
                seen += 1;
            }
        }
        let buf = self.buf(buffer)?;
        Ok(FillResult {
            point: inside.then_some(at),
            last_line: buf.line_of(start + new_len),
        })
    }

    /// The paragraph around `pos`: its first and last lines, or `None` on a blank line.
    pub(crate) fn paragraph_at(&self, buffer: BufferId, pos: usize) -> Option<(usize, usize)> {
        let rules = self.prefix_rules(buffer);
        let buf = self.buffer(buffer)?;
        let line_text = |n: usize| -> String {
            buf.rope()
                .slice(buf.line_start(n)..buf.line_end(n))
                .chars()
                .collect()
        };
        let here = buf.line_of(pos);
        let text = line_text(here);
        let prefix = rules.of(&text);
        if is_blank_line(&text, &prefix) {
            return None;
        }
        let kind = prefix.comment;
        let same = |n: usize| -> Option<Prefix> {
            let text = line_text(n);
            let p = rules.of(&text);
            (!is_blank_line(&text, &p) && p.comment == kind).then_some(p)
        };
        let mut first = here;
        if !prefix.item {
            while first > 0 {
                match same(first - 1) {
                    Some(p) => {
                        first -= 1;
                        if p.item {
                            break;
                        }
                    }
                    None => break,
                }
            }
        }
        let mut last = here;
        while last + 1 < buf.len_lines() {
            match same(last + 1) {
                Some(p) if !p.item => last += 1,
                _ => break,
            }
        }
        Some((first, last))
    }
}

/// Where a fill left things.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FillResult {
    /// Where point goes to stay on its text, if it was in the filled lines.
    pub(crate) point: Option<usize>,
    /// The last line of the filled text.
    pub(crate) last_line: usize,
}

/// Where to break `line` (its first `upto` characters are what was typed so far) so that
/// it ends within `column`: the blanks `[from, to)` to replace with a line break and the
/// prefix of the new line. `None` when the line fits or cannot be broken (one word, or
/// only the blanks at its end).
fn break_point(
    line: &str,
    upto: usize,
    column: usize,
    rules: &PrefixRules,
) -> Option<(usize, usize, String)> {
    let chars: Vec<char> = line.chars().collect();
    let upto = upto.min(chars.len());
    let typed: String = chars[..upto].iter().collect();
    if cells(typed.trim_end_matches(is_blank)) <= column {
        return None;
    }
    let prefix = rules.of(line);
    // Runs of blanks after the prefix and after some text, with the column they start at.
    let mut runs: Vec<(usize, usize, usize)> = Vec::new();
    let mut col = 0;
    let mut i = 0;
    let mut text = false;
    while i < upto {
        let c = chars[i];
        if is_blank(c) && i >= prefix.len && text {
            let from = i;
            let at = col;
            while i < upto && is_blank(chars[i]) {
                col += if chars[i] == '\t' {
                    crate::wrap::TAB_WIDTH - col % crate::wrap::TAB_WIDTH
                } else {
                    1
                };
                i += 1;
            }
            // Blanks that run to what was typed so far are not a place to break: nothing
            // would go to the new line.
            if i < upto {
                runs.push((from, i, at));
            }
            continue;
        }
        if i >= prefix.len && !is_blank(c) {
            text = true;
        }
        col += if c == '\t' {
            crate::wrap::TAB_WIDTH - col % crate::wrap::TAB_WIDTH
        } else {
            char_cells(c)
        };
        i += 1;
    }
    let chosen = runs
        .iter()
        .rev()
        .find(|(_, _, at)| *at <= column)
        .or_else(|| runs.first())?;
    Some((chosen.0, chosen.1, prefix.rest))
}

/// The setting.
pub const FILL_COLUMN: &str = "fill-column";

/// The largest fill column (R82).
pub const FILL_COLUMN_MAX: usize = 10_000;

/// A fill column changed: the session keeps buffers' own.
fn apply_fill_column(ed: &mut Editor, buffer: Option<BufferId>) -> Result<(), WireError> {
    if let Some(Value::Int(n)) = match buffer {
        Some(b) => ed.setting_in(FILL_COLUMN, b),
        None => ed.setting_value(FILL_COLUMN),
    } {
        // 1 to FILL_COLUMN_MAX (spec/input/emacs-editing.md#R82).
        if !(1..=FILL_COLUMN_MAX as i64).contains(&n) {
            return Err(WireError::new(
                crate::minibuffer::BAD_INPUT,
                "fill-column takes a positive integer",
            ));
        }
    }
    ed.note_session_change();
    Ok(())
}

pub(crate) fn install(ed: &mut Editor) {
    use Effect::{Local, Reversible};

    ed.define_core_setting(
        crate::settings::spec(
            FILL_COLUMN,
            crate::package::SettingKind::Int,
            Value::Int(DEFAULT_FILL_COLUMN as i64),
            "The column lines are filled at (fill-paragraph, auto-fill-mode). A buffer may \
             have its own (set-fill-column, C-x f, sets the current buffer's).",
        )
        .local(),
        Some(apply_fill_column),
    );

    ed.define_mode(
        crate::mode::Mode::new(
            "auto-fill-mode",
            "Toggle auto-fill-mode in the current buffer: typing a space or a newline past the \
             fill column breaks the line at a blank, keeping its indentation and comment \
             start. With a positive prefix argument turn it on, with zero or a negative one \
             off.",
            here!(),
        )
        .buffer_state(
            |ed, buffer| ed.auto_fill(buffer),
            |ed, buffer, on| {
                ed.set_auto_fill(buffer, on);
                Ok(())
            },
        )
        .lighter(" Fill"),
    )
    .expect("auto-fill-mode is a mode");
    ed.define_command(
        Command::new(
            "set-fill-column",
            Local,
            "Set the fill column of the current buffer to the prefix argument, or to the column \
             of point without one.",
            here!(),
        )
        .keys(&[(crate::editor::GLOBAL_LAYER, "C-x f")])
        .run(|ed, inv| {
            let column = match inv.prefix_arg {
                Some(n) if (1..=FILL_COLUMN_MAX as i64).contains(&n) => {
                    usize::try_from(n).unwrap_or(FILL_COLUMN_MAX)
                }
                Some(_) => {
                    return Err(WireError::new(
                        crate::minibuffer::BAD_INPUT,
                        "Invalid fill column",
                    ))
                }
                None => {
                    let buf = ed.buf(inv.buffer)?;
                    let point = buf.point();
                    let start = buf.line_start(buf.line_of(point));
                    cells(&buf.substring(start, point)?).max(1)
                }
            };
            let old = ed.fill_column(inv.buffer);
            ed.set_fill_column(inv.buffer, Some(column));
            ed.set_message(format!("Fill column set to {column} (was {old})"));
            Ok(())
        }),
    );
    ed.define_command(Command::new("fill-paragraph", Reversible, "Fill the paragraph at point at the fill column, keeping its fill prefix (indentation, \
         a line comment's start, a list item's marker). Point stays on its text. With an \
         active region (the visual selection) fill every paragraph it touches, as \
         fill-region does, and leave visual state. With a prefix argument, also justify: \
         spaces between words make each line but a paragraph's last reach the fill column.", here!()).keys(&[(crate::editor::GLOBAL_LAYER, "M-q")]).run(|ed, inv| {
            let justify = inv.prefix_arg.is_some();
            if ed.selection().is_some() {
                return ed.fill_region(inv.buffer, justify);
            }
            let buffer = inv.buffer;
            let point = ed.buf(buffer)?.point();
            let Some((first, last)) = ed.paragraph_at(buffer, point) else {
                return Ok(());
            };
            let filled = ed.fill_lines(buffer, first, last, justify)?;
            if let Some(at) = filled.point {
                ed.set_point(buffer, at)?;
            }
            Ok(())
        }));
    ed.define_command(
        Command::new(
            "fill-region",
            Reversible,
            "Fill every paragraph the region (the visual selection) touches at the fill column, \
             keeping their fill prefixes, then leave visual state. One undo step.",
            here!(),
        )
        .run(|ed, inv| {
            if ed.selection().is_none() {
                ed.set_message("The mark is not set now, so there is no region");
                return Ok(());
            }
            ed.fill_region(inv.buffer, inv.prefix_arg.is_some())
        }),
    );
}

impl Editor {
    /// Fill the paragraphs the visual selection touches, whole, and leave visual state;
    /// point stays on its text. Nothing without a selection.
    pub(crate) fn fill_region(&mut self, buffer: BufferId, justify: bool) -> Result<(), WireError> {
        let Some(selection) = self.selection() else {
            return Ok(());
        };
        let buf = self.buf(buffer)?;
        let mut first = buf.line_of(selection.start);
        let mut last = if selection.linewise {
            buf.line_of(selection.end)
        } else {
            buf.line_of(selection.end.saturating_sub(1).max(selection.start))
        };
        let start = buf.line_start(first);
        let end = buf.line_start(last);
        // The paragraphs at the ends, whole.
        if let Some((from, _)) = self.paragraph_at(buffer, start) {
            first = first.min(from);
        }
        if let Some((_, to)) = self.paragraph_at(buffer, end) {
            last = last.max(to);
        }
        self.evil_set_state(crate::evil::EvilState::Normal);
        self.set_point(buffer, selection.start)?;
        let filled = self.fill_lines(buffer, first, last, justify)?;
        if let Some(at) = filled.point {
            self.set_point(buffer, at)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(comment: Option<&str>, lists: bool) -> PrefixRules {
        PrefixRules {
            comments: comment.map_or_else(
                || ANY_COMMENT.iter().map(|s| (*s).to_owned()).collect(),
                |c| vec![c.to_owned()],
            ),
            lists,
        }
    }

    fn fill(text: &str, rules: &PrefixRules, column: usize) -> String {
        let lines: Vec<String> = text.split('\n').map(str::to_owned).collect();
        fill_paragraph_lines(&lines, rules, column).join("\n")
    }

    // spec: input/emacs-editing#R78
    #[test]
    fn justifying_spreads_spaces_between_the_words() {
        assert_eq!(justify_line("aa bb cc", 0, 12), "aa   bb   cc");
        assert_eq!(
            justify_line("aa bb cc", 0, 11),
            "aa   bb  cc",
            "the leftmost gap first"
        );
        assert_eq!(
            justify_line(";; aa bb", 3, 10),
            ";; aa   bb",
            "the prefix is kept"
        );
        assert_eq!(justify_line("word", 0, 10), "word");
        assert_eq!(
            justify_line("aa bb", 0, 4),
            "aa bb",
            "past the column already"
        );
    }

    // spec: input/emacs-editing#R61
    #[test]
    fn prefixes_are_indentation_comments_and_list_items() {
        let r = rules(Some("//"), true);
        let p = r.of("    // some text");
        assert_eq!((p.len, p.rest.as_str(), p.comment), (7, "    // ", true));
        let p = r.of("/// doc");
        assert_eq!(p.rest, "/// ");
        let p = r.of("  - item text");
        assert_eq!((p.len, p.rest.as_str(), p.item), (4, "    ", true));
        let p = r.of("12. item");
        assert_eq!(p.rest, "    ");
        let p = r.of("\tplain");
        assert_eq!((p.len, p.rest.as_str()), (1, "\t"));
        let lisp = rules(Some(";"), false);
        assert_eq!(lisp.of(";; text").rest, ";; ");
        // `-` alone is not an item, nor a word that starts with one.
        assert!(!r.of("-x").item);
    }

    // spec: input/emacs-editing#R62, input/emacs-editing#R63, input/emacs-editing#R64
    #[test]
    fn a_paragraph_is_packed_within_the_column() {
        let r = rules(None, false);
        assert_eq!(fill("aaa bbb ccc\nddd eee", &r, 8), "aaa bbb\nccc ddd\neee");
        // A word longer than the column stays whole on its own line.
        assert_eq!(fill("a verylongword b", &r, 5), "a\nverylongword\nb");
        // Indentation and comment starts are kept on every line.
        assert_eq!(
            fill("  // one two three four", &r, 15),
            "  // one two\n  // three four"
        );
    }

    // spec: input/emacs-editing#R62, input/emacs-editing#R63, input/emacs-editing#R64
    #[test]
    fn sentences_end_with_two_blanks_where_they_had_them_or_ended_a_line() {
        let r = rules(None, false);
        assert_eq!(
            fill("One.\nTwo. Three.  Four", &r, 70),
            "One.  Two. Three.  Four"
        );
    }

    // spec: input/emacs-editing#R62, input/emacs-editing#R63, input/emacs-editing#R64
    #[test]
    fn list_items_continue_under_their_text() {
        let r = rules(Some("//"), true);
        assert_eq!(fill("- one two three", &r, 9), "- one two\n  three");
    }

    // spec: input/emacs-editing#R68
    #[test]
    fn a_line_breaks_at_the_last_blank_within_the_column() {
        let r = rules(None, false);
        assert_eq!(
            break_point("aaa bbb ccc ", 12, 8, &r),
            Some((7, 8, String::new()))
        );
        // Fits: nothing.
        assert_eq!(break_point("aaa bbb ", 8, 8, &r), None);
        // One long word: nothing to break at.
        assert_eq!(break_point("aaaaaaaaaaa ", 12, 8, &r), None);
        // The first word alone is too long: the blank after it.
        assert_eq!(
            break_point("aaaaaaaaaa bb ", 14, 8, &r),
            Some((10, 11, String::new()))
        );
        // Indentation is not a place to break, and is the new line's prefix.
        assert_eq!(
            break_point("    aaa bbb ", 12, 8, &r),
            Some((7, 8, "    ".to_owned()))
        );
        assert_eq!(
            break_point("# aaa bbb ", 10, 8, &r),
            Some((5, 6, "# ".to_owned()))
        );
    }
}
