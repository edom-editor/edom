//! Vim's expression register `=` (spec/input/evil.md#R144 to R150): `"=` before `p` or
//! `P`, `@=`, and `C-r =` in insert state and in a prompt read an expression and use its
//! value, evaluated in the owner's control Lisp.
//!
//! - **Reading.** The expression is read in an owner-only prompt `=` (as `M-:`'s, so that
//!   no Lisp types or accepts it), without the typed-ahead delay of a question the owner
//!   did not ask for: the owner's own key opened it. `C-r =` in a prompt cannot open a
//!   second prompt (edom has no recursive minibuffers), so the prompt's own line becomes
//!   the expression's for a moment: its input is put aside, the label says `=`, `RET`
//!   evaluates and puts the input back with the value inserted where point was, and `C-g`
//!   puts it back as it was.
//! - **Evaluating.** The text goes to the Lisp command [`CONTROL_EVAL_REGISTER`] with a
//!   number chosen here, as `eval-expression` hands its text to `control-eval`: one invoke
//!   under the invoke budget, off the editor's thread; the editor goes on meanwhile (an
//!   overrun runs in the background as any command's, and `C-g` cancels it and forgets the
//!   expression). The Lisp side answers with [`EXPRESSION_VALUE`] and the same number: the
//!   value as text, at most [`VALUE_MAX`] bytes, or why it failed.
//! - **Who.** Only the owner: refused for a guarded package, remote control, a Lisp
//!   command, and keys a macro plays from text another program may have written (the kill
//!   ring's newest entry, the pasteboard); never in a password prompt.

use std::time::{Duration, Instant};

use edom_protocol::{BufferId, Effect, TxnSource, Value, WireError};

use crate::command::{Command, HandlerKind, Invocation};
use crate::editor::Editor;
use crate::here;
use crate::minibuffer::{Prompt, PromptAction, BAD_INPUT};

use super::registers::{register_error, RegisterKind, RegisterText};

/// The Lisp command that evaluates the expression (`lisp/init/eval.rkt`). Its arguments:
/// the number the value comes back with, and the expression's text.
pub const CONTROL_EVAL_REGISTER: &str = "control-eval-register";
/// The command the Lisp side answers with: the number, then the value's text, or `()` and
/// why it failed.
pub const EXPRESSION_VALUE: &str = "evil-expression-value";
/// The prompt's action: evaluate the expression read.
pub const EXPRESSION_EVAL: &str = "evil-expression-eval";
/// The most a value may be, in bytes (UTF-8).
pub const VALUE_MAX: usize = 64 * 1024;
/// The most an expression may be, in bytes.
const TEXT_MAX: usize = 64 * 1024;
/// A value that comes later than this after the expression was sent is not used: the owner
/// has gone on (editor's monotonic clock).
pub const VALUE_WAIT_MAX: Duration = Duration::from_secs(10);
/// The prompt's label.
const LABEL: &str = "=";

/// What a value is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExprUse {
    /// `"=p` and `"=P`: put it in `buffer`, `count` times, after or before point.
    Put {
        buffer: BufferId,
        after: bool,
        count: Option<usize>,
    },
    /// `C-r =` in insert state: insert it at point of `buffer`.
    Insert { buffer: BufferId },
    /// `C-r =` in a prompt: insert it at point of the prompt `serial`'s input.
    Prompt { serial: u64 },
    /// `@=`: type it as keys, `count` times.
    Keys { count: Option<usize> },
}

/// Where the owner was when an expression was sent: a value typed as keys or inserted is
/// used only while he is still there (spec/input/evil.md#R151).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Where {
    buffer: BufferId,
    state: super::EvilState,
    /// How many playbacks ran: one started since takes no spliced keys.
    playbacks: usize,
}

/// A prompt's line lent to an expression (`C-r =` in a prompt).
#[derive(Debug, Clone)]
pub(crate) struct PromptLine {
    serial: u64,
    input: String,
    point: usize,
    label: String,
}

/// The expression register's state.
#[derive(Debug, Default)]
pub(crate) struct Expression {
    /// The prompt `=` is open for this use.
    reading: Option<ExprUse>,
    /// Sent to Lisp: the number it comes back with, its use, when it was sent.
    waiting: Option<(i64, ExprUse, Instant, Where)>,
    /// The value the next put takes (`"=` then `p`).
    ready: Option<String>,
    line: Option<PromptLine>,
}

fn denied(text: impl Into<String>) -> WireError {
    WireError::new(edom_protocol::error_kind::EFFECT_DENIED, text)
}

/// A number no one else knows.
fn fresh_nonce() -> i64 {
    use ring::rand::SecureRandom;
    let mut bytes = [0u8; 8];
    if ring::rand::SystemRandom::new().fill(&mut bytes).is_err() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64);
        bytes = now.to_be_bytes();
    }
    (u64::from_be_bytes(bytes) & (i64::MAX as u64)) as i64
}

