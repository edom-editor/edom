//! evil-tex's keys and commands, over the pure functions of [`crate::evil::tex`]: on in
//! every buffer of a LaTeX file (`evil-tex-mode` from `LaTeX-mode-hook`, as evil-tex's
//! users set it up in Emacs). EV-0028 to EV-0030.
//!
//! - Text objects after `i` and `a` in visual and operator state: `e` `c` `m` `d` `S` `^`
//!   `_` `q` `Q`.
//! - `]]` and `[[`: the next and previous heading. `M-n`: out of a brace group, into the
//!   next one.
//! - `m`: `mt` then `d` `e` `m` `M` `c` toggles (`evil-tex-toggle-override-m`); `m`
//!   followed by any other character sets that mark, as evil's `m`.
//! - Surround: `ys`, `cs`, `ds` and visual `S` know `m` `M` `q` `Q` `^` `_` `T` as pairs,
//!   `c` (a command, its name read), `e` (an environment from the env map), `d` (the
//!   delimiter map) and `;` (the accent map); `ds` and `cs` take the text objects above as
//!   what to delete or change.

use edom_protocol::{BufferId, Effect, TxnSource, WireError};

use crate::command::Command;
use crate::command::Invocation;
use crate::editor::Editor;
use crate::evil::commands::{count_of, read_line, run_motion, run_text_object, Outcome};
use crate::evil::motion::Motion;
use crate::evil::surround::{finish, Surrounding};
use crate::evil::tex::{self, Edit, TexObject};
use crate::evil::textobj::TextObject;
use crate::evil::{CharRead, CharUse, LineUse, SurroundWith};
use crate::here;

/// The layer of evil-tex's `M-n`: in every state.
pub const EVIL_TEX_LAYER: &str = "evil-tex";
/// Its keys of normal state (`m`, `]]`, `[[`).
pub const EVIL_TEX_NORMAL_LAYER: &str = "evil-tex/normal";
/// Its keys of visual state (the text objects, `]]`, `[[`).
pub const EVIL_TEX_VISUAL_LAYER: &str = "evil-tex/visual";
/// Its keys while an operator is pending (the text objects, `]]`, `[[`).
pub const EVIL_TEX_OPERATOR_LAYER: &str = "evil-tex/operator";
/// Above evil's state layers, so its `m` gives way; below the input method's keys.
const EVIL_TEX_PRECEDENCE: i32 = crate::evil::EVIL_STATE_PRECEDENCE + 10;

const LAYERS: [&str; 4] = [
    EVIL_TEX_LAYER,
    EVIL_TEX_NORMAL_LAYER,
    EVIL_TEX_VISUAL_LAYER,
    EVIL_TEX_OPERATOR_LAYER,
];

/// Which of evil-tex's surround maps a key is read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TexMap {
    Env,
    Delim,
    Accent,
}

impl Editor {
    /// Turn evil-tex-mode on or off in `buffer`: its keys, its text objects in surround.
    pub fn set_evil_tex_mode(&mut self, buffer: BufferId, on: bool) -> Result<(), WireError> {
        self.buf(buffer)?;
        // The layers exist once evil is installed, which enables them in the buffers
        // already in the mode.
        if self.has_layer(EVIL_TEX_LAYER) {
            for layer in LAYERS {
                self.set_layer_enabled_in(layer, buffer, on)?;
            }
        }
        if on {
            self.evil.tex.insert(buffer);
        } else {
            self.evil.tex.remove(&buffer);
        }
        Ok(())
    }

    /// Whether `buffer` is in evil-tex-mode.
    pub fn evil_tex_mode(&self, buffer: BufferId) -> bool {
        self.evil.tex.contains(&buffer)
    }
}

/// The text of `buffer` as characters, and point.
fn text_and_point(ed: &Editor, buffer: BufferId) -> Result<(Vec<char>, usize), WireError> {
    let buf = ed.buf(buffer)?;
    Ok((buf.text().chars().collect(), buf.point()))
}

