//! Evaluating Lisp from a buffer, and describing the Lisp's variables (decision 0040).
//!
//! `eval-region`, `eval-buffer`, `eval-last-sexp` and `eval-expression` are native
//! commands that do the part only the core can: what is selected, the sexp that ends at
//! point (after the cursor's character in evil's normal state, as evil does), the
//! buffer's file and which Lisp it is in. Then they hand the text to the Lisp command
//! [`CONTROL_EVAL`] ([`Editor::then_run_lisp`]), which evaluates it in the running control
//! Lisp as an init file's forms are: `define-command`, `leader`, `bind-key`, `set-…` and
//! `package-set` take effect at once, and a command defined again replaces the old one.
//! That is one `invoke`, with the invoke budget and off the render thread, and whatever
//! the forms edit is one undo step. The result, or the error with its file and line, goes
//! to the echo area and *Messages*.
//!
//! - **Which Lisp.** A buffer of a `.rkt` file whose first line is `#lang control`, or a
//!   buffer that visits no file (`*scratch*`), is control Lisp. Every other buffer is
//!   refused with a message: `.el` files too, because elisp-lite runs Elisp only as
//!   guarded packages (`elisp-package` in an init file), and a `#lang racket` file would
//!   be Racket with every power.
//! - **Who may.** Only the owner, by a key, `M-x` or a prompt they answered: a Lisp command
//!   that runs one of these through `run-command` is refused, so a guarded package cannot
//!   get its text evaluated with the owner's rights. They are `external`.
//! - **Trust.** The text evaluated is the text in the buffer, which the owner chose to
//!   evaluate, so it needs no trust of the directory. What it could pull in does: a
//!   `require` there loads only files of the owner's configuration directory that the
//!   host checked (`lisp/init/eval.rkt`).
//!
//! `describe-variable` asks Lisp ([`CONTROL_DESCRIBE_VARIABLE`]), which knows the control
//! Lisp's variables and asks the core for the packages' settings; it reads the name with
//! `completing-read` (decision 0075) and describes a setting with
//! [`DESCRIBE_PACKAGE_SETTING`].

use edom_protocol::{BufferId, Effect, Value, WireError};

use crate::command::Command;
use crate::command::Invocation;
use crate::editor::{Editor, GLOBAL_LAYER};
use crate::evil::EvilState;
use crate::here;
use crate::minibuffer::{Prompt, PromptAction, BAD_INPUT};

/// Error kind of a command that needs the Lisp runtime when none is running (the host's
/// `NO_LISP`).
pub const NO_LISP: &str = "no-lisp";

/// Error kind of a buffer that is not in a Lisp edom evaluates.
pub const NOT_LISP: &str = "not-lisp";

/// The Lisp command that evaluates control Lisp text (`lisp/init/eval.rkt`). Its
/// arguments: what is evaluated (`"region"`, `"buffer"`, `"sexp"`, `"expression"`), the
/// text, the file it is from or `()`, the buffer's name, and the line the text starts on
/// (from 1).
pub const CONTROL_EVAL: &str = "control-eval";

/// The Lisp command behind `describe-variable`: with a name, describes it; without, reads
/// one.
pub const CONTROL_DESCRIBE_VARIABLE: &str = "control-describe-variable";

/// Say what a package's setting is.
pub const DESCRIBE_PACKAGE_SETTING: &str = "describe-package-setting";

/// The first line of a control Lisp file.
const CONTROL_LANG: &str = "#lang control";

/// Refuse when a Lisp command asked for `who`.
fn only_the_owner(ed: &mut Editor, who: &str) -> Result<(), WireError> {
    if ed.running_for_lisp() {
        return Err(WireError::new(
            edom_protocol::error_kind::EFFECT_DENIED,
            format!("{who} runs only from a key or M-x, not for a Lisp command"),
        ));
    }
    if ed
        .decide_now(crate::principal::RequestKind::Evaluate { what: who })
        .is_err()
    {
        return Err(WireError::new(
            edom_protocol::error_kind::EFFECT_DENIED,
            format!(
                "{who} runs only from a key or M-x, not for {}",
                ed.principal().label()
            ),
        ));
    }
    Ok(())
}

