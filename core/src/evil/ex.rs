//! The ex command line (`:`), EV-0019.
//!
//! `:` (`evil-ex`) reads a line in the minibuffer: an optional range, a command name, an
//! optional `!` and an argument. The range is made of addresses: a line number, `.`, `$`,
//! `'x` (a mark), `/pat/` and `?pat?`, each with `+n` and `-n` offsets, joined by `,` or `;`;
//! `%` is every line. From visual state the line starts as `'<,'>`.
//!
//! Every command the line names is an ordinary edom command (`evil-write`, `evil-quit`,
//! `evil-ex-substitute`, ...), so `describe-key` and `M-x` know them. The line hands the
//! range, the `!` and the argument over in [`ExState::call`]; run from `M-x` a command has no
//! range and takes its argument from the invocation.
//!
//! Names are matched as vim matches them: a name may be cut short down to the length vim
//! allows (`:w`, `:wa`, `:sor`, `:delm`). An unknown name gives vim's message,
//! `Not an editor command: …`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex, PoisonError};

use edom_protocol::{BufferId, Effect, TxnSource, Value, WireError};
use regex::Regex;

use crate::buffer::MarkId;
use crate::command::Command;
use crate::command::Invocation;
use crate::editor::{Editor, KeyOutcome};
use crate::evil::commands::{self, count_of, NORMAL, VISUAL};
use crate::evil::{align, block, motion, EvilState};
use crate::here;
use crate::minibuffer::{
    AfterPrompt, Candidate, CompletionSource, Prompt, MINIBUFFER_LAYER, MINIBUFFER_PRECEDENCE,
};
use crate::procs::ProcessEvent;

/// Error kind of an ex command line that cannot be run.
pub const EX_ERROR: &str = "ex-error";

/// The keys of the ex command line: history on `<up>` and `<down>`, `ESC` leaves, `DEL`
/// on an empty line leaves. On in the minibuffer while `:` reads.
pub const EVIL_EX_LAYER: &str = "evil-ex";

/// The history the ex command lines go to.
pub const EX_HISTORY: &str = "ex";

/// The buffer `:!` shows a command's output in.
pub const SHELL_OUTPUT_BUFFER: &str = "*Shell Command Output*";

/// The longest ex line run, in bytes (UTF-8): spec/input/evil.md#R94.
pub const EX_LINE_MAX: usize = 64 * 1024;
/// The most lines one `:g` may match (R96).
pub const GLOBAL_LINES_MAX: usize = 100_000;
/// How deep `:normal` may run `:normal` (R96).
pub const NORMAL_DEPTH_MAX: usize = 8;
/// How much one `:s` may grow the buffer, in bytes (UTF-8) (R95).
pub const SUBSTITUTE_GROWTH_MAX: usize = 64 * 1024 * 1024;

fn ex_error(message: impl Into<String>) -> WireError {
    WireError::new(EX_ERROR, message)
}

/// What the command line hands to the command it runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ExCall {
    /// The lines of the range, counting from 0, first to last. `None` without a range.
    pub(crate) range: Option<(usize, usize)>,
    /// The last address was line 0 (`:0r file`, `:0put`).
    pub(crate) zero: bool,
    pub(crate) bang: bool,
    pub(crate) arg: String,
}

/// A command `:!` started.
#[derive(Debug)]
pub(crate) struct ShellJob {
    process: crate::procs::ProcessId,
    command: String,
    inbox: Arc<Mutex<Vec<ProcessEvent>>>,
    output: String,
}

/// What `:normal` waits to type, after the command that asked has finished.
#[derive(Debug, Clone)]
pub(crate) struct PendingNormal {
    buffer: BufferId,
    /// The starts of the lines to type on, as marks.
    lines: Vec<MarkId>,
    keys: String,
}

/// The ex command line's state.
#[derive(Debug)]
pub(crate) struct ExState {
    pub(crate) call: Option<ExCall>,
    /// The last substitute: pattern, replacement, flags.
    last_substitute: Option<(String, String, String)>,
    /// `:set shiftwidth`: how far `>` and `<` shift.
    pub(crate) shiftwidth: usize,
    /// `:cd`: the directory set for a buffer.
    pub(crate) dirs: HashMap<BufferId, PathBuf>,
    shell: Vec<ShellJob>,
    pub(crate) pending_normal: Vec<PendingNormal>,
    /// How many `:normal` runs are typing keys now, one inside another.
    pub(crate) normal_depth: usize,
    /// A `:normal` was refused for running too deep: the keys of the runs around it stop.
    pub(crate) normal_refused: bool,
    /// Whether a `:g` is running its command now (`:g` inside `:g` is refused, as Vim does).
    pub(crate) in_global: bool,
}

impl Default for ExState {
    fn default() -> ExState {
        ExState {
            call: None,
            last_substitute: None,
            shiftwidth: 4,
            dirs: HashMap::new(),
            shell: Vec::new(),
            pending_normal: Vec::new(),
            normal_depth: 0,
            normal_refused: false,
            in_global: false,
        }
    }
}

/// The range, `!` and argument the command line gave the command running now, or, run from
/// elsewhere, none and the invocation's string argument.
pub(crate) fn take_call(ed: &mut Editor, inv: &Invocation) -> ExCall {
    ed.evil.ex.call.take().unwrap_or_else(|| ExCall {
        arg: match inv.args.first() {
            Some(Value::Str(arg)) => arg.clone(),
            _ => String::new(),
        },
        ..ExCall::default()
    })
}

// ----- names ------------------------------------------------------------------------------------

/// The ex commands: the full name, how short vim lets it be, the edom command.
pub const EX_COMMANDS: &[(&str, usize, &str)] = &[
    ("buffer", 1, "evil-buffer"),
    ("bNext", 2, "evil-prev-buffer"),
    ("bdelete", 2, "evil-delete-buffer"),
    ("bnext", 2, "evil-next-buffer"),
    ("bprevious", 2, "evil-prev-buffer"),
    ("buffers", 7, "evil-show-buffers"),
    ("cd", 2, "evil-ex-cd"),
    ("close", 3, "evil-window-delete"),
    ("copy", 2, "evil-ex-copy"),
    ("delete", 1, "evil-ex-delete"),
    ("delmarks", 4, "evil-delete-marks"),
    ("display", 2, "evil-show-registers"),
    ("edit", 1, "evil-edit"),
    ("enew", 3, "evil-buffer-new"),
    ("exit", 3, "evil-save-modified-and-close"),
    ("files", 5, "evil-show-buffers"),
    ("global", 1, "evil-ex-global"),
    ("help", 1, "evil-help"),
    ("join", 1, "evil-ex-join"),
    ("ls", 2, "evil-show-buffers"),
    ("move", 1, "evil-ex-move"),
    ("marks", 5, "evil-show-marks"),
    ("new", 3, "evil-window-new"),
    ("nohlsearch", 3, "evil-ex-nohighlight"),
    ("normal", 4, "evil-ex-normal"),
    ("only", 2, "delete-other-windows"),
    ("put", 2, "evil-ex-put"),
    ("pwd", 2, "evil-ex-pwd"),
    ("quit", 1, "evil-quit"),
    ("qall", 2, "evil-quit-all"),
    ("quitall", 5, "evil-quit-all"),
    ("read", 1, "evil-ex-read"),
    ("redo", 3, "evil-redo"),
    ("registers", 3, "evil-show-registers"),
    ("substitute", 1, "evil-ex-substitute"),
    ("set", 2, "evil-ex-set"),
    ("sort", 3, "evil-ex-sort"),
    ("split", 2, "evil-ex-split"),
    ("t", 1, "evil-ex-copy"),
    ("undo", 1, "evil-undo"),
    ("update", 2, "evil-update"),
    ("vglobal", 1, "evil-ex-global-inverted"),
    ("vsplit", 2, "evil-ex-vsplit"),
    ("vnew", 3, "evil-window-vnew"),
    ("write", 1, "evil-write"),
    ("wall", 2, "evil-write-all"),
    ("wq", 2, "evil-save-and-close"),
    ("wqall", 3, "evil-save-and-quit"),
    ("xit", 1, "evil-save-modified-and-close"),
    ("xall", 2, "evil-save-and-quit"),
    ("yank", 1, "evil-ex-yank"),
];

/// The edom command an ex command name stands for, as vim resolves abbreviations.
pub fn ex_command(name: &str) -> Option<&'static str> {
    match name {
        "!" => return Some("evil-shell-command"),
        "&" => return Some("evil-ex-repeat-substitute"),
        ">" => return Some("evil-ex-shift-right"),
        "<" => return Some("evil-ex-shift-left"),
        _ => {}
    }
    EX_COMMANDS
        .iter()
        .find(|(full, min, _)| name.len() >= *min && full.starts_with(name))
        .map(|(_, _, command)| *command)
}

// ----- parsing ----------------------------------------------------------------------------------

/// An ex command line taken apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExLine {
    pub(crate) range: Option<(usize, usize)>,
    /// How many addresses were given.
    pub(crate) addresses: usize,
    pub(crate) zero: bool,
    pub(crate) name: String,
    pub(crate) bang: bool,
    pub(crate) arg: String,
}

/// Reads an ex line, with what the addresses need from the buffer.
struct Reader<'a> {
    chars: Vec<char>,
    at: usize,
    ed: &'a Editor,
    buffer: BufferId,
    /// The current line, counting from 1.
    line: i64,
}

impl Reader<'_> {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn skip_blanks(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t')) {
            self.at += 1;
        }
    }

    fn number(&mut self) -> Option<i64> {
        let start = self.at;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.at += 1;
        }
        if start == self.at {
            return None;
        }
        let text: String = self.chars[start..self.at].iter().collect();
        Some(text.parse().unwrap_or(i64::MAX))
    }

    fn last_line(&self) -> i64 {
        self.ed
            .buffer(self.buffer)
            .map_or(1, |b| b.len_lines() as i64)
    }

    /// Text up to the next unescaped `close`, which is passed over.
    fn delimited(&mut self, close: char) -> String {
        let mut out = String::new();
        while let Some(c) = self.peek() {
            self.at += 1;
            if c == close {
                break;
            }
            if c == '\\' && self.peek() == Some(close) {
                out.push(close);
                self.at += 1;
                continue;
            }
            out.push(c);
        }
        out
    }

    /// One address, as a line counting from 1 (0 is before the first), if one is there.
    fn address(&mut self) -> Result<Option<i64>, WireError> {
        self.skip_blanks();
        let base = match self.peek() {
            Some(c) if c.is_ascii_digit() => self.number(),
            Some('.') => {
                self.at += 1;
                Some(self.line)
            }
            Some('$') => {
                self.at += 1;
                Some(self.last_line())
            }
            Some('\'') => {
                self.at += 1;
                let name = self.peek().ok_or_else(|| ex_error("Mark not set"))?;
                self.at += 1;
                let pos = self
                    .ed
                    .evil_mark_in(self.buffer, name)
                    .ok_or_else(|| ex_error("Mark not set"))?;
                let buf = self.ed.buf(self.buffer)?;
                Some(buf.line_of(pos) as i64 + 1)
            }
            Some(open @ ('/' | '?')) => {
                self.at += 1;
                let pattern = self.delimited(open);
                Some(self.search_line(&pattern, open == '/')?)
            }
            _ => None,
        };
        let mut value = base;
        loop {
            self.skip_blanks();
            let sign = match self.peek() {
                Some('+') => 1,
                Some('-') => -1,
                _ => break,
            };
            self.at += 1;
            let n = self.number().unwrap_or(1);
            value = Some(value.unwrap_or(self.line).saturating_add(sign * n));
        }
        Ok(value)
    }

    /// The next line after the current one (before it, going back) that matches `pattern`,
    /// wrapping, counting from 1.
    fn search_line(&self, pattern: &str, forward: bool) -> Result<i64, WireError> {
        let pattern = if pattern.is_empty() {
            self.ed
                .evil
                .ex
                .last_substitute
                .as_ref()
                .map(|(p, _, _)| p.clone())
                .or_else(|| self.ed.last_search().map(regex_quote))
                .ok_or_else(|| ex_error("No previous regular expression"))?
        } else {
            pattern.to_owned()
        };
        let regex = compile(&pattern, None)?;
        let buf = self.ed.buf(self.buffer)?;
        let lines = buf.len_lines() as i64;
        let current = self.line - 1;
        for step in 1..=lines {
            let line = if forward {
                (current + step).rem_euclid(lines)
            } else {
                (current - step).rem_euclid(lines)
            } as usize;
            let text = buf.substring(buf.line_start(line), buf.line_end(line))?;
            if regex.is_match(&text) {
                return Ok(line as i64 + 1);
            }
        }
        Err(ex_error(format!("Pattern not found: {pattern}")))
    }
}