impl Editor {
    /// Why the expression register may not be used now, if it may not (R145).
    pub(crate) fn expression_refusal(&mut self) -> Option<WireError> {
        if let Err(refusal) = self.decide_now(crate::principal::RequestKind::Evaluate {
            what: "the expression register",
        }) {
            return Some(refusal.error);
        }
        if self.running_for_lisp() {
            return Some(denied(
                "The expression register is used from keys, not for a Lisp command",
            ));
        }
        if self.kmacro_plays_foreign_keys() {
            return Some(denied(
                "A macro played from the kill ring or the pasteboard may not use the \
                 expression register: another program may have written its keys",
            ));
        }
        if self.minibuffer().is_some_and(crate::Minibuffer::is_secret) {
            return Some(denied(
                "The expression register is not used in a password prompt",
            ));
        }
        if self.command_kind(CONTROL_EVAL_REGISTER) != Some(HandlerKind::Remote) {
            return Some(WireError::new(
                crate::eval::NO_LISP,
                "The expression register needs the control Lisp, which is not running",
            ));
        }
        // Only the owner's runtime's command is handed what the owner types at `=`, never
        // another principal's of that name (spec/input/evil.md#R155).
        if let Some(package) = self.command_package(CONTROL_EVAL_REGISTER) {
            if !self.is_owner_package(package) {
                return Some(denied(format!(
                    "The expression register's command is {}'s, not the owner's: nothing is sent to it",
                    crate::unicode::shown_name(package, 80)
                )));
            }
        }
        None
    }

    /// `"=`: the next put reads an expression.
    pub(crate) fn expression_name_register(&mut self) -> Result<(), WireError> {
        if let Some(why) = self.expression_refusal() {
            return Err(why);
        }
        self.evil.expression.ready = None;
        Ok(())
    }

    /// The value `"=` evaluated for the put that runs now, as the register's text: lines
    /// when it ends with a line break.
    pub(crate) fn expression_take_ready(&mut self) -> Option<RegisterText> {
        let text = self.evil.expression.ready.take()?;
        let kind = if text.ends_with('\n') {
            RegisterKind::Lines
        } else {
            RegisterKind::Chars
        };
        Some(RegisterText { text, kind })
    }

    /// Whether a value is ready for the put that runs now.
    pub(crate) fn expression_ready(&self) -> bool {
        self.evil.expression.ready.is_some()
    }

    /// Read an expression in the prompt `=` for `what`.
    pub(crate) fn expression_read(&mut self, what: ExprUse) -> Result<(), WireError> {
        if let Some(why) = self.expression_refusal() {
            return Err(why);
        }
        let prompt = Prompt::new(LABEL, PromptAction::Command(EXPRESSION_EVAL.to_owned()))
            .history("expression")
            // What is typed here runs with the owner's rights: Lisp may not type or
            // accept it.
            .owner_only()
            // The owner's own key opened it: what he types next is the expression.
            .typed_at_once();
        self.prompt(prompt)?;
        self.evil.expression.reading = Some(what);
        Ok(())
    }

    /// `C-r =` in a prompt: its line holds the expression until `RET` or `C-g`.
    pub(crate) fn expression_start_prompt_line(&mut self) -> Result<(), WireError> {
        if let Some(why) = self.expression_refusal() {
            return Err(why);
        }
        let minibuffer = self
            .minibuffer()
            .ok_or_else(|| WireError::new(BAD_INPUT, "No prompt is open"))?;
        let (serial, buffer) = (minibuffer.serial(), minibuffer.buffer());
        if self.evil.expression.line.is_some() {
            return Err(register_error("An expression is being read already"));
        }
        let buf = self.buf(buffer)?;
        let (input, point) = (buf.text(), buf.point());
        let label = self
            .minibuffer_relabel(LABEL.to_owned())
            .unwrap_or_default();
        self.evil.expression.line = Some(PromptLine {
            serial,
            input,
            point,
            label,
        });
        self.minibuffer_input_with_point("", 0)
    }

    /// The prompt's line lent to an expression, if it is the open prompt's.
    fn expression_line_open(&self) -> bool {
        let serial = self.minibuffer().map(crate::Minibuffer::serial);
        self.evil
            .expression
            .line
            .as_ref()
            .is_some_and(|line| Some(line.serial) == serial)
    }

    /// Give the prompt its line back: its input, point and label as they were.
    fn expression_line_restore(&mut self) -> Option<PromptLine> {
        let line = self.evil.expression.line.take()?;
        if self.minibuffer().map(crate::Minibuffer::serial) != Some(line.serial) {
            return None;
        }
        self.minibuffer_relabel(line.label.clone());
        let _ = self.minibuffer_input_with_point(&line.input, line.point);
        Some(line)
    }