/// Check that `buffer` holds control Lisp, and return its file, if it visits one.
fn control_lisp(ed: &Editor, buffer: BufferId, who: &str) -> Result<Value, WireError> {
    let refuse = |what: String| Err(WireError::new(NOT_LISP, format!("{who}: {what}")));
    if ed.is_web_page(buffer) || ed.is_terminal(buffer) || ed.is_pdf(buffer) {
        return refuse("only text buffers are evaluated".to_owned());
    }
    if ed.minibuffer().is_some_and(|m| m.buffer() == buffer) {
        return refuse("the minibuffer is not evaluated".to_owned());
    }
    let Some(file) = ed.buffer_file(buffer).map(|f| f.to_owned()) else {
        return Ok(Value::nil());
    };
    let name = file
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    match file.extension().and_then(|e| e.to_str()) {
        Some("rkt") => {
            let first = first_line(ed, buffer);
            if first.trim() != CONTROL_LANG {
                let lang = if first.starts_with("#lang") {
                    first.trim().to_owned()
                } else {
                    "not #lang control".to_owned()
                };
                return refuse(format!(
                    "{name} is {lang}: only the control Lisp (#lang control) is evaluated"
                ));
            }
        }
        Some("el") => {
            return refuse(format!(
                "{name} is Elisp: edom evaluates the control Lisp only; Elisp libraries load \
                 as packages, with (elisp-package \"{name}\") in init.rkt"
            ))
        }
        _ => return refuse(format!("{name} is not a control Lisp file (.rkt)")),
    }
    Ok(Value::Str(file.to_string_lossy().into_owned()))
}

fn first_line(ed: &Editor, buffer: BufferId) -> String {
    let Some(buf) = ed.buffer(buffer) else {
        return String::new();
    };
    let end = buf.line_end(0);
    buf.substring(0, end).unwrap_or_default()
}

/// Hand `text`, from `start` of `buffer`, to [`CONTROL_EVAL`].
fn evaluate(
    ed: &mut Editor,
    buffer: BufferId,
    what: &str,
    text: String,
    start: usize,
    file: Value,
) -> Result<(), WireError> {
    let line = ed.buffer(buffer).map_or(0, |buf| buf.line_of(start)) + 1;
    let name = ed.buffer_name(buffer).unwrap_or("").to_owned();
    ed.then_run_lisp(
        CONTROL_EVAL,
        vec![
            Value::Str(what.to_owned()),
            Value::Str(text),
            file,
            Value::Str(name),
            Value::Int(line as i64),
        ],
    );
    Ok(())
}

/// The sexp of `text` that ends at `end`, spaces before `end` left out, as its start and
/// end. `text` starts at a top-level form, or where the buffer does. Strings, `;` and
/// `#| |#` comments and `#\(` characters are read as Racket reads them, so a parenthesis in
/// one is not one; brackets and braces are parentheses. Quote marks before a sexp are part
/// of it.
pub fn sexp_ending_at(text: &[char], end: usize) -> Option<(usize, usize)> {
    let end = end.min(text.len());
    let delimiter =
        |c: char| c.is_whitespace() || matches!(c, '(' | ')' | '[' | ']' | '{' | '}' | '"' | ';');
    let mut open: Vec<usize> = Vec::new();
    // Every datum read, as (start, end), in the order they end.
    let mut read: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i < end {
        let c = text[i];
        match c {
            ';' => {
                while i < end && text[i] != '\n' {
                    i += 1;
                }
            }
            '"' => {
                let start = i;
                i += 1;
                while i < end && text[i] != '"' {
                    if text[i] == '\\' {
                        i += 1;
                    }
                    i += 1;
                }
                if i >= end {
                    // `end` is inside the string.
                    return None;
                }
                i += 1;
                read.push((start, i));
            }
            '(' | '[' | '{' => {
                open.push(i);
                i += 1;
            }
            ')' | ']' | '}' => {
                if let Some(start) = open.pop() {
                    read.push((start, i + 1));
                }
                i += 1;
            }
            '#' if text.get(i + 1) == Some(&'|') => {
                i += 2;
                while i + 1 < end && !(text[i] == '|' && text[i + 1] == '#') {
                    i += 1;
                }
                i += 2;
            }
            c if c.is_whitespace() => i += 1,
            _ => {
                let start = i;
                if c == '#' && text.get(i + 1) == Some(&'\\') {
                    // A character: `#\(` and `#\space` alike.
                    i = (i + 3).min(end);
                }
                while i < end && !delimiter(text[i]) {
                    i += 1;
                }
                read.push((start, i));
            }
        }
    }
    let mut last = end;
    while last > 0 && text[last - 1].is_whitespace() {
        last -= 1;
    }
    let (mut start, stop) = read.iter().rev().find(|(_, e)| *e == last).copied()?;
    while start > 0 && matches!(text[start - 1], '\'' | '`' | ',' | '@' | '#') {
        start -= 1;
    }
    Some((start, stop))
}