/// An Emacs regular expression that matches `text` literally.
fn regex_quote(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if matches!(c, '.' | '*' | '+' | '?' | '[' | '^' | '$' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Compile an Emacs regular expression. Case is ignored when `ignore_case` says so, or,
/// when it says nothing, when the pattern has no upper-case letter (smart case).
pub(crate) fn compile(pattern: &str, ignore_case: Option<bool>) -> Result<Regex, WireError> {
    let source = align::emacs_regexp_source(pattern).map_err(ex_error)?;
    let fold = ignore_case.unwrap_or_else(|| !pattern.chars().any(char::is_uppercase));
    let source = if fold {
        format!("(?i){source}")
    } else {
        source
    };
    Regex::new(&source).map_err(|_| ex_error(format!("Invalid regexp: {pattern}")))
}

/// Take an ex line apart in `buffer`, whose point's line is the current line.
pub(crate) fn parse(ed: &Editor, buffer: BufferId, text: &str) -> Result<ExLine, WireError> {
    let buf = ed.buf(buffer)?;
    let line = buf.line_of(buf.point()) as i64 + 1;
    let mut r = Reader {
        chars: text.chars().collect(),
        at: 0,
        ed,
        buffer,
        line,
    };
    // Leading colons and blanks are passed over, as in vim.
    while matches!(r.peek(), Some(':' | ' ' | '\t')) {
        r.at += 1;
    }
    let mut addresses: Vec<i64> = Vec::new();
    r.skip_blanks();
    if r.peek() == Some('%') {
        r.at += 1;
        addresses.push(1);
        addresses.push(r.last_line());
    } else if let Some(first) = r.address()? {
        addresses.push(first);
    }
    loop {
        r.skip_blanks();
        match r.peek() {
            Some(',') => {
                r.at += 1;
                if addresses.is_empty() {
                    addresses.push(r.line);
                }
                let next = r.address()?.unwrap_or(r.line);
                addresses.push(next);
            }
            Some(';') => {
                r.at += 1;
                if let Some(last) = addresses.last() {
                    r.line = *last;
                } else {
                    addresses.push(r.line);
                }
                let next = r.address()?.unwrap_or(r.line);
                addresses.push(next);
            }
            _ => break,
        }
    }
    let last_line = r.last_line();
    for address in &addresses {
        if *address < 0 || *address > last_line {
            return Err(ex_error("Invalid range"));
        }
    }
    let zero = addresses.last() == Some(&0);
    let range = match addresses.as_slice() {
        [] => None,
        [one] => Some((*one, *one)),
        [.., a, b] => Some((*a, *b)),
    }
    .map(|(a, b)| {
        let (a, b) = (a.max(1) as usize - 1, b.max(1) as usize - 1);
        (a.min(b), a.max(b))
    });

    r.skip_blanks();
    let start = r.at;
    match r.peek() {
        Some(c) if c.is_ascii_alphabetic() => {
            while r.peek().is_some_and(|c| c.is_ascii_alphabetic()) {
                r.at += 1;
            }
        }
        // `:&&`: the second `&` is the argument (keep the flags).
        Some('&') => r.at += 1,
        Some('>') => {
            while r.peek() == Some('>') {
                r.at += 1;
            }
        }
        Some('<') => {
            while r.peek() == Some('<') {
                r.at += 1;
            }
        }
        Some('!') => r.at += 1,
        _ => {}
    }
    let mut name: String = r.chars[start..r.at].iter().collect();
    // `:>>` shifts twice: the name is `>` and the count of them is the argument's start.
    let mut repeat = String::new();
    if name.len() > 1 && (name.starts_with('>') || name.starts_with('<')) {
        repeat = name[1..].to_owned();
        name.truncate(1);
    }
    let bang = name != "!" && r.peek() == Some('!');
    if bang {
        r.at += 1;
    }
    let rest: String = r.chars[r.at..].iter().collect();
    let arg = match name.as_str() {
        // The pattern's delimiter follows the name at once.
        "s" | "substitute" | "g" | "global" | "v" | "vglobal" => rest.trim_start().to_owned(),
        _ => format!("{repeat}{}", rest.trim()),
    };
    Ok(ExLine {
        range,
        addresses: addresses.len(),
        zero,
        name,
        bang,
        arg,
    })
}

// ----- running ----------------------------------------------------------------------------------

/// Run `command` with `call` as what the command line hands it.
fn run_with_call(
    ed: &mut Editor,
    command: &str,
    call: ExCall,
    count: Option<i64>,
) -> Result<(), WireError> {
    ed.evil.ex.call = Some(call);
    let outcome = ed.run_command_with_args(command, count, Vec::new());
    ed.evil.ex.call = None;
    match outcome {
        KeyOutcome::Failed { error, .. } => Err(error),
        _ => Ok(()),
    }
}

fn run_nested(ed: &mut Editor, command: &str, args: Vec<Value>) -> Result<(), WireError> {
    match ed.run_command_with_args(command, None, args) {
        KeyOutcome::Failed { error, .. } => Err(error),
        _ => Ok(()),
    }
}

impl Editor {
    /// Run an ex command line in the current buffer, as typed after `:`.
    pub fn evil_ex_execute(&mut self, text: &str) -> Result<(), WireError> {
        if text.len() > EX_LINE_MAX {
            return Err(ex_error("the line is too long"));
        }
        let buffer = self.current;
        // In a PDF a number is a page (`:12`), and `:w FILE` writes a copy of the PDF.
        if self.is_pdf(buffer) {
            if let Some(handled) = self.pdf_ex(buffer, text) {
                return handled;
            }
        }
        let line = parse(self, buffer, text)?;
        if line.name.is_empty() {
            // A range alone goes to its last line.
            return match line.range {
                Some((_, last)) => {
                    let n = if line.zero { 1 } else { last as i64 + 1 };
                    run_nested_count(self, "evil-goto-line", n)
                }
                None => Ok(()),
            };
        }
        let Some(command) = ex_command(&line.name) else {
            return Err(ex_error(format!("Not an editor command: {}", text.trim())));
        };
        let call = ExCall {
            range: line.range,
            zero: line.zero,
            bang: line.bang,
            arg: line.arg,
        };
        // A count after a few commands is a number of lines from the range's end
        // (`:d 3`), as vim reads it.
        run_with_call(self, command, call, None)
    }
}

fn run_nested_count(ed: &mut Editor, command: &str, count: i64) -> Result<(), WireError> {
    match ed.run_command_with_args(command, Some(count), Vec::new()) {
        KeyOutcome::Failed { error, .. } => Err(error),
        _ => Ok(()),
    }
}

/// `:`: read an ex command line and run it.
fn evil_ex(ed: &mut Editor, inv: &Invocation) -> Result<(), WireError> {
    let initial = if ed.evil.state.is_visual() {
        ed.evil_set_state(EvilState::Normal);
        "'<,'>".to_owned()
    } else {
        match count_of(inv) {
            Some(1) => ".".to_owned(),
            Some(n) => format!(".,.+{}", n - 1),
            None => String::new(),
        }
    };
    if let Some(Value::Str(line)) = inv.args.first() {
        return ed.evil_ex_execute(line);
    }
    let dir = ed.default_directory(inv.buffer);
    ed.prompt(
        Prompt::call(":", |ed, line| {
            // The `:` register holds only a line the owner typed: not one a playback typed
            // from keys from outside edom, nor one whose command a playback was refused
            // (spec/input/kmacro.md#R136).
            let foreign = ed.kmacro_plays_foreign_keys();
            let result = ed.evil_ex_execute(line);
            let refused = matches!(&result, Err(e) if e.kind == crate::kmacro::KMACRO_EXTERNAL);
            if !foreign && !refused {
                ed.evil_note_ex_line(line);
            }
            result?;
            Ok(AfterPrompt::Done)
        })
        .keep_order()
        .completion(ExCompletion {
            files: crate::files::PathCompletion { dir },
        })
        .initial_input(initial)
        .history(EX_HISTORY)
        .takes_input(true)
        .layer(EVIL_EX_LAYER),
    )
}

// ----- completion -------------------------------------------------------------------------------

/// Completes the command name, a file name after the commands that take one, and a buffer
/// name after `:b` and `:bd`.
struct ExCompletion {
    files: crate::files::PathCompletion,
}

/// How many bytes at the start of `input` are its range, read without the buffer.
fn range_len(input: &str) -> usize {
    let mut at = 0;
    let bytes = input.as_bytes();
    while at < bytes.len() {
        match bytes[at] {
            b'0'..=b'9' | b'.' | b'$' | b'%' | b',' | b';' | b'+' | b'-' | b' ' | b':' => at += 1,
            b'\'' => at = (at + 2).min(bytes.len()),
            open @ (b'/' | b'?') => {
                at += 1;
                while at < bytes.len() && bytes[at] != open {
                    at += if bytes[at] == b'\\' { 2 } else { 1 };
                }
                at = (at + 1).min(bytes.len());
            }
            _ => break,
        }
    }
    // Never inside a character.
    while !input.is_char_boundary(at) {
        at += 1;
    }
    at
}

/// What the part of the input after the base is completed against.
enum Completing {
    Name,
    File { at: usize },
    Buffer { at: usize },
    Nothing,
}

fn completing(input: &str) -> Completing {
    let range = range_len(input);
    let rest = &input[range..];
    let name_len = rest.bytes().take_while(u8::is_ascii_alphabetic).count();
    if name_len == rest.len() {
        return Completing::Name;
    }
    let name = &rest[..name_len];
    let after = &rest[name_len..];
    let after = after.strip_prefix('!').unwrap_or(after);
    if !after.starts_with(' ') {
        return Completing::Nothing;
    }
    let at = input.len() - after.trim_start().len();
    match ex_command(name) {
        Some(
            "evil-edit"
            | "evil-write"
            | "evil-ex-split"
            | "evil-ex-vsplit"
            | "evil-ex-read"
            | "evil-save-and-close"
            | "evil-save-modified-and-close"
            | "evil-ex-cd",
        ) => Completing::File { at },
        Some("evil-buffer" | "evil-delete-buffer") => Completing::Buffer { at },
        _ => Completing::Nothing,
    }
}

impl CompletionSource for ExCompletion {
    fn base_len(&self, input: &str) -> usize {
        match completing(input) {
            Completing::Name => range_len(input),
            Completing::File { at } => at + self.files.base_len(&input[at..]),
            Completing::Buffer { at } => at,
            Completing::Nothing => input.len(),
        }
    }

    fn candidates(&self, editor: &Editor, base: &str) -> Vec<Candidate> {
        match completing(base) {
            Completing::Name if range_len(base) == base.len() => EX_COMMANDS
                .iter()
                .map(|(full, _, command)| Candidate::annotated(*full, *command))
                .collect(),
            Completing::File { at } => self.files.candidates(editor, &base[at..]),
            Completing::Buffer { at } if at == base.len() => editor
                .buffer_candidates(false)
                .into_iter()
                .map(|c| Candidate::new(c.text))
                .collect(),
            _ => Vec::new(),
        }
    }

    fn enters(&self, candidate: &str) -> bool {
        candidate.ends_with('/')
    }
}

// ----- the commands -----------------------------------------------------------------------------

/// The range's lines, or the current line.
fn lines_or_current(
    ed: &Editor,
    buffer: BufferId,
    call: &ExCall,
) -> Result<(usize, usize), WireError> {
    if let Some(range) = call.range {
        return Ok(range);
    }
    let buf = ed.buf(buffer)?;
    let line = buf.line_of(buf.point());
    Ok((line, line))
}

/// The range's lines, or every line.
fn lines_or_all(ed: &Editor, buffer: BufferId, call: &ExCall) -> Result<(usize, usize), WireError> {
    match call.range {
        Some(range) => Ok(range),
        None => Ok((0, ed.buf(buffer)?.len_lines() - 1)),
    }
}

/// The text of lines `first..=last`, each with its line break.
fn lines_text(
    ed: &Editor,
    buffer: BufferId,
    first: usize,
    last: usize,
) -> Result<String, WireError> {
    let buf = ed.buf(buffer)?;
    let mut text = buf.substring(buf.line_start(first), buf.line_end(last))?;
    text.push('\n');
    Ok(text)
}

/// A count at the end of an argument (`:d 3`): that many lines from the range's last line.
/// The register an ex command's argument names before its count (`:d a 3`, `:y A`,
/// `:pu a`), and the rest: a digit is a count, not a register.
fn ex_register(arg: &str) -> (Option<char>, &str) {
    let arg = arg.trim_start();
    match arg.chars().next() {
        Some(c) if !c.is_ascii_digit() && crate::evil::registers::is_register(c) => {
            (Some(c), &arg[c.len_utf8()..])
        }
        _ => (None, arg),
    }
}

fn count_lines(
    range: (usize, usize),
    arg: &str,
    len_lines: usize,
) -> Result<(usize, usize), WireError> {
    let arg = arg.trim();
    if arg.is_empty() {
        return Ok(range);
    }
    let n: usize = arg
        .parse()
        .map_err(|_| ex_error(format!("Trailing characters: {arg}")))?;
    if n == 0 {
        return Err(ex_error("Positive count required"));
    }
    let first = range.1;
    Ok((first, (first + n - 1).min(len_lines - 1)))
}

fn write_command(ed: &mut Editor, buffer: BufferId, call: &ExCall) -> Result<(), WireError> {
    let arg = call.arg.trim();
    if arg.starts_with('!') {
        return Err(ex_error("Writing to a command is not supported"));
    }
    let buf = ed.buf(buffer)?;
    let whole = call
        .range
        .is_none_or(|(first, last)| first == 0 && last + 1 == buf.len_lines());
    if arg.is_empty() {
        // A remote buffer's file is on its host: saved there (remote-files R164).
        if ed.buffer_file_name(buffer).is_none() {
            return Err(ex_error("No file name"));
        }
        if !whole && !call.bang {
            return Err(ex_error("Use ! to write partial buffer"));
        }
        if !whole && ed.buffer_file(buffer).is_none() {
            return Err(ex_error(
                "A part of a buffer is not written to a file on another machine",
            ));
        }
        if !whole {
            let path = ed.buffer_file(buffer).expect("checked").to_owned();
            return ed.write_copy(buffer, &path, call.range);
        }
        return ed.save_buffer_in_background(buffer);
    }
    let path = ed.expand_path(arg, &ed.directory_here(buffer, ":w")?);
    let own = ed.buffer_file(buffer) == Some(path.as_path());
    if own && whole {
        return ed.save_buffer_in_background(buffer);
    }
    let exists = ed.broker.files().metadata(&path).is_ok();
    if exists && !call.bang && !own {
        return Err(ex_error("File exists (add ! to override)"));
    }
    if ed.buffer_file(buffer).is_none() && whole {
        // A buffer without a file visits the one it is written to, as in vim.
        return ed.write_file(buffer, &path);
    }
    ed.write_copy(buffer, &path, if whole { None } else { call.range })
}

/// `:q` and `:q!` once written: close the window, or quit edom from its last.
fn quit(ed: &mut Editor, bang: bool) -> Result<(), WireError> {
    let call = ExCall {
        bang,
        ..ExCall::default()
    };
    run_with_call(ed, "evil-quit", call, None)
}

/// `:qa`: quit edom, asking about unsaved changes unless `bang`.
fn quit_all(ed: &mut Editor, bang: bool) -> Result<(), WireError> {
    if bang {
        ed.request_quit();
        return Ok(());
    }
    run_nested(ed, "save-buffers-kill-terminal", Vec::new())
}

fn write_all(ed: &mut Editor) -> Result<usize, WireError> {
    let mut buffers = ed.modified_file_buffers();
    // Remote buffers too: each is handed to its host's save queue.
    buffers.extend(ed.modified_remote_buffers());
    for buffer in &buffers {
        ed.save_buffer_in_background(*buffer)?;
        // One asks first (its file changed on disk): the rest wait for the next :wall.
        if ed.minibuffer().is_some() {
            break;
        }
    }
    Ok(buffers.len())
}

/// The buffer of the current workspace that `name` names: its name, or the only name
/// that contains it.
fn buffer_named(ed: &Editor, name: &str) -> Result<BufferId, WireError> {
    if let Some(id) = ed.find_buffer_here(name) {
        return Ok(id);
    }
    let folded = name.to_lowercase();
    let found: Vec<BufferId> = ed
        .scoped_buffers(ed.current_workspace())
        .into_iter()
        .filter(|id| {
            ed.buffer_name(*id)
                .is_some_and(|n| n.to_lowercase().contains(&folded))
        })
        .collect();
    match found.as_slice() {
        [one] => Ok(*one),
        [] => Err(ex_error(format!("No matching buffer for {name}"))),
        _ => Err(ex_error(format!("More than one match for {name}"))),
    }
}

/// Parse `s/pattern/replacement/flags`'s argument: `/pattern/replacement/flags`.
fn split_substitute(arg: &str) -> Result<Option<(String, String, String)>, WireError> {
    let mut chars = arg.chars();
    let Some(delim) = chars.next() else {
        return Ok(None);
    };
    if delim.is_alphanumeric() || matches!(delim, '\\' | '"' | '|' | ' ') {
        // `:s g` and the like: flags for the last substitute.
        return Ok(None);
    }
    let rest: Vec<char> = chars.collect();
    let mut parts = vec![String::new()];
    let mut i = 0;
    while i < rest.len() && parts.len() < 3 {
        let c = rest[i];
        if c == '\\' && i + 1 < rest.len() {
            if rest[i + 1] == delim {
                parts.last_mut().expect("one part").push(delim);
            } else {
                let part = parts.last_mut().expect("one part");
                part.push('\\');
                part.push(rest[i + 1]);
            }
            i += 2;
            continue;
        }
        if c == delim {
            parts.push(String::new());
            i += 1;
            continue;
        }
        parts.last_mut().expect("one part").push(c);
        i += 1;
    }
    let flags: String = rest[i..].iter().collect();
    let mut parts = parts.into_iter();
    let pattern = parts.next().unwrap_or_default();
    let replacement = parts.next().unwrap_or_default();
    let flags = format!("{}{}", parts.next().unwrap_or_default(), flags);
    Ok(Some((pattern, replacement, flags.trim().to_owned())))
}

/// The replacement for one match: `&` and `\0` are the match, `\1` to `\9` its groups,
/// `\n` and `\r` a line break, `\t` a tab, `~` the previous replacement; `\u` and `\l` change
/// the case of the next character, `\U` and `\L` of everything up to `\E` or `\e`.
fn expand(replacement: &str, caps: &regex::Captures<'_>) -> String {
    #[derive(Clone, Copy, PartialEq)]
    enum Case {
        None,
        Upper,
        Lower,
    }
    let mut out = String::new();
    let mut one = Case::None;
    let mut all = Case::None;
    let put = |text: &str, out: &mut String, one: &mut Case, all: Case| {
        for c in text.chars() {
            let case = if *one != Case::None { *one } else { all };
            *one = Case::None;
            match case {
                Case::Upper => out.extend(c.to_uppercase()),
                Case::Lower => out.extend(c.to_lowercase()),
                Case::None => out.push(c),
            }
        }
    };
    let chars: Vec<char> = replacement.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        i += 1;
        match c {
            '&' => put(
                caps.get(0).map_or("", |m| m.as_str()),
                &mut out,
                &mut one,
                all,
            ),
            '\\' if i < chars.len() => {
                let next = chars[i];
                i += 1;
                match next {
                    '0'..='9' => {
                        let n = next.to_digit(10).unwrap_or(0) as usize;
                        put(
                            caps.get(n).map_or("", |m| m.as_str()),
                            &mut out,
                            &mut one,
                            all,
                        );
                    }
                    'n' | 'r' => put("\n", &mut out, &mut one, all),
                    't' => put("\t", &mut out, &mut one, all),
                    'u' => one = Case::Upper,
                    'l' => one = Case::Lower,
                    'U' => all = Case::Upper,
                    'L' => all = Case::Lower,
                    'e' | 'E' => all = Case::None,
                    other => put(&other.to_string(), &mut out, &mut one, all),
                }
            }
            c => put(&c.to_string(), &mut out, &mut one, all),
        }
    }
    out
}

/// One match a confirming substitute asks about: where, and what replaces it.
#[derive(Debug, Clone)]
struct Found {
    start: usize,
    end: usize,
    with: String,
}

/// The matches of `regex` in lines `first..=last`, with their replacements: the first of
/// each line, or all with `every`.
fn find_matches(
    ed: &Editor,
    buffer: BufferId,
    (first, last): (usize, usize),
    regex: &Regex,
    replacement: &str,
    every: bool,
) -> Result<Vec<Found>, WireError> {
    let buf = ed.buf(buffer)?;
    let mut found = Vec::new();
    // How many bytes the replacements so far add (less what they take away): every one is
    // computed before the buffer changes, and the whole fails past the bound (R95).
    let mut growth: i128 = 0;
    for line in first..=last.min(buf.len_lines() - 1) {
        let start = buf.line_start(line);
        let text = buf.substring(start, buf.line_end(line))?;
        for caps in regex.captures_iter(&text) {
            let m = caps.get(0).expect("group 0");
            let from = start + text[..m.start()].chars().count();
            let to = from + m.as_str().chars().count();
            let with = expand(replacement, &caps);
            growth += with.len() as i128 - m.as_str().len() as i128;
            if growth > SUBSTITUTE_GROWTH_MAX as i128 {
                return Err(ex_error("the substitution would make more than 64 MiB"));
            }
            found.push(Found {
                start: from,
                end: to,
                with,
            });
            if !every {
                break;
            }
        }
    }
    Ok(found)
}

/// Make the replacements `found`, as one transaction, and leave point at the first non-blank
/// of the line of the last one.
fn replace_all(ed: &mut Editor, buffer: BufferId, found: &[Found]) -> Result<(), WireError> {
    let Some(last) = found.last() else {
        return Ok(());
    };
    let last_start = last.start;
    ed.edit(buffer, TxnSource::User, None, |rec| {
        for f in found.iter().rev() {
            rec.delete(f.start, f.end)?;
            rec.insert(f.start, &f.with)?;
        }
        let buf = rec.buffer();
        let line = buf.line_of(last_start.min(buf.len_chars()));
        rec.set_point(motion::first_non_blank(buf, line))
    })?;
    let lines: std::collections::BTreeSet<usize> = {
        let buf = ed.buf(buffer)?;
        found
            .iter()
            .map(|f| buf.line_of(f.start.min(buf.len_chars())))
            .collect()
    };
    if found.len() > 1 {
        ed.set_message(format!(
            "{} substitutions on {} line{}",
            found.len(),
            lines.len(),
            if lines.len() == 1 { "" } else { "s" }
        ));
    }
    Ok(())
}

fn substitute(
    ed: &mut Editor,
    buffer: BufferId,
    range: (usize, usize),
    pattern: &str,
    replacement: &str,
    flags: &str,
) -> Result<(), WireError> {
    let pattern = if pattern.is_empty() {
        ed.evil
            .ex
            .last_substitute
            .as_ref()
            .map(|(p, _, _)| p.clone())
            .or_else(|| ed.last_search().map(regex_quote))
            .ok_or_else(|| ex_error("No previous regular expression"))?
    } else {
        pattern.to_owned()
    };
    // `~` alone is the previous replacement.
    let previous = ed
        .evil
        .ex
        .last_substitute
        .as_ref()
        .map(|(_, r, _)| r.clone())
        .unwrap_or_default();
    let replacement = replace_tilde(replacement, &previous);
    let ignore_case = if flags.contains('I') {
        Some(false)
    } else if flags.contains('i') {
        Some(true)
    } else {
        None
    };
    for flag in flags.chars() {
        if !"gicIne&".contains(flag) && !flag.is_ascii_digit() && flag != ' ' {
            return Err(ex_error(format!("Trailing characters: {flags}")));
        }
    }
    let regex = compile(&pattern, ignore_case)?;
    ed.evil.ex.last_substitute = Some((pattern.clone(), replacement.clone(), flags.to_owned()));
    let found = find_matches(ed, buffer, range, &regex, &replacement, flags.contains('g'))?;
    if found.is_empty() {
        if flags.contains('e') {
            return Ok(());
        }
        return Err(ex_error(format!("Pattern not found: {pattern}")));
    }
    if flags.contains('n') {
        ed.set_message(format!("{} matches", found.len()));
        return Ok(());
    }
    if flags.contains('c') {
        return confirm_next(ed, buffer, found, 0, Vec::new());
    }
    replace_all(ed, buffer, &found)
}

fn replace_tilde(replacement: &str, previous: &str) -> String {
    let mut out = String::new();
    let mut chars = replacement.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                out.push('\\');
                if let Some(next) = chars.next() {
                    out.push(next);
                }
            }
            '~' => out.push_str(previous),
            c => out.push(c),
        }
    }
    out
}