    /// `RET` in a prompt whose line holds an expression: evaluate it, and give the line
    /// back. Returns whether it did (otherwise `RET` accepts the prompt as usual).
    pub(crate) fn expression_line_accept(&mut self) -> Result<bool, WireError> {
        if !self.expression_line_open() {
            self.evil.expression.line = None;
            return Ok(false);
        }
        let buffer = self.minibuffer().map(crate::Minibuffer::buffer);
        let text = match buffer {
            Some(buffer) => self.buf(buffer)?.text(),
            None => return Ok(false),
        };
        let Some(line) = self.expression_line_restore() else {
            return Ok(false);
        };
        if let Some(why) = self.expression_refusal() {
            return Err(why);
        }
        // Only keys the owner types at the top evaluate it: a playback, or `.`, stops
        // here as at the prompt `=` (spec/input/evil.md#R152).
        if self.kmacro_feeding_key() || self.evil.repeat.in_dot {
            return Err(register_error(
                "A macro or . typed C-r = into a prompt: the expression was not evaluated \
                 (only keys you type evaluate one)",
            ));
        }
        self.expression_send(
            &text,
            ExprUse::Prompt {
                serial: line.serial,
            },
        )?;
        Ok(true)
    }

    /// `C-g` in a prompt whose line holds an expression: the line goes back as it was, and
    /// the prompt stays. Returns whether it did.
    pub(crate) fn expression_line_cancel(&mut self) -> bool {
        if !self.expression_line_open() {
            self.evil.expression.line = None;
            return false;
        }
        self.expression_line_restore().is_some()
    }

    /// A prompt is accepted some other way (a click on a candidate) while its line holds
    /// an expression: the expression is forgotten.
    pub(crate) fn expression_line_forget(&mut self) {
        self.evil.expression.line = None;
    }

    /// Hand the expression `text` to the control Lisp, for `what`.
    fn expression_send(&mut self, text: &str, what: ExprUse) -> Result<(), WireError> {
        if text.trim().is_empty() {
            self.set_message("No expression: nothing was evaluated");
            return Ok(());
        }
        if text.len() > TEXT_MAX {
            return Err(register_error("The expression is longer than 64 KiB"));
        }
        let nonce = fresh_nonce();
        let now = (self.monotonic)();
        let here = Where {
            buffer: self.current_buffer(),
            state: self.evil.state,
            playbacks: self.kmacro_playbacks(),
        };
        self.evil.expression.waiting = Some((nonce, what, now, here));
        self.then_run_lisp(
            CONTROL_EVAL_REGISTER,
            vec![Value::Int(nonce), Value::Str(text.to_owned())],
        );
        Ok(())
    }

    /// The owner's runtime ended without being dropped (it crashed, it was killed): an
    /// awaited value is forgotten, saying so, and the register needs a runtime that
    /// defines `control-eval-register` again (spec/input/evil.md#R154).
    pub(crate) fn expression_runtime_gone(&mut self) {
        self.expression_forget(Some(
            "The Lisp runtime stopped: the expression was not evaluated",
        ));
        if self.command_kind(CONTROL_EVAL_REGISTER) == Some(HandlerKind::Remote) {
            self.remove_command(CONTROL_EVAL_REGISTER);
        }
    }

    /// `C-g`, or the runtime went: an expression waiting for its value is forgotten.
    pub(crate) fn expression_forget(&mut self, why: Option<&str>) {
        self.evil.expression.reading = None;
        self.evil.expression.ready = None;
        if self.evil.expression.waiting.take().is_some() {
            if let Some(why) = why {
                self.set_message(why.to_owned());
            }
        }
    }