/// What `c` names around point in an evil-tex buffer for `ds` and `cs`: one of its text
/// objects. `None` when `c` is not one of their keys (the usual pairs apply); `Some(None)`
/// when it is and there is no such object.
pub(crate) fn surrounding(ed: &Editor, buffer: BufferId, c: char) -> Option<Option<Surrounding>> {
    if !ed.evil_tex_mode(buffer) {
        return None;
    }
    let object = TexObject::of_key(c)?;
    let (text, pos) = text_and_point(ed, buffer).ok()?;
    Some(object.find(&text, pos).map(|obj| Surrounding {
        outer: obj.outer,
        inner: obj.inner,
    }))
}

/// Surround with what `c` stands for in an evil-tex buffer, reading more first where it
/// asks for more. `None` when `c` is not one of evil-tex's.
pub(crate) fn surround_with(
    ed: &mut Editor,
    buffer: BufferId,
    with: SurroundWith,
    c: char,
) -> Option<Outcome> {
    if !ed.evil_tex_mode(buffer) {
        return None;
    }
    if let Some((left, right)) = tex::simple_pair(c) {
        return Some(finish(ed, buffer, with, left, right));
    }
    let read = |ed: &mut Editor, map: TexMap, prompt: &str| {
        ed.evil.read = Some(CharRead {
            what: CharUse::TexSurround {
                with,
                map,
                theorem: false,
            },
            count: None,
        });
        ed.set_message(prompt);
        Ok(())
    };
    Some(match c {
        'c' => {
            read_line(ed, LineUse::TexCommand(with));
            Ok(())
        }
        'e' => read(
            ed,
            TexMap::Env,
            "env: e equation  E equation*  a align  A align*  g gather  i itemize  I enumerate  \
             f figure  b frame  c cases  t… theorems  x other",
        ),
        'd' => read(
            ed,
            TexMap::Delim,
            "delimiter: P ( )  p \\left(  S [ ]  s \\left[  C \\{ \\}  c \\left\\{  R \\langle  \
             r \\left\\langle  V \\lvert  v \\left\\lvert  N \\lVert  n \\left\\lVert",
        ),
        ';' => read(
            ed,
            TexMap::Accent,
            "accent: . dot  : ddot  ~ tilde  ^ hat  - bar  > vec  T overline  _ underline  \
             q sqrt  c mathcal  b bold  i italic  r roman  e emph  y tt  f sf  0-3 style",
        ),
        _ => return None,
    })
}

/// The pair for a command named `name`: `\name{` and `}`, or just `\name` when it
/// replaces a command without arguments (`csc` on `\epsilon`).
fn command_pair(ed: &Editor, buffer: BufferId, with: SurroundWith, name: &str) -> (String, String) {
    let empty = matches!(with, SurroundWith::Change { old: 'c' })
        && text_and_point(ed, buffer)
            .ok()
            .and_then(|(text, pos)| tex::command(&text, pos))
            .is_some_and(|(_, empty)| empty);
    if empty {
        (format!("\\{name}"), String::new())
    } else {
        (format!("\\{name}{{"), "}".to_owned())
    }
}

/// The text read for [`LineUse::TexCommand`] or [`LineUse::TexEnv`] has been read.
pub(crate) fn line_done(ed: &mut Editor, buffer: BufferId, what: LineUse, text: &str) -> Outcome {
    match what {
        LineUse::TexCommand(with) => {
            let (left, right) = command_pair(ed, buffer, with, text);
            finish(ed, buffer, with, &left, &right)
        }
        LineUse::TexEnv(with) => {
            let (left, right) = tex::env_pair(text);
            finish(ed, buffer, with, &left, &right)
        }
        _ => Ok(()),
    }
}

/// The prompt of a name being read.
pub(crate) fn line_prompt(what: LineUse) -> Option<&'static str> {
    match what {
        LineUse::TexCommand(_) => Some("command: \\"),
        LineUse::TexEnv(_) => Some("env: "),
        _ => None,
    }
}

/// Replace text by `edits` (each a range of the text as it was and what goes there,
/// later ones first) as one change, point staying where it was in the text.
fn apply(ed: &mut Editor, buffer: BufferId, edits: Option<Vec<Edit>>, what: &str) -> Outcome {
    let Some(edits) = edits else {
        ed.set_message(format!("No surrounding {what} found"));
        return Ok(());
    };
    let point = ed.buf(buffer)?.point();
    ed.edit(buffer, TxnSource::User, None, |rec| {
        let mut point = point;
        for (start, end, with) in &edits {
            rec.delete(*start, *end)?;
            rec.insert(*start, with)?;
            if point >= *end {
                point = point - (end - start) + with.chars().count();
            } else if point > *start {
                point = *start;
            }
        }
        rec.set_point(point)
    })?;
    Ok(())
}