/// Ask about match `at` of a confirming substitute, `yes` holding the matches accepted so
/// far. `y` replaces, `n` skips, `a` replaces this and the rest, `l` this and stops, `q`
/// (or leaving the prompt) stops.
fn confirm_next(
    ed: &mut Editor,
    buffer: BufferId,
    found: Vec<Found>,
    at: usize,
    yes: Vec<Found>,
) -> Result<(), WireError> {
    let Some(this) = found.get(at).cloned() else {
        return replace_all(ed, buffer, &yes);
    };
    ed.set_point(buffer, this.start)?;
    let question = format!("Replace with {} (y/n/a/q/l)? ", this.with);
    let candidates = ["y", "n", "a", "q", "l"]
        .into_iter()
        .map(Candidate::new)
        .collect();
    ed.prompt(
        Prompt::call(question, move |ed, answer| {
            let mut yes = yes.clone();
            match answer {
                "y" => {
                    yes.push(this.clone());
                    confirm_next(ed, buffer, found.clone(), at + 1, yes)?;
                }
                "n" => confirm_next(ed, buffer, found.clone(), at + 1, yes)?,
                "a" => {
                    yes.extend(found[at..].iter().cloned());
                    replace_all(ed, buffer, &yes)?;
                }
                "l" => {
                    yes.push(this.clone());
                    replace_all(ed, buffer, &yes)?;
                }
                _ => replace_all(ed, buffer, &yes)?,
            }
            Ok(AfterPrompt::Done)
        })
        .candidates(candidates)
        .require_match(true),
    )
}