/// Where the sexp that ends at `end` of `buffer` might start: the start of the nearest line
/// at or before `end` that begins with `(`, or of the buffer.
fn top_level_start(ed: &Editor, buffer: BufferId, end: usize) -> usize {
    let Some(buf) = ed.buffer(buffer) else {
        return 0;
    };
    let mut line = buf.line_of(end.min(buf.len_chars()));
    loop {
        let start = buf.line_start(line);
        if start < end && buf.char_at(start) == Some('(') {
            return start;
        }
        if line == 0 {
            return 0;
        }
        line -= 1;
    }
}

fn eval_region(ed: &mut Editor, inv: &Invocation) -> Result<(), WireError> {
    only_the_owner(ed, "eval-region")?;
    let buffer = inv.buffer;
    let file = control_lisp(ed, buffer, "eval-region")?;
    let selection = ed
        .selection()
        .filter(|s| s.buffer == buffer)
        .ok_or_else(|| {
            WireError::new(
                BAD_INPUT,
                "eval-region: nothing is selected (select the forms with v or V first)",
            )
        })?;
    if selection.block.is_some() {
        return Err(WireError::new(
            BAD_INPUT,
            "eval-region: a block selection is not evaluated; select with v or V",
        ));
    }
    let text = ed.buf(buffer)?.substring(selection.start, selection.end)?;
    ed.evil_set_state(EvilState::Normal);
    evaluate(ed, buffer, "region", text, selection.start, file)
}

fn eval_buffer(ed: &mut Editor, inv: &Invocation) -> Result<(), WireError> {
    only_the_owner(ed, "eval-buffer")?;
    let buffer = inv.buffer;
    let file = control_lisp(ed, buffer, "eval-buffer")?;
    let text = ed.buf(buffer)?.text();
    evaluate(ed, buffer, "buffer", text, 0, file)
}

fn eval_last_sexp(ed: &mut Editor, inv: &Invocation) -> Result<(), WireError> {
    only_the_owner(ed, "eval-last-sexp")?;
    let buffer = inv.buffer;
    let file = control_lisp(ed, buffer, "eval-last-sexp")?;
    let buf = ed.buf(buffer)?;
    let point = buf.point();
    // In normal state the cursor is on a character, and the sexp ends after it.
    let normal = matches!(ed.evil_state_of(buffer), Some(EvilState::Normal));
    let end = if normal && buf.char_at(point).is_some_and(|c| c != '\n') {
        point + 1
    } else {
        point
    };
    let from = top_level_start(ed, buffer, end);
    let chars: Vec<char> = ed.buf(buffer)?.substring(from, end)?.chars().collect();
    let (start, stop) = sexp_ending_at(&chars, chars.len())
        .ok_or_else(|| WireError::new(BAD_INPUT, "eval-last-sexp: no sexp ends at point"))?;
    let text: String = chars[start..stop].iter().collect();
    evaluate(ed, buffer, "sexp", text, from + start, file)
}

fn eval_expression(ed: &mut Editor, inv: &Invocation) -> Result<(), WireError> {
    only_the_owner(ed, "eval-expression")?;
    match inv.args.first() {
        None => {
            let prompt = Prompt::new(
                "Eval: ",
                PromptAction::Command("eval-expression".to_owned()),
            )
            .history("eval-expression")
            // What is typed here runs with the owner's rights: Lisp may not type or
            // accept it.
            .owner_only();
            ed.prompt(prompt)
        }
        Some(Value::Str(text)) => {
            let name = ed.buffer_name(inv.buffer).unwrap_or("").to_owned();
            ed.then_run_lisp(
                CONTROL_EVAL,
                vec![
                    Value::Str("expression".to_owned()),
                    Value::Str(text.clone()),
                    Value::nil(),
                    Value::Str(name),
                    Value::Int(1),
                ],
            );
            Ok(())
        }
        Some(other) => Err(WireError::new(
            BAD_INPUT,
            format!("eval-expression takes the text of a form, not {other:?}"),
        )),
    }
}

fn describe_package_setting(ed: &mut Editor, inv: &Invocation) -> Result<(), WireError> {
    let [Value::Str(package), Value::Str(key)] = inv.args.as_slice() else {
        return Err(WireError::new(
            BAD_INPUT,
            "describe-package-setting takes a package and a setting",
        ));
    };
    let name = crate::package::full_setting_name(package, key);
    let page = ed
        .describe_setting_page(&name)
        .ok_or_else(|| WireError::new(BAD_INPUT, format!("no setting {name}")))?;
    ed.show_help(page)
}