    /// The value of the expression `nonce` came back: use it as it was asked for.
    fn expression_value(&mut self, inv: &Invocation) -> Result<(), WireError> {
        // Only the owner's control-eval-register answers (R145).
        let ours = self.running_for_lisp()
            && self.invoke_caller_name() == Some(CONTROL_EVAL_REGISTER)
            && self.foreign_lisp_caller().is_none()
            && self.allowed_now(crate::principal::RequestKind::Evaluate {
                what: EXPRESSION_VALUE,
            });
        if !ours {
            return Err(denied(format!(
                "{EXPRESSION_VALUE} is the answer of {CONTROL_EVAL_REGISTER} alone"
            )));
        }
        let nonce = match inv.args.first() {
            Some(Value::Int(n)) => *n,
            _ => return Err(WireError::new(BAD_INPUT, "No expression number")),
        };
        let Some((waiting, what, sent, here)) = self.evil.expression.waiting else {
            return Ok(());
        };
        if waiting != nonce {
            return Ok(());
        }
        self.evil.expression.waiting = None;
        if (self.monotonic)().saturating_duration_since(sent) > VALUE_WAIT_MAX {
            self.set_message("The expression's value came too late: it was not used");
            return Ok(());
        }
        let value = match (inv.args.get(1), inv.args.get(2)) {
            (Some(Value::Str(value)), _) => value.clone(),
            (_, Some(Value::Str(why))) => {
                self.set_message(format!("The expression failed: {why}"));
                return Ok(());
            }
            _ => return Err(WireError::new(BAD_INPUT, "No value and no failure")),
        };
        if value.len() > VALUE_MAX {
            self.set_message("The expression's value is longer than 64 KiB: it was not used");
            return Ok(());
        }
        // Typed or inserted only where it was asked for (R151).
        let went_on = match what {
            ExprUse::Keys { .. } => {
                self.current_buffer() != here.buffer
                    || self.evil.state != here.state
                    || self.minibuffer().is_some()
                    || !self.pending.is_empty()
                    || self.kmacro_playbacks() != here.playbacks
                    // Nothing the owner began since (R156): a prefix argument or count, an
                    // operator, a register or a character to read would take the keys.
                    || self.prefix_pending()
                    || self.evil.op.is_some()
                    || self.evil.read.is_some()
                    || self.evil.registers.pending.is_some()
            }
            ExprUse::Insert { buffer } => {
                self.current_buffer() != buffer || self.evil.state != super::EvilState::Insert
            }
            ExprUse::Put { .. } | ExprUse::Prompt { .. } => false,
        };
        if went_on {
            self.set_message("The expression's value came after you went on: it was not typed");
            return Ok(());
        }
        match what {
            ExprUse::Put {
                buffer,
                after,
                count,
            } => {
                if value.is_empty() {
                    return Ok(());
                }
                self.evil.expression.ready = Some(value);
                let outcome = super::commands::paste_in(self, buffer, count, after);
                self.evil.expression.ready = None;
                outcome
            }
            ExprUse::Insert { buffer } => {
                if value.is_empty() || self.buf(buffer).is_err() {
                    return Ok(());
                }
                self.edit(buffer, TxnSource::User, None, |rec| {
                    let at = rec.buffer().point();
                    rec.insert(at, &value)?;
                    rec.set_point(at + value.chars().count())
                })?;
                self.evil_note_inserted_text(&value);
                Ok(())
            }
            ExprUse::Prompt { serial } => {
                let Some(minibuffer) = self.minibuffer() else {
                    return Ok(());
                };
                if minibuffer.serial() != serial || minibuffer.is_secret() {
                    return Ok(());
                }
                let buffer = minibuffer.buffer();
                // A prompt reads one line.
                let text = value
                    .strip_suffix('\n')
                    .unwrap_or(&value)
                    .replace('\n', " ");
                if text.is_empty() {
                    return Ok(());
                }
                self.edit(buffer, TxnSource::User, None, |rec| {
                    let at = rec.buffer().point();
                    rec.insert(at, &text)?;
                    rec.set_point(at + text.chars().count())
                })?;
                Ok(())
            }
            ExprUse::Keys { count } => {
                // Read as `@a` reads a register's text (R121).
                let chords = super::registers::text_to_keys(&value)?;
                let count = count.map(|n| i64::try_from(n).unwrap_or(i64::MAX));
                self.execute_kbd_macro(&chords, Some(count.unwrap_or(1).max(1)), "macro @=")
            }
        }
    }

    /// The prompt `=` was accepted with `text`.
    fn expression_eval(&mut self, inv: &Invocation) -> Result<(), WireError> {
        let Some(what) = self.evil.expression.reading.take() else {
            return Err(denied(format!(
                "{EXPRESSION_EVAL} evaluates only what the prompt = read"
            )));
        };
        if let Some(why) = self.expression_refusal() {
            return Err(why);
        }
        let text = match inv.args.first() {
            Some(Value::Str(text)) => text.clone(),
            _ => return Err(WireError::new(BAD_INPUT, "No expression")),
        };
        self.expression_send(&text, what)
    }
}

pub(crate) fn install(ed: &mut Editor) {
    // The Lisp half evaluates the text it is handed with the owner's rights (SEC-0088).
    ed.mark_evaluates(CONTROL_EVAL_REGISTER);
    ed.define_command(
        Command::new(
            EXPRESSION_EVAL,
            Effect::External,
            "Evaluate the expression the prompt = read for \"=, @= or C-r = in the control Lisp; \
             its value is put, typed or inserted when it comes. Not run by itself.",
            here!(),
        )
        .evaluates()
        .run(|ed, inv| ed.expression_eval(inv)),
    );
    ed.define_command(
        Command::new(
            EXPRESSION_VALUE,
            Effect::Local,
            "The value of an expression of the expression register, from the control Lisp: put, \
             inserted or typed as it was asked for. Only control-eval-register runs it.",
            here!(),
        )
        .run(|ed, inv| ed.expression_value(inv)),
    );
}