/// `:g/pattern/command` (or with `inverted`, `:v` and `:g!`): run the ex command on every
/// line of the range (all lines by default) that matches, or does not.
fn global(
    ed: &mut Editor,
    buffer: BufferId,
    call: &ExCall,
    inverted: bool,
) -> Result<(), WireError> {
    if ed.evil.ex.in_global {
        return Err(ex_error("Cannot do :global recursive"));
    }
    let inverted = inverted != call.bang;
    let arg = call.arg.as_str();
    let mut chars = arg.chars();
    let Some(delim) = chars.next().filter(|c| !c.is_alphanumeric() && *c != ' ') else {
        return Err(ex_error("Regular expression missing from :global"));
    };
    let rest: String = chars.collect();
    let mut reader_pattern = String::new();
    let mut command = String::new();
    let mut escaped = false;
    let mut in_pattern = true;
    for c in rest.chars() {
        if in_pattern {
            if escaped {
                if c != delim {
                    reader_pattern.push('\\');
                }
                reader_pattern.push(c);
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == delim {
                in_pattern = false;
            } else {
                reader_pattern.push(c);
            }
        } else {
            command.push(c);
        }
    }
    let pattern = if reader_pattern.is_empty() {
        ed.evil
            .ex
            .last_substitute
            .as_ref()
            .map(|(p, _, _)| p.clone())
            .or_else(|| ed.last_search().map(regex_quote))
            .ok_or_else(|| ex_error("No previous regular expression"))?
    } else {
        reader_pattern
    };
    let regex = compile(&pattern, None)?;
    let (first, last) = lines_or_all(ed, buffer, call)?;
    let command = match command.trim() {
        "" => "p".to_owned(),
        other => other.to_owned(),
    };
    let buf = ed.buf(buffer)?;
    let mut starts = Vec::new();
    let mut printed = Vec::new();
    for line in first..=last {
        let text = buf.substring(buf.line_start(line), buf.line_end(line))?;
        if regex.is_match(&text) != inverted {
            if starts.len() == GLOBAL_LINES_MAX {
                return Err(ex_error(format!(
                    "`:g` matched more than {GLOBAL_LINES_MAX} lines"
                )));
            }
            starts.push(buf.line_start(line));
            printed.push(text);
        }
    }
    if starts.is_empty() {
        let message = if inverted {
            format!("Pattern found in every line: {pattern}")
        } else {
            format!("Pattern not found: {pattern}")
        };
        ed.set_message(message);
        return Ok(());
    }
    if matches!(command.as_str(), "p" | "print" | "#" | "nu" | "number") {
        ed.set_message(printed.join("\n"));
        return Ok(());
    }
    let marks: Vec<MarkId> = match ed.tree.buffer_mut(buffer) {
        Some(leaf) => starts.iter().map(|pos| leaf.add_mark(*pos)).collect(),
        None => return Ok(()),
    };
    // `:normal` types its keys after this command, on each of the lines.
    let normal = parse(ed, buffer, &command)
        .ok()
        .filter(|line| ex_command(&line.name) == Some("evil-ex-normal"));
    if let Some(line) = normal {
        ed.evil.ex.pending_normal.push(PendingNormal {
            buffer,
            lines: marks,
            keys: line.arg,
        });
        return Ok(());
    }
    let mut result = Ok(());
    ed.evil.ex.in_global = true;
    for mark in &marks {
        let Some(pos) = ed.buffer(buffer).and_then(|b| b.mark(*mark)) else {
            continue;
        };
        let line_start = match ed.buf(buffer) {
            Ok(buf) => buf.line_start(buf.line_of(pos)),
            Err(error) => {
                result = Err(error);
                break;
            }
        };
        if let Err(error) = ed.set_point(buffer, line_start) {
            result = Err(error);
            break;
        }
        if let Err(error) = ed.evil_ex_execute(&command) {
            result = Err(error);
            break;
        }
        if ed.current != buffer {
            break;
        }
    }
    ed.evil.ex.in_global = false;
    if let Some(leaf) = ed.tree.buffer_mut(buffer) {
        for mark in marks {
            leaf.remove_mark(mark);
        }
    }
    result
}

impl Editor {
    /// Type the keys `:normal` left waiting, on each of their lines, as one undo step.
    /// Runs after the command that asked has finished.
    pub(crate) fn evil_run_pending_normal(&mut self) {
        let mut pending = std::mem::take(&mut self.evil.ex.pending_normal);
        // At the top, the keys are a playback of their own: one round a line, in slices
        // between frames, `C-g` stops it, one undo step (spec/input/kmacro.md#R126).
        if pending.len() == 1 && self.kmacro_may_schedule() {
            if let Some(job) = pending.pop() {
                let keys = job.keys.chars().map(normal_key).collect();
                self.kmacro_play_normal(job.buffer, job.lines, keys);
                self.evil.tainted = true;
                return;
            }
        }
        // Inside another command it is typed there and then, for at most INLINE_TIME or
        // until the owner asks to stop.
        let began = (self.monotonic)();
        let mut stopped: Option<String> = None;
        // As for `.`, the keys typed are not recorded and leaving insert state does not
        // end the undo step.
        let replaying = std::mem::replace(&mut self.evil.replaying, true);
        // Each line's keys are a unit of their own, recorded for `.` as Vim's are; the keys
        // of the line that ran `:normal` wait meanwhile.
        let outer_unit = self.evil_take_unit();
        // Keys that run `:normal` again run inside this one, to a depth of
        // NORMAL_DEPTH_MAX (R96).
        self.evil.ex.normal_depth += 1;
        for job in pending {
            let group = self.fresh_group();
            let outer = self.held_group.replace(group);
            let total = job.lines.len();
            for (done, mark) in job.lines.iter().enumerate() {
                if stopped.is_some() {
                    break;
                }
                let long = (self.monotonic)().saturating_duration_since(began)
                    > crate::kmacro::INLINE_TIME;
                if long || self.kmacro_interrupted() {
                    let why = match long {
                        true => format!(
                            "it ran {} s inside another command, which cannot be played in \
                             slices",
                            crate::kmacro::INLINE_TIME.as_secs()
                        ),
                        false => "stopped by C-g".to_owned(),
                    };
                    stopped = Some(format!(
                        ":normal stopped after {done} of {total} lines: {why}"
                    ));
                    break;
                }
                if self.current != job.buffer && self.switch_to_buffer(job.buffer).is_err() {
                    break;
                }
                let Some(pos) = self.buffer(job.buffer).and_then(|b| b.mark(*mark)) else {
                    continue;
                };
                let start = match self.buffer(job.buffer) {
                    Some(buf) => buf.line_start(buf.line_of(pos)),
                    None => break,
                };
                let _ = self.set_point(job.buffer, start);
                if self.evil.state != EvilState::Normal {
                    self.evil_set_state(EvilState::Normal);
                }
                self.evil.unit.clear();
                for c in job.keys.chars() {
                    let chord = normal_key(c);
                    if matches!(self.replay_key(chord), KeyOutcome::Remote(_))
                        || self.evil.ex.normal_refused
                    {
                        break;
                    }
                }
                // Whatever the keys left unfinished is ended, as vim does.
                self.evil_cancel_pending();
                if self.minibuffer().is_some() {
                    self.abort_prompt();
                }
                if self.evil.state != EvilState::Normal {
                    self.evil_set_state(EvilState::Normal);
                }
                // What the keys left unfinished in insert state is ended as by ESC, and is
                // the last change if it changed something (`:normal Afoo`, Vim's).
                self.evil_end_unit_here();
            }
            self.held_group = outer;
            if let Some(leaf) = self.tree.buffer_mut(job.buffer) {
                for mark in job.lines {
                    leaf.remove_mark(mark);
                }
            }
            self.evil_fix_cursor();
        }
        self.evil.ex.normal_depth -= 1;
        // A `:normal` playback around it ends its line when one inside was refused.
        if self.evil.ex.normal_depth == 0 && self.kmacro_normal_depth() == 0 {
            self.evil.ex.normal_refused = false;
        }
        self.evil.replaying = replaying;
        self.evil_restore_unit(outer_unit);
        self.evil.tainted = true;
        if let Some(stopped) = stopped {
            self.set_message(stopped);
        }
    }
}

/// The key `:normal` types for character `c` of its argument.
fn normal_key(c: char) -> crate::KeyChord {
    match c {
        '\n' | '\r' => "RET".parse().expect("a key"),
        '\t' => "TAB".parse().expect("a key"),
        '\u{1b}' => "ESC".parse().expect("a key"),
        c => crate::KeyChord::char(c),
    }
}

/// `:sort`: sort the lines of the range (all by default). `!` reverses, `i` ignores
/// case, `n` sorts by the first number on each line, `u` keeps one of equal lines.
fn sort(ed: &mut Editor, buffer: BufferId, call: &ExCall) -> Result<(), WireError> {
    let (first, last) = lines_or_all(ed, buffer, call)?;
    let flags = call.arg.as_str();
    for flag in flags.chars() {
        if !"inu ".contains(flag) {
            return Err(ex_error(format!("Invalid argument: {flags}")));
        }
    }
    let (fold, numeric, unique) = (
        flags.contains('i'),
        flags.contains('n'),
        flags.contains('u'),
    );
    let number = |line: &str| -> Option<i64> {
        let start = line.find(|c: char| c.is_ascii_digit())?;
        let neg = line[..start].ends_with('-');
        let digits: String = line[start..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        let n: i64 = digits.parse().ok()?;
        Some(if neg { -n } else { n })
    };
    let buf = ed.buf(buffer)?;
    let text = buf.substring(buf.line_start(first), buf.line_end(last))?;
    let mut lines: Vec<&str> = text.split('\n').collect();
    let key = |a: &str, b: &str| -> std::cmp::Ordering {
        if numeric {
            // Lines without a number come first, as in vim.
            number(a).cmp(&number(b))
        } else if fold {
            a.to_lowercase().cmp(&b.to_lowercase())
        } else {
            a.cmp(b)
        }
    };
    lines.sort_by(|a, b| key(a, b));
    if unique {
        lines.dedup_by(|a, b| key(a, b) == std::cmp::Ordering::Equal);
    }
    if call.bang {
        lines.reverse();
    }
    let sorted = lines.join("\n");
    if sorted == text {
        return Ok(());
    }
    let (start, end) = (buf.line_start(first), buf.line_end(last));
    ed.edit(buffer, TxnSource::User, None, |rec| {
        rec.delete(start, end)?;
        rec.insert(start, &sorted)?;
        rec.set_point(start)
    })?;
    Ok(())
}

/// Delete lines `first..=last` and store them linewise.
fn delete_lines(
    ed: &mut Editor,
    buffer: BufferId,
    first: usize,
    last: usize,
    store: bool,
) -> Result<(), WireError> {
    let text = lines_text(ed, buffer, first, last)?;
    if store {
        commands::store(ed, text, true, true)?;
    }
    let buf = ed.buf(buffer)?;
    let is_last = last + 1 >= buf.len_lines();
    let (from, to) = if !is_last {
        (buf.line_start(first), buf.line_start(last + 1))
    } else {
        (buf.line_start(first).saturating_sub(1), buf.len_chars())
    };
    ed.edit(buffer, TxnSource::User, None, |rec| {
        rec.delete(from, to)?;
        let buf = rec.buffer();
        let line = first.min(buf.len_lines() - 1);
        rec.set_point(motion::first_non_blank(buf, line))
    })?;
    Ok(())
}

/// Put `text` (lines, each ending in a line break) below line `after`, or above the first
/// line when `after` is `None`. Point goes to the first non-blank of the last line put.
fn put_lines(
    ed: &mut Editor,
    buffer: BufferId,
    after: Option<usize>,
    text: &str,
) -> Result<(), WireError> {
    let mut body = text.to_owned();
    if !body.ends_with('\n') {
        body.push('\n');
    }
    let added = body.matches('\n').count();
    ed.edit(buffer, TxnSource::User, None, |rec| {
        let buf = rec.buffer();
        let first = match after {
            None => {
                rec.insert(0, &body)?;
                0
            }
            Some(line) if line + 1 < buf.len_lines() => {
                rec.insert(buf.line_start(line + 1), &body)?;
                line + 1
            }
            Some(line) => {
                let end = buf.len_chars();
                rec.insert(end, "\n")?;
                rec.insert(end + 1, body.strip_suffix('\n').unwrap_or(&body))?;
                line + 1
            }
        };
        let last = first + added - 1;
        let last = last.min(rec.buffer().len_lines() - 1);
        rec.set_point(motion::first_non_blank(rec.buffer(), last))
    })?;
    Ok(())
}

/// The line an address argument (`:m 0`, `:t $`) names: `None` for line 0.
fn target_line(ed: &Editor, buffer: BufferId, arg: &str) -> Result<Option<usize>, WireError> {
    let parsed = parse(ed, buffer, arg)?;
    if !parsed.name.is_empty() || parsed.range.is_none() {
        return Err(ex_error(format!("Invalid address: {arg}")));
    }
    if parsed.zero {
        return Ok(None);
    }
    Ok(parsed.range.map(|(_, last)| last))
}

fn shift(ed: &mut Editor, buffer: BufferId, call: &ExCall, right: bool) -> Result<(), WireError> {
    let times = 1 + call
        .arg
        .chars()
        .take_while(|c| *c == '>' || *c == '<')
        .count();
    let rest: String = call
        .arg
        .chars()
        .skip_while(|c| *c == '>' || *c == '<')
        .collect();
    let buf_lines = ed.buf(buffer)?.len_lines();
    let (first, last) = count_lines(lines_or_current(ed, buffer, call)?, &rest, buf_lines)?;
    let width = ed.evil.ex.shiftwidth * times;
    block::shift_lines(ed, buffer, first, last, width, right, None)
}

fn set_option(ed: &mut Editor, arg: &str) -> Result<(), WireError> {
    let arg = arg.trim();
    if arg.is_empty() || arg == "all" {
        ed.set_message(format!("shiftwidth={}", ed.evil.ex.shiftwidth));
        return Ok(());
    }
    for item in arg.split_whitespace() {
        let (name, value) = match item.split_once(['=', ':']) {
            Some((name, value)) => (name, Some(value)),
            None => (item.trim_end_matches('?'), None),
        };
        match name {
            "shiftwidth" | "sw" => match value {
                Some(value) => {
                    let n: usize = value
                        .parse()
                        .ok()
                        .filter(|n| *n > 0 && *n <= 80)
                        .ok_or_else(|| ex_error(format!("Invalid argument: {item}")))?;
                    ed.evil.ex.shiftwidth = n;
                }
                None => ed.set_message(format!("shiftwidth={}", ed.evil.ex.shiftwidth)),
            },
            _ => return Err(ex_error(format!("Unknown option: {name}"))),
        }
    }
    Ok(())
}

/// `:!command`: run `command` with `/bin/sh` in the buffer's directory, which must be
/// trusted. Its output goes to [`SHELL_OUTPUT_BUFFER`], or to the echo area when it is one
/// line.
fn shell_command(ed: &mut Editor, buffer: BufferId, call: &ExCall) -> Result<(), WireError> {
    use crate::process::{Principal, ProcessCommand};

    if call.range.is_some() {
        return Err(ex_error(
            "Filtering lines through a command is not supported",
        ));
    }
    let command = call.arg.trim().to_owned();
    if command.is_empty() {
        return Err(ex_error("Argument required"));
    }
    // In a buffer of a host's it runs there, the trust asked of the remote directory (R96).
    let dir = ed.process_directory(buffer);
    if !ed.trusted_or_ask(&dir, ":! would run a shell command") {
        return Err(ed.untrusted_error(&dir, ":!"));
    }
    let process_command = ProcessCommand::new("/bin/sh")
        .arg("-c")
        .arg(command.clone())
        .dir(&dir)
        .runs_code_from(&dir);
    let (sink, events) = channel::<ProcessEvent>();
    let process = ed
        .start_process_to(&process_command, &Principal::Core("evil-ex"), sink)
        .map_err(|error| ex_error(format!("Cannot run {command}: {}", error.message)))?;
    // The command reads nothing from edom: its input ends at once.
    let _ = ed.process_close_input(process);
    let inbox: Arc<Mutex<Vec<ProcessEvent>>> = Arc::default();
    let for_reader = inbox.clone();
    let waker = ed.broker.waker();
    let reader = std::thread::Builder::new()
        .name("edom-ex-shell".to_owned())
        .spawn(move || {
            for event in events {
                let end = matches!(event, ProcessEvent::Exit { .. });
                for_reader
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(event);
                if let Some(wake) = &waker {
                    wake();
                }
                if end {
                    break;
                }
            }
        });
    if reader.is_err() {
        ed.process_forget(process);
        return Err(ex_error(
            "Cannot start a thread to read the command's output",
        ));
    }
    ed.evil.ex.shell.push(ShellJob {
        process,
        command: command.clone(),
        inbox,
        output: String::new(),
    });
    ed.set_message(format!("Running {command}"));
    Ok(())
}

impl Editor {
    /// Take in what `:!` commands printed; show what a finished one printed. Returns
    /// whether anything happened.
    pub(crate) fn evil_shell_poll(&mut self) -> bool {
        if self.evil.ex.shell.is_empty() {
            return false;
        }
        let mut changed = false;
        let mut finished = Vec::new();
        for (i, job) in self.evil.ex.shell.iter_mut().enumerate() {
            let events =
                std::mem::take(&mut *job.inbox.lock().unwrap_or_else(PoisonError::into_inner));
            for event in events {
                changed = true;
                match event {
                    ProcessEvent::Output { text, .. } => job.output.push_str(&text),
                    ProcessEvent::Exit { code, .. } => finished.push((i, code)),
                }
            }
        }
        for (i, code) in finished.into_iter().rev() {
            let job = self.evil.ex.shell.remove(i);
            self.process_forget(job.process);
            self.evil_shell_show(&job, code);
        }
        changed
    }

    fn evil_shell_show(&mut self, job: &ShellJob, code: Option<i32>) {
        let output = job.output.strip_suffix('\n').unwrap_or(&job.output);
        let status = match code {
            Some(0) => String::new(),
            Some(code) => format!(" (exit {code})"),
            None => " (killed)".to_owned(),
        };
        if !output.contains('\n') {
            let text = if output.is_empty() {
                format!("{}{status}", job.command)
            } else {
                format!("{output}{status}")
            };
            self.set_message(text);
            return;
        }
        let buffer = match self.find_buffer_here(SHELL_OUTPUT_BUFFER) {
            Some(id) => id,
            None => self.create_buffer(SHELL_OUTPUT_BUFFER),
        };
        let _ = self.edit(buffer, TxnSource::Native, None, |rec| {
            let len = rec.buffer().len_chars();
            rec.delete(0, len)?;
            rec.insert(0, output)?;
            rec.set_point(0)
        });
        self.set_message(format!(
            "{}{status}: output in {SHELL_OUTPUT_BUFFER}",
            job.command
        ));
    }
}

/// The lines of the `:ls` list.
fn buffer_list(ed: &Editor) -> String {
    let current = ed.main_buffer();
    let last = ed.last_buffer();
    let mut out = Vec::new();
    for id in ed.scoped_buffers(ed.current_workspace()) {
        let Some(name) = ed.buffer_name(id) else {
            continue;
        };
        let Some(buf) = ed.buffer(id) else {
            continue;
        };
        let flag = if id == current {
            "%a"
        } else if Some(id) == last {
            "# "
        } else {
            "  "
        };
        let modified = if buf.is_modified() && ed.buffer_file_name(id).is_some() {
            "+"
        } else {
            " "
        };
        let line = buf.line_of(buf.point()) + 1;
        out.push(format!("{id:3} {flag} {modified} \"{name}\" line {line}"));
    }
    out.join("\n")
}

fn define(
    ed: &mut Editor,
    name: &str,
    effect: Effect,
    doc: &str,
    source: edom_protocol::SourceLoc,
    run: impl Fn(&mut Editor, &Invocation, ExCall) -> Result<(), WireError> + Send + Sync + 'static,
) {
    ed.define_command(Command::new(name, effect, doc, source).run(move |ed, inv| {
        let call = take_call(ed, inv);
        run(ed, inv, call)
    }));
}

/// Define the ex command line and its commands. Called with evil's other commands.
pub(crate) fn install(ed: &mut Editor) {
    use Effect::{External, Local, Reversible};

    ed.define_layer(EVIL_EX_LAYER, MINIBUFFER_PRECEDENCE + 10);
    ed.define_command(
        Command::new(
            "evil-ex",
            Local,
            "Read an ex command line (`:`) in the minibuffer and run it: a range, a command and \
             its argument. From visual state the range starts as the selection's lines ('<,'>); \
             with a count, as that many lines from the current one. What it does is the effect \
             of the command it names. <up> and <down> walk the history, TAB completes.",
            here!(),
        )
        .keys(&[(NORMAL, ":"), (VISUAL, ":")])
        .run(evil_ex),
    );
    ed.define_command(
        Command::new(
            "evil-ex-previous-history",
            Local,
            "The previous ex command line of the history, in place of the input.",
            here!(),
        )
        .keys(&[(EVIL_EX_LAYER, "<up>")])
        .run(|ed, inv| {
            run_nested_count(ed, "previous-history-element", inv.prefix_arg.unwrap_or(1))
        }),
    );
    ed.define_command(
        Command::new(
            "evil-ex-next-history",
            Local,
            "The next ex command line of the history, in place of the input.",
            here!(),
        )
        .keys(&[(EVIL_EX_LAYER, "<down>")])
        .run(|ed, inv| run_nested_count(ed, "next-history-element", inv.prefix_arg.unwrap_or(1))),
    );
    ed.bind_key_str(EVIL_EX_LAYER, "ESC", "minibuffer-keyboard-quit")
        .expect("the ex layer is defined");
    ed.define_command(
        Command::new(
            "evil-ex-delete-backward-char",
            Local,
            "Delete the character before point on the ex command line; on an empty line, leave \
             it, as vim does.",
            here!(),
        )
        .keys(&[(EVIL_EX_LAYER, "DEL")])
        .run(|ed, _| {
            let Some(minibuffer) = ed.minibuffer() else {
                return Ok(());
            };
            let buffer = minibuffer.buffer();
            let buf = ed.buf(buffer)?;
            if buf.len_chars() == 0 {
                ed.abort_prompt();
                return Ok(());
            }
            let point = buf.point();
            if point == 0 {
                return Ok(());
            }
            ed.edit(buffer, TxnSource::User, None, |rec| {
                rec.delete(point - 1, point)?;
                rec.set_point(point - 1)
            })?;
            Ok(())
        }),
    );
    let _ = MINIBUFFER_LAYER;

    // ----- files ---------------------------------------------------------------------------
    define(
        ed,
        "evil-write",
        External,
        "Write the buffer to its file (:w). With a file name, write it there, and a buffer \
         without a file visits it; an existing other file is replaced only with ! (:w!). \
         With a range, write those lines (to the buffer's own file only with !).",
        here!(),
        |ed, inv, call| write_command(ed, inv.buffer, &call),
    );
    define(
        ed,
        "evil-update",
        External,
        "Write the buffer to its file if it has unsaved changes (:update).",
        here!(),
        |ed, inv, call| {
            if ed.buffer_modified(inv.buffer) || !call.arg.is_empty() {
                write_command(ed, inv.buffer, &call)?;
            }
            Ok(())
        },
    );
    define(
        ed,
        "evil-save-and-close",
        External,
        "Write the buffer (:wq, as :w), then close the window or quit as evil-quit does.",
        here!(),
        |ed, inv, call| {
            write_command(ed, inv.buffer, &call)?;
            // The save asks first (the file changed on disk, FILES-0016): no quit yet.
            if ed.minibuffer().is_some() {
                return Ok(());
            }
            quit(ed, call.bang)
        },
    );
    define(
        ed,
        "evil-save-modified-and-close",
        External,
        "Write the buffer if it has unsaved changes (:x, :xit, :exit), then close the window \
         or quit as evil-quit does.",
        here!(),
        |ed, inv, call| {
            let modified =
                ed.buffer_modified(inv.buffer) && ed.buffer_file_name(inv.buffer).is_some();
            if modified || !call.arg.is_empty() {
                write_command(ed, inv.buffer, &call)?;
            }
            if ed.minibuffer().is_some() {
                return Ok(());
            }
            quit(ed, call.bang)
        },
    );
    define(
        ed,
        "evil-write-all",
        External,
        "Write every buffer with unsaved changes to its file (:wall).",
        here!(),
        |ed, _, _| {
            let n = write_all(ed)?;
            ed.set_message(match n {
                0 => "No buffer has unsaved changes".to_owned(),
                1 => "1 buffer written".to_owned(),
                n => format!("{n} buffers written"),
            });
            Ok(())
        },
    );
    define(
        ed,
        "evil-quit-all",
        External,
        "Quit edom (:qall). Asks first if a buffer has unsaved changes, unless given ! \
         (:qa!), which quits without asking.",
        here!(),
        |ed, _, call| quit_all(ed, call.bang),
    );
    define(
        ed,
        "evil-save-and-quit",
        External,
        "Write every buffer with unsaved changes, then quit edom (:wqall, :xall).",
        here!(),
        |ed, _, _| {
            write_all(ed)?;
            if ed.minibuffer().is_none() {
                ed.request_quit();
            }
            Ok(())
        },
    );
    define(
        ed,
        "evil-edit",
        External,
        "Visit a file (:e file). Without one, read the buffer's file again (:e), which is \
         refused when the buffer has unsaved changes unless given ! (:e!), which discards \
         them (one undo step).",
        here!(),
        |ed, inv, call| {
            let arg = call.arg.trim();
            if !arg.is_empty() {
                return run_nested(ed, "find-file", vec![Value::Str(arg.to_owned())]);
            }
            if ed.buffer_file_name(inv.buffer).is_none()
                && ed.directory_shown(inv.buffer).is_none()
                && !ed.is_remote_buffer(inv.buffer)
            {
                return Err(ex_error("No file name"));
            }
            if ed.buffer_modified(inv.buffer) && !call.bang {
                return Err(ex_error("No write since last change (add ! to override)"));
            }
            ed.revert_buffer(inv.buffer)
        },
    );
    define(
        ed,
        "evil-ex-read",
        External,
        "Insert a file's text below the current line or the range's last line (:r file); \
         :0r puts it above the first line.",
        here!(),
        |ed, inv, call| {
            let arg = call.arg.trim();
            if arg.starts_with('!') {
                return Err(ex_error("Reading a command's output is not supported"));
            }
            ed.refuse_in_remote_buffer(inv.buffer, ":r")?;
            let path = match arg {
                "" => ed
                    .buffer_file(inv.buffer)
                    .map(std::path::Path::to_owned)
                    .ok_or_else(|| ex_error("No file name"))?,
                arg => ed.expand_path(arg, &ed.default_directory(inv.buffer)),
            };
            let text = ed.read_file(&path)?;
            let after = if call.zero {
                None
            } else {
                Some(lines_or_current(ed, inv.buffer, &call)?.1)
            };
            if text.is_empty() {
                return Ok(());
            }
            put_lines(ed, inv.buffer, after, &text)
        },
    );
    define(
        ed,
        "evil-ex-pwd",
        Local,
        "Show the buffer's directory (:pwd).",
        here!(),
        |ed, inv, _| {
            // A remote buffer's directory is its host's (remote-files R163).
            let shown = match ed.default_directory_name(inv.buffer) {
                crate::remote::FileName::Remote(dir) => ed.shown_remote_name(&dir),
                crate::remote::FileName::Local(dir) => dir.display().to_string(),
            };
            ed.set_message(shown);
            Ok(())
        },
    );
    define(
        ed,
        "evil-ex-cd",
        Local,
        "Make a directory the buffer's directory (:cd dir), the one relative file names, \
         :pwd and new terminals start from, as Emacs's cd. Without a directory, the home \
         directory.",
        here!(),
        |ed, inv, call| {
            let arg = call.arg.trim();
            let base = ed.directory_here(inv.buffer, ":cd")?;
            let dir = match arg {
                "" => ed
                    .broker
                    .files()
                    .home_dir()
                    .ok_or_else(|| ex_error("No home directory"))?,
                arg => ed.expand_path(arg, &base),
            };
            let is_dir = ed
                .broker
                .files()
                .metadata(&dir)
                .is_ok_and(|m| m.kind == crate::fs::FileKind::Dir);
            if !is_dir {
                return Err(ex_error(format!(
                    "Can't find directory \"{}\" in cdpath",
                    ed.abbreviate_path(&dir)
                )));
            }
            ed.set_message(dir.display().to_string());
            ed.evil.ex.dirs.insert(inv.buffer, dir);
            Ok(())
        },
    );

    // ----- buffers and windows -------------------------------------------------------------
    define(
        ed,
        "evil-buffer",
        Local,
        "Switch to a buffer of the workspace by name (:b name): its name, or the only name \
         that contains it.",
        here!(),
        |ed, _, call| {
            let arg = call.arg.trim();
            if arg.is_empty() {
                return Ok(());
            }
            let id = buffer_named(ed, arg)?;
            ed.switch_to_buffer(id)
        },
    );
    define(
        ed,
        "evil-next-buffer",
        Local,
        "Go to the next buffer of the workspace (:bnext), with a count that many.",
        here!(),
        |ed, _, call| {
            let n = call.arg.trim().parse::<i64>().unwrap_or(1);
            run_nested_count(ed, "next-buffer", n)
        },
    );
    define(
        ed,
        "evil-prev-buffer",
        Local,
        "Go to the previous buffer of the workspace (:bprevious), with a count that many.",
        here!(),
        |ed, _, call| {
            let n = call.arg.trim().parse::<i64>().unwrap_or(1);
            run_nested_count(ed, "previous-buffer", n)
        },
    );
    define(
        ed,
        "evil-delete-buffer",
        Local,
        "Remove the buffer, or the one named (:bd name). A buffer with unsaved changes to a \
         file is removed after a yes, or at once with ! (:bd!).",
        here!(),
        |ed, inv, call| {
            let arg = call.arg.trim();
            let id = match arg {
                "" => inv.buffer,
                name => buffer_named(ed, name)?,
            };
            if call.bang {
                return run_nested(ed, crate::files::KILL_DISCARD, vec![Value::Int(id as i64)]);
            }
            let name = ed.buffer_name(id).unwrap_or("").to_owned();
            run_nested(ed, "kill-buffer", vec![Value::Str(name)])
        },
    );
    define(
        ed,
        "evil-show-buffers",
        Local,
        "List the workspace's buffers in the echo area (:ls): id, % for the current one and \
         # for the one before, + for unsaved changes, name, line.",
        here!(),
        |ed, _, _| {
            let list = buffer_list(ed);
            ed.set_message(list);
            Ok(())
        },
    );
    define(
        ed,
        "evil-buffer-new",
        Local,
        "Show a new empty buffer in the selected window (:enew).",
        here!(),
        |ed, _, _| {
            let id = ed.create_buffer("*new*");
            ed.switch_to_buffer(id)
        },
    );
    for (name, split, key) in [
        ("evil-ex-split", "evil-window-split", ":split"),
        ("evil-ex-vsplit", "evil-window-vsplit", ":vsplit"),
    ] {
        define(
            ed,
            name,
            Local,
            &format!(
                "Split the selected window ({key}), as {split}; with a file name, visit the \
                 file in the new window. With a count, the new window's size."
            ),
            here!(),
            move |ed, _, call| {
                let size = call.range.map(|(_, last)| last as i64 + 1);
                match size {
                    Some(n) => run_nested_count(ed, split, n)?,
                    None => run_nested(ed, split, Vec::new())?,
                }
                let arg = call.arg.trim();
                if !arg.is_empty() {
                    run_nested(ed, "find-file", vec![Value::Str(arg.to_owned())])?;
                }
                Ok(())
            },
        );
    }
    define(
        ed,
        "evil-window-vnew",
        Local,
        "Split the selected window to the right and show a new empty buffer there (:vnew).",
        here!(),
        |ed, _, _| {
            run_nested(ed, "evil-window-vsplit", Vec::new())?;
            let id = ed.create_buffer("*new*");
            ed.switch_to_buffer(id)
        },
    );

    // ----- editing -------------------------------------------------------------------------
    define(
        ed,
        "evil-ex-substitute",
        Reversible,
        "Replace what an Emacs regular expression matches on the lines of the range (the \
         current line by default): :s/pattern/replacement/flags. Flags: g every match of a \
         line, i ignore case, I respect case (otherwise case matters only if the pattern has \
         an upper-case letter), c ask about each (y n a q l), n count only, e no error. In \
         the replacement & and \\0 are the match, \\1 to \\9 its groups, \\n and \\r a line \
         break, ~ the previous replacement, \\u \\l \\U \\L \\E change case. An empty \
         pattern is the last one. One undo step.",
        here!(),
        |ed, inv, call| {
            let range = lines_or_current(ed, inv.buffer, &call)?;
            match split_substitute(&call.arg)? {
                Some((pattern, replacement, flags)) => {
                    substitute(ed, inv.buffer, range, &pattern, &replacement, &flags)
                }
                None => {
                    // `:s` alone, or with flags: the last substitute again.
                    let (pattern, replacement, _) = ed
                        .evil
                        .ex
                        .last_substitute
                        .clone()
                        .ok_or_else(|| ex_error("No previous substitute regular expression"))?;
                    let flags = call.arg.trim().trim_start_matches('&').to_owned();
                    substitute(ed, inv.buffer, range, &pattern, &replacement, &flags)
                }
            }
        },
    );
    define(
        ed,
        "evil-ex-repeat-substitute",
        Reversible,
        "Repeat the last substitute on the range (:&), with its flags too (:&&).",
        here!(),
        |ed, inv, call| {
            let range = lines_or_current(ed, inv.buffer, &call)?;
            let (pattern, replacement, flags) = ed
                .evil
                .ex
                .last_substitute
                .clone()
                .ok_or_else(|| ex_error("No previous substitute regular expression"))?;
            let keep = call.arg.starts_with('&');
            let flags = if keep {
                flags
            } else {
                call.arg.trim().to_owned()
            };
            substitute(ed, inv.buffer, range, &pattern, &replacement, &flags)
        },
    );
    define(
        ed,
        "evil-ex-global",
        Reversible,
        "Run an ex command on every line of the range (all lines by default) that an Emacs \
         regular expression matches: :g/pattern/command, :g!/pattern/command for the lines it \
         does not match. Without a command, show the lines. :g/pattern/normal keys types the \
         keys on each line. One undo step.",
        here!(),
        |ed, inv, call| global(ed, inv.buffer, &call, false),
    );
    define(
        ed,
        "evil-ex-global-inverted",
        Reversible,
        "Run an ex command on every line of the range that an Emacs regular expression does \
         not match: :v/pattern/command.",
        here!(),
        |ed, inv, call| global(ed, inv.buffer, &call, true),
    );
    define(
        ed,
        "evil-ex-normal",
        Reversible,
        "Type keys in normal state on each line of the range, the current line by default \
         (:normal keys). Each character is one key. One undo step.",
        here!(),
        |ed, inv, call| {
            let (first, last) = lines_or_current(ed, inv.buffer, &call)?;
            let keys = call.arg.trim_start().to_owned();
            if keys.is_empty() {
                return Err(ex_error("Argument required"));
            }
            if ed.evil.ex.normal_depth + ed.kmacro_normal_depth() >= NORMAL_DEPTH_MAX {
                ed.evil.ex.normal_refused = true;
                return Err(ex_error(format!(
                    ":normal runs :normal more than {NORMAL_DEPTH_MAX} deep"
                )));
            }
            let buf = ed.buf(inv.buffer)?;
            let starts: Vec<usize> = (first..=last).map(|l| buf.line_start(l)).collect();
            let lines = match ed.tree.buffer_mut(inv.buffer) {
                Some(leaf) => starts.into_iter().map(|p| leaf.add_mark(p)).collect(),
                None => return Ok(()),
            };
            ed.evil.ex.pending_normal.push(PendingNormal {
                buffer: inv.buffer,
                lines,
                keys,
            });
            Ok(())
        },
    );
    define(
        ed,
        "evil-ex-nohighlight",
        Local,
        "Stop showing the last search's match count (:nohlsearch).",
        here!(),
        |ed, _, _| {
            ed.search_forget_landed();
            Ok(())
        },
    );
    define(
        ed,
        "evil-ex-sort",
        Reversible,
        "Sort the lines of the range, all lines by default (:sort). ! reverses; flags i \
         ignore case, n by the first number, u one of equal lines.",
        here!(),
        |ed, inv, call| sort(ed, inv.buffer, &call),
    );
    define(
        ed,
        "evil-ex-delete",
        Reversible,
        "Delete the lines of the range, the current line by default, into the register \
         (:d); a count after it is that many lines from the range's end (:d 3).",
        here!(),
        |ed, inv, call| {
            let len = ed.buf(inv.buffer)?.len_lines();
            // A register's name may come before the count (`:d a 3`).
            let (register, arg) = ex_register(&call.arg);
            let (first, last) = count_lines(lines_or_current(ed, inv.buffer, &call)?, arg, len)?;
            ed.evil.registers.pending = register;
            delete_lines(ed, inv.buffer, first, last, true)
        },
    );
    define(
        ed,
        "evil-ex-yank",
        Local,
        "Copy the lines of the range, the current line by default, into the register (:y).",
        here!(),
        |ed, inv, call| {
            let len = ed.buf(inv.buffer)?.len_lines();
            let (register, arg) = ex_register(&call.arg);
            let (first, last) = count_lines(lines_or_current(ed, inv.buffer, &call)?, arg, len)?;
            let text = lines_text(ed, inv.buffer, first, last)?;
            ed.evil.registers.pending = register;
            commands::store(ed, text, true, false)
        },
    );
    define(
        ed,
        "evil-ex-put",
        Reversible,
        "Put the register on lines of its own below the current line or the range's last \
         (:put); above with ! or after line 0.",
        here!(),
        |ed, inv, call| {
            let (register, rest) = ex_register(&call.arg);
            if !rest.trim().is_empty() {
                return Err(ex_error(format!("Trailing characters: {}", rest.trim())));
            }
            let name = register.unwrap_or('"');
            let text = ed
                .evil_read_register(name, crate::evil::registers::ReadFor::Put)?
                .map(|entry| entry.text)
                .filter(|t| !t.is_empty())
                .ok_or_else(|| ex_error(format!("Nothing in register {name}")))?;
            let line = lines_or_current(ed, inv.buffer, &call)?.1;
            let after = if call.zero || (call.bang && line == 0) {
                None
            } else if call.bang {
                Some(line - 1)
            } else {
                Some(line)
            };
            put_lines(ed, inv.buffer, after, &text)
        },
    );
    define(
        ed,
        "evil-ex-join",
        Reversible,
        "Join the lines of the range (:j), the current line and the next by default.",
        here!(),
        |ed, inv, call| {
            let (first, last) = lines_or_current(ed, inv.buffer, &call)?;
            let last = if first == last { first + 1 } else { last };
            let n = (last - first + 1) as i64;
            let start = ed.buf(inv.buffer)?.line_start(first);
            ed.set_point(inv.buffer, start)?;
            run_nested_count(ed, "evil-join", n)
        },
    );
    for (name, right, key) in [
        ("evil-ex-shift-right", true, ">"),
        ("evil-ex-shift-left", false, "<"),
    ] {
        define(
            ed,
            name,
            Reversible,
            &format!(
                "Shift the lines of the range by the shift width (:{key}; :{key}{key} twice), \
                 the current line by default."
            ),
            here!(),
            move |ed, inv, call| shift(ed, inv.buffer, &call, right),
        );
    }
    define(
        ed,
        "evil-ex-move",
        Reversible,
        "Move the lines of the range below the line given (:m 0, :m $, :'<,'>m 'a).",
        here!(),
        |ed, inv, call| {
            let (first, last) = lines_or_current(ed, inv.buffer, &call)?;
            let target = target_line(ed, inv.buffer, &call.arg)?;
            if target.is_some_and(|t| t >= first && t <= last) {
                if target == Some(last) || target.is_some_and(|t| t + 1 == first) {
                    return Ok(());
                }
                return Err(ex_error("Cannot move a range of lines into itself"));
            }
            let text = lines_text(ed, inv.buffer, first, last)?;
            let n = last - first + 1;
            delete_lines(ed, inv.buffer, first, last, false)?;
            let after = target.map(|t| if t > last { t - n } else { t });
            put_lines(ed, inv.buffer, after, &text)
        },
    );
    define(
        ed,
        "evil-ex-copy",
        Reversible,
        "Copy the lines of the range below the line given (:t 0, :co $).",
        here!(),
        |ed, inv, call| {
            let (first, last) = lines_or_current(ed, inv.buffer, &call)?;
            let target = target_line(ed, inv.buffer, &call.arg)?;
            let text = lines_text(ed, inv.buffer, first, last)?;
            put_lines(ed, inv.buffer, target, &text)
        },
    );
    define(
        ed,
        "evil-ex-set",
        Local,
        "Set an option (:set name=value) or show it (:set name?). The options: shiftwidth \
         (sw), how far > and < shift.",
        here!(),
        |ed, _, call| set_option(ed, &call.arg),
    );

    // ----- marks, registers, help, shell ---------------------------------------------------
    define(
        ed,
        "evil-show-marks",
        Local,
        "List the marks in the echo area (:marks), or the ones named (:marks aB).",
        here!(),
        |ed, inv, call| {
            let only: Vec<char> = call.arg.chars().filter(|c| !c.is_whitespace()).collect();
            let rows: Vec<String> = ed
                .evil_marks_list(inv.buffer)
                .into_iter()
                .filter(|(name, ..)| only.is_empty() || only.contains(name))
                .map(|(name, line, col, text)| format!(" {name} {line:6} {col:4} {text}"))
                .collect();
            if rows.is_empty() {
                return Err(ex_error("No marks set"));
            }
            ed.set_message(format!("mark line  col file/text\n{}", rows.join("\n")));
            Ok(())
        },
    );
    define(
        ed,
        "evil-delete-marks",
        Local,
        "Delete the marks named (:delm a, :delm a-d, :delm A), or every lowercase mark of \
         the buffer (:delm!).",
        here!(),
        |ed, inv, call| {
            if !call.bang && call.arg.trim().is_empty() {
                return Err(ex_error("Argument required"));
            }
            ed.evil_delete_marks(inv.buffer, &call.arg, call.bang)
        },
    );
    define(
        ed,
        "evil-show-registers",
        Local,
        "List the registers that hold something (:registers, :display), or those named \
         (:reg a0): each with its kind (c characters, l lines, b block), name and the start \
         of its text. The unnamed register \" is the newest entry of the kill ring.",
        here!(),
        |ed, _, call| {
            let only: Vec<char> = call.arg.chars().filter(|c| !c.is_whitespace()).collect();
            let rows: Vec<String> = ed
                .evil_registers()
                .into_iter()
                .filter(|(name, _)| only.is_empty() || only.contains(name))
                .map(|(name, entry)| {
                    format!(
                        "  {}  \"{name}   {}",
                        entry.kind.letter(),
                        crate::evil::registers::shown(&entry.text)
                    )
                })
                .collect();
            if rows.is_empty() {
                return Err(ex_error("No registers hold anything"));
            }
            ed.set_message(format!("Type Name Content\n{}", rows.join("\n")));
            Ok(())
        },
    );
    define(
        ed,
        "evil-help",
        Local,
        "Describe a command (:help name), as describe-function does; without a name, ask for \
         one.",
        here!(),
        |ed, _, call| {
            let arg = call.arg.trim();
            if arg.is_empty() {
                return run_nested(ed, "describe-function", Vec::new());
            }
            let name = ex_command(arg.trim_start_matches(':'))
                .filter(|_| arg.starts_with(':'))
                .map(str::to_owned)
                .unwrap_or_else(|| arg.to_owned());
            if ed.command(&name).is_none() {
                return Err(ex_error(format!("Sorry, no help for {arg}")));
            }
            crate::minibuffer::describe_command_named(ed, &name);
            Ok(())
        },
    );
    define(
        ed,
        "evil-shell-command",
        External,
        "Run a shell command with /bin/sh in the buffer's directory (:!command), which must \
         be trusted (trust-directory). Its output goes to the echo area, or, when it is \
         longer than a line, to *Shell Command Output*.",
        here!(),
        |ed, inv, call| shell_command(ed, inv.buffer, &call),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every form of every name, from its shortest to its full name, resolves to that
    /// name's command: the table's order decides nothing, since no typed name reaches two
    /// entries' minimums.
    // spec: input/evil#R86
    // spec: input/evil#R62
    #[test]
    fn every_abbreviation_from_the_minimum_is_its_own_command() {
        for (full, min, command) in EX_COMMANDS {
            for len in *min..=full.len() {
                let typed = &full[..len];
                assert_eq!(ex_command(typed), Some(*command), ":{typed} is :{full}");
                let reached: Vec<&str> = EX_COMMANDS
                    .iter()
                    .filter(|(other, m, _)| typed.len() >= *m && other.starts_with(typed))
                    .map(|(other, _, _)| *other)
                    .collect();
                assert_eq!(reached, [*full], ":{typed} reaches only :{full}");
            }
        }
    }

    // spec: input/evil#R62
    // spec: input/evil#R86
    #[test]
    fn names_resolve_as_vim_abbreviates_them() {
        assert_eq!(ex_command("w"), Some("evil-write"));
        assert_eq!(ex_command("wa"), Some("evil-write-all"));
        assert_eq!(ex_command("wq"), Some("evil-save-and-close"));
        assert_eq!(ex_command("wqa"), Some("evil-save-and-quit"));
        assert_eq!(ex_command("x"), Some("evil-save-modified-and-close"));
        assert_eq!(ex_command("xa"), Some("evil-save-and-quit"));
        assert_eq!(ex_command("q"), Some("evil-quit"));
        assert_eq!(ex_command("qa"), Some("evil-quit-all"));
        assert_eq!(ex_command("s"), Some("evil-ex-substitute"));
        assert_eq!(ex_command("se"), Some("evil-ex-set"));
        assert_eq!(ex_command("sor"), Some("evil-ex-sort"));
        assert_eq!(ex_command("so"), None);
        assert_eq!(ex_command("sp"), Some("evil-ex-split"));
        assert_eq!(ex_command("re"), Some("evil-ex-read"));
        assert_eq!(ex_command("red"), Some("evil-redo"));
        assert_eq!(ex_command("reg"), Some("evil-show-registers"));
        assert_eq!(ex_command("delm"), Some("evil-delete-marks"));
        assert_eq!(ex_command("del"), Some("evil-ex-delete"));
        assert_eq!(ex_command("marks"), Some("evil-show-marks"));
        assert_eq!(ex_command("m"), Some("evil-ex-move"));
        assert_eq!(ex_command("noh"), Some("evil-ex-nohighlight"));
        assert_eq!(ex_command("no"), None);
        assert_eq!(ex_command("norm"), Some("evil-ex-normal"));
        assert_eq!(ex_command("b"), Some("evil-buffer"));
        assert_eq!(ex_command("bn"), Some("evil-next-buffer"));
        assert_eq!(ex_command("ls"), Some("evil-show-buffers"));
        assert_eq!(ex_command("frob"), None);
    }

    #[test]
    fn substitute_arguments_split_on_their_delimiter() {
        let split = |arg: &str| split_substitute(arg).unwrap();
        assert_eq!(split("/a/b/g"), Some(("a".into(), "b".into(), "g".into())));
        assert_eq!(
            split("#a/b#c#"),
            Some(("a/b".into(), "c".into(), String::new()))
        );
        assert_eq!(
            split("/a\\/b/c"),
            Some(("a/b".into(), "c".into(), String::new()))
        );
        assert_eq!(
            split("/a"),
            Some(("a".into(), String::new(), String::new()))
        );
        assert_eq!(
            split("/\\(x\\)/\\1/"),
            Some(("\\(x\\)".into(), "\\1".into(), String::new()))
        );
        assert_eq!(split(""), None);
        assert_eq!(split("g"), None);
    }

    #[test]
    fn replacements_expand_groups_case_and_line_breaks() {
        let regex = compile("\\(a\\)\\(b\\)", None).unwrap();
        let caps = regex.captures("ab").unwrap();
        assert_eq!(expand("[&]", &caps), "[ab]");
        assert_eq!(expand("\\2\\1", &caps), "ba");
        assert_eq!(expand("\\u\\1x", &caps), "Ax");
        assert_eq!(expand("\\U&\\Ez", &caps), "ABz");
        assert_eq!(expand("x\\ny", &caps), "x\ny");
        assert_eq!(expand("\\&", &caps), "&");
    }

    #[test]
    fn the_range_of_the_input_is_its_base_for_completion() {
        assert_eq!(range_len("w"), 0);
        assert_eq!(range_len("%s"), 1);
        assert_eq!(range_len("'<,'>s"), 5);
        assert_eq!(range_len(".,+3d"), 4);
        assert_eq!(range_len("/fo\\/o/d"), 7);
        assert!(matches!(completing("e "), Completing::File { at: 2 }));
        assert!(matches!(completing("b x"), Completing::Buffer { at: 2 }));
        assert!(matches!(completing("s/x/"), Completing::Nothing));
        assert!(matches!(completing("%so"), Completing::Name));
    }
}