pub(crate) fn install(ed: &mut Editor) {
    use Effect::{External, Local, Pure};
    // The Lisp half evaluates the text these commands hand it (SEC-0088).
    ed.mark_evaluates(CONTROL_EVAL);
    ed.define_command(
        Command::new(
            "eval-region",
            External,
            "Evaluate the selected forms in the control Lisp, as an init file's forms: commands, \
             keys and settings take effect at once. The buffer must be control Lisp (#lang \
             control, or a buffer that visits no file). The echo area says the result, or the \
             error with its line.",
            here!(),
        )
        .evaluates()
        .run(eval_region),
    );
    ed.define_command(
        Command::new(
            "eval-buffer",
            External,
            "Evaluate the whole buffer in the control Lisp, as eval-region does the selection. \
             A require of a sibling file imports it as it was loaded; evaluate that file to run \
             it again.",
            here!(),
        )
        .evaluates()
        .run(eval_buffer),
    );
    ed.define_command(
        Command::new(
            "eval-last-sexp",
            External,
            "Evaluate the sexp that ends at point in the control Lisp (in evil's normal state, \
             the one that ends with the cursor's character) and say its value.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-x C-e")])
        .evaluates()
        .run(eval_last_sexp),
    );
    ed.define_command(
        Command::new(
            "eval-expression",
            External,
            "Read a form in the minibuffer and evaluate it in the control Lisp, in the current \
             buffer, and say its value.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "M-:")])
        .evaluates()
        .run(eval_expression),
    );
    ed.define_command(
        Command::new(
            "describe-variable",
            Local,
            "Read the name of a variable of the control Lisp (a define in an init file or one \
             evaluated), of one of edom's settings (font, fill-column), of a package's setting or \
             of a hook (after-save-hook), and show in *Help* its type, value, default, where it is \
             defined and set and what it is for; for a hook, what runs on it. Given a name as an \
             argument, does not read one.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-h v")])
        .run(|ed, inv| {
            let args = match inv.args.first() {
                // Every setting is described here (decisions 0053, 0055), in *Help*.
                Some(Value::Str(name)) => {
                    match ed
                        .describe_setting_page(name)
                        .or_else(|| ed.describe_hook_page(name))
                    {
                        Some(page) => return ed.show_help(page),
                        None => vec![Value::Str(name.clone())],
                    }
                }
                // Lisp lists its variables and the packages' settings; these join them.
                _ => vec![Value::Bool(false), crate::settings::setting_candidates(ed)],
            };
            ed.then_run_lisp(CONTROL_DESCRIBE_VARIABLE, args);
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            DESCRIBE_PACKAGE_SETTING,
            Pure,
            "Show in *Help* what a package's setting is: what it takes, its value, its default \
             and its documentation. Arguments: the package and the setting.",
            here!(),
        )
        .run(describe_package_setting),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sexp(text: &str, end: usize) -> Option<String> {
        let chars: Vec<char> = text.chars().collect();
        sexp_ending_at(&chars, end).map(|(s, e)| chars[s..e].iter().collect())
    }

    #[test]
    fn the_sexp_that_ends_at_a_position() {
        let text = "(leader \"b y\" copy \"Copy\")\n(define x (list 1 2))";
        assert_eq!(
            sexp(text, 26).as_deref(),
            Some("(leader \"b y\" copy \"Copy\")")
        );
        assert_eq!(
            sexp(text, 27).as_deref(),
            Some("(leader \"b y\" copy \"Copy\")")
        );
        assert_eq!(
            sexp(text, text.chars().count()).as_deref(),
            Some("(define x (list 1 2))")
        );
        let inner = text.find("2)").unwrap() + 2;
        assert_eq!(sexp(text, inner).as_deref(), Some("(list 1 2)"));
        assert_eq!(sexp(text, inner - 1).as_deref(), Some("2"));
        assert_eq!(sexp(text, 7).as_deref(), Some("leader"));
        assert_eq!(sexp(text, 1), None, "only an open parenthesis");
    }

    #[test]
    fn strings_comments_characters_and_quotes() {
        assert_eq!(
            sexp("(f \")\" #\\) ; )\n)", 16).as_deref(),
            Some("(f \")\" #\\) ; )\n)")
        );
        assert_eq!(sexp("'(a b)", 6).as_deref(), Some("'(a b)"));
        assert_eq!(sexp("(f #| ) |# x)", 13).as_deref(), Some("(f #| ) |# x)"));
        assert_eq!(sexp("\"a b\"", 5).as_deref(), Some("\"a b\""));
        assert_eq!(sexp("\"a b", 3), None, "inside a string");
        assert_eq!(sexp("(a [b c])", 8).as_deref(), Some("[b c]"));
    }
}