/// The toggle of the key after `mt`.
fn toggle(ed: &mut Editor, buffer: BufferId, key: char) -> Outcome {
    let (text, pos) = text_and_point(ed, buffer)?;
    match key {
        'd' => apply(ed, buffer, tex::toggle_delim(&text, pos), "delimiter"),
        'e' => apply(ed, buffer, tex::toggle_env(&text, pos), "environment"),
        'm' => apply(ed, buffer, tex::toggle_math(&text, pos), "math"),
        'M' => apply(ed, buffer, tex::toggle_math_align(&text, pos), "math"),
        'c' => apply(ed, buffer, tex::toggle_command(&text, pos), "command"),
        other => {
            ed.set_message(format!("{other} not found in keymap"));
            Ok(())
        }
    }
}

/// The character one of evil-tex's reads was waiting for.
pub(crate) fn char_argument(ed: &mut Editor, buffer: BufferId, what: CharUse, c: char) -> Outcome {
    match what {
        CharUse::TexMark if c == 't' => {
            ed.evil.read = Some(CharRead {
                what: CharUse::TexToggle,
                count: None,
            });
            ed.set_message("toggle: d delimiter  e environment  m math  M math/align*  c command");
            Ok(())
        }
        CharUse::TexMark => crate::evil::marks::set_mark(ed, buffer, c),
        CharUse::TexToggle => toggle(ed, buffer, c),
        CharUse::TexSurround {
            with,
            map: TexMap::Env,
            theorem,
        } => {
            if !theorem && c == 'x' {
                read_line(ed, LineUse::TexEnv(with));
                return Ok(());
            }
            if !theorem && c == 't' {
                ed.evil.read = Some(CharRead {
                    what: CharUse::TexSurround {
                        with,
                        map: TexMap::Env,
                        theorem: true,
                    },
                    count: None,
                });
                ed.set_message(
                    "theorem: a axiom  c corollary  C claim  d definition  e examples  \
                     s exercise  l lemma  p proof  q question  r remark  t theorem",
                );
                return Ok(());
            }
            let key = if theorem {
                format!("t{c}")
            } else {
                c.to_string()
            };
            match tex::ENVS.iter().find(|(k, _)| *k == key) {
                Some((_, name)) => {
                    let (left, right) = tex::env_pair(name);
                    finish(ed, buffer, with, &left, &right)
                }
                None => {
                    ed.set_message(format!("{key} not found in keymap"));
                    Ok(())
                }
            }
        }
        CharUse::TexSurround {
            with,
            map: TexMap::Delim,
            ..
        } => match tex::DELIM_PAIRS.iter().find(|(k, _, _)| *k == c) {
            Some((_, left, right)) => finish(ed, buffer, with, left, right),
            None => {
                ed.set_message(format!("{c} not found in keymap"));
                Ok(())
            }
        },
        CharUse::TexSurround {
            with,
            map: TexMap::Accent,
            ..
        } => {
            let (text, pos) = text_and_point(ed, buffer)?;
            let at = match with {
                SurroundWith::Add {
                    span: crate::evil::commands::Span::Chars(start, _),
                    ..
                } => start,
                _ => pos,
            };
            match tex::accent_pair(c, tex::in_math(&text, at)) {
                Some((left, right)) => finish(ed, buffer, with, &left, &right),
                None => {
                    ed.set_message(format!("{c} not found in keymap"));
                    Ok(())
                }
            }
        }
        _ => Ok(()),
    }
}

/// A text object command of evil-tex, bound after `prefix` in its visual and operator
/// layers.
fn object(ed: &mut Editor, object: TexObject, around: bool) {
    let name = match (around, object) {
        (true, TexObject::Env) => "evil-tex-an-env".to_owned(),
        (true, _) => format!("evil-tex-a-{}", object.name()),
        (false, _) => format!("evil-tex-inner-{}", object.name()),
    };
    let key = format!("{} {}", if around { "a" } else { "i" }, object.key());
    let doc = format!(
        "Select {}, {} (evil-tex).",
        object.describe(),
        if around {
            "with its delimiters"
        } else {
            "without its delimiters"
        }
    );
    let text_object = TextObject::Tex { object, around };
    ed.define_command(
        Command::new(&name, Effect::Local, &doc, here!())
            .keys(&[
                (EVIL_TEX_OPERATOR_LAYER, key.as_str()),
                (EVIL_TEX_VISUAL_LAYER, key.as_str()),
            ])
            .run(move |ed, inv: &Invocation| run_text_object(ed, inv, text_object)),
    );
}

pub(crate) fn install(ed: &mut Editor) {
    for layer in LAYERS {
        ed.define_layer(layer, EVIL_TEX_PRECEDENCE);
    }
    let buffers: Vec<BufferId> = ed.evil.tex.iter().copied().collect();
    for buffer in buffers {
        for layer in LAYERS {
            let _ = ed.set_layer_enabled_in(layer, buffer, true);
        }
    }
    for o in TexObject::ALL {
        object(ed, o, false);
        object(ed, o, true);
    }
    for (name, key, forward, doc) in [
        (
            "evil-tex-go-back-section",
            "[ [",
            false,
            "Go back to the previous \\part, \\chapter, \\section or lower heading (with a \
             count, that many).",
        ),
        (
            "evil-tex-go-forward-section",
            "] ]",
            true,
            "Go forward to the next \\part, \\chapter, \\section or lower heading (with a \
             count, that many).",
        ),
    ] {
        ed.define_command(
            Command::new(name, Effect::Local, doc, here!())
                .keys(&[
                    (EVIL_TEX_NORMAL_LAYER, key),
                    (EVIL_TEX_VISUAL_LAYER, key),
                    (EVIL_TEX_OPERATOR_LAYER, key),
                ])
                .run(move |ed, inv| {
                    run_motion(
                        ed,
                        inv.buffer,
                        Motion::TexSection { forward },
                        count_of(inv),
                    )
                }),
        );
    }
    ed.define_command(
        Command::new(
            "evil-tex-brace-movement",
            Effect::Local,
            "Move out of the brace group point is in; if another group follows, into it, before \
             its closing brace (as TAB in cdlatex: \\frac{a|}{} to \\frac{a}{|}).",
            here!(),
        )
        .keys(&[(EVIL_TEX_LAYER, "M-n")])
        .run(|ed, inv| {
            let (text, pos) = text_and_point(ed, inv.buffer)?;
            match tex::brace_movement(&text, pos) {
                Some(to) => ed.set_point(inv.buffer, to),
                None => {
                    ed.set_message("No brace group around point");
                    Ok(())
                }
            }
        }),
    );
    ed.define_command(
        Command::new(
            "evil-tex-set-marker-or-toggle",
            Effect::Local,
            "Read a character: t then d, e, m, M or c toggles what surrounds point (d: (x) and \
             \\left(x\\right); e: an environment and its starred form; m: \\(x\\) and \\[x\\]; M: \
             math and align*; c: a command and its starred form); any other character sets \
             that mark, as m does (evil-tex-toggle-override-m).",
            here!(),
        )
        .keys(&[(EVIL_TEX_NORMAL_LAYER, "m")])
        .run(|ed, inv| {
            ed.evil.read = Some(CharRead {
                what: CharUse::TexMark,
                count: count_of(inv),
            });
            ed.evil.keep_op = true;
            Ok(())
        }),
    );
    for (name, key, doc) in [
        (
            "evil-tex-toggle-delim",
            'd',
            "Toggle the delimiters around point between (x) and \\left(x\\right); a sized pair \
             (\\bigl(x\\bigr)) becomes bare.",
        ),
        (
            "evil-tex-toggle-env",
            'e',
            "Toggle the environment around point between equation and equation*.",
        ),
        (
            "evil-tex-toggle-math",
            'm',
            "Toggle the math around point between \\(x\\) and \\[x\\].",
        ),
        (
            "evil-tex-toggle-math-align",
            'M',
            "Toggle the math around point to an align* environment, or the environment \
             around point to \\[x\\].",
        ),
        (
            "evil-tex-toggle-command",
            'c',
            "Toggle the command at point between \\foo and \\foo*.",
        ),
    ] {
        ed.define_command(
            Command::new(name, Effect::Reversible, doc, here!())
                .run(move |ed, inv| toggle(ed, inv.buffer, key)),
        );
    }
}
