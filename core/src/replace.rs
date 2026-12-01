//! Replacing text, as the Emacs manual's "Replacement Commands" describe (decision 0144):
//! `query-replace` (`M-%`) and `query-replace-regexp` (`C-M-%`), which ask about each match,
//! and `replace-string` and `replace-regexp`, which replace every match without asking.
//!
//! Each reads what to replace and what to replace it with in the minibuffer (or takes them
//! as arguments from Lisp), and works from point to the end of the buffer, or on the region
//! when it is active. A query-replace then shows each match, with point after it and the
//! match drawn as search matches are, and reads one key, from `query-replace-map`:
//!
//! | Key | |
//! |---|---|
//! | `y`, `SPC` | replace this match and go to the next |
//! | `n`, `DEL` | skip it and go to the next |
//! | `!` | replace this and every match after it without asking |
//! | `.` | replace this one and stop |
//! | `,` | replace this one and stay on it; `y`, `SPC` or `n` then go on |
//! | `^` | go back to the match before, replaced or not |
//! | `q`, `RET`, `ESC` | stop |
//! | `?` | say what the keys do |
//!
//! Any other key stops too and is then read as usual, as in Emacs; `C-g` stops. Every
//! replacement one query-replace makes is one undo step. Searches ignore case when what is
//! replaced has no upper-case letter, and a replacement for text all in capitals, or
//! capitalized, is made so too. In a regexp replacement `\&` is the match, `\N` its Nth group
//! and `\\` a backslash. With a prefix argument (`C-u M-%`), not a negative one, only matches
//! between word boundaries count, as Emacs's DELIMITED.

use edom_protocol::{BufferId, Effect, KeyChord, TxnSource, Value, WireError};
use regex::Regex;

use crate::buffer::MarkId;
use crate::command::{Command, Invocation};
use crate::editor::{Editor, KeyOutcome, GLOBAL_LAYER};
use crate::here;
use crate::minibuffer::{AfterPrompt, Prompt, BAD_INPUT};
use crate::ranges::RangeId;
use crate::txn::Group;

/// The keys a query-replace reads its answers with. It is enabled nowhere: the session
/// looks keys up in it alone.
pub const QUERY_REPLACE_MAP: &str = "query-replace-map";

/// Who owns the range that shows the current match.
const OWNER: &str = "query-replace";

/// The face the current match is drawn with.
pub const MATCH_FACE: &str = "match";

/// What an answer that replaces does next.
#[derive(Debug, Clone, Copy)]
enum Then {
    /// Go on to the next match (`y`, `SPC`).
    Next,
    /// Stop (`.`).
    Stop,
    /// Stay on it, the replacement shown (`,`).
    Stay,
}

/// A query-replace in progress.
#[derive(Debug)]
pub(crate) struct Session {
    buffer: BufferId,
    regex: Regex,
    from: String,
    to: String,
    regexp: bool,
    /// Whether only whole words match (a prefix argument, Emacs's DELIMITED).
    words: bool,
    /// Whether the search ignores case (and the replacement follows the match's case).
    fold: bool,
    /// The match asked about now, `[start, end)`.
    at: Option<(usize, usize)>,
    /// The buffer's revision when the match was asked about: an edit the session did not
    /// make changes it, and the next answer then ends the session instead of replacing
    /// (spec/input/emacs-editing.md#R86).
    rev: u64,
    /// Where the search may go: the end of the region it started in, as a mark of the
    /// buffer, or the buffer's end.
    bound: Option<MarkId>,
    group: Group,
    replaced: usize,
    range: Option<RangeId>,
    /// Where its scope started (point, or the region's start), for the mark it leaves
    /// there.
    start: usize,
    /// Whether the match asked about is replaced already (`,`, or `^` back to one that
    /// was): an answer that replaces then only goes on.
    done: bool,
    /// The matches asked about before, in order, each `[start, end)` as it stands now and
    /// whether it was replaced: where `^` goes back to. Replacements are made after them,
    /// so their positions hold.
    past: Vec<(usize, usize, bool)>,
}

/// Quote `text` as a regular expression that matches it literally.
fn quote(text: &str) -> String {
    regex::escape(text)
}

/// Whether a command's prefix argument asks for whole words only, as Emacs's DELIMITED: any
/// prefix argument but a negative one (`M--`, which in Emacs replaces backward).
fn whole_words(inv: &Invocation) -> bool {
    inv.prefix_arg.is_some_and(|n| n >= 0)
}

/// Compile what is to be replaced: an Emacs regexp, or text matched literally; with `words`,
/// matched only between word boundaries.
fn compile(from: &str, regexp: bool, words: bool) -> Result<(Regex, bool), WireError> {
    let fold = !from.chars().any(char::is_uppercase);
    let source = if regexp {
        crate::evil::align::emacs_regexp_source(from).map_err(|e| WireError::new(BAD_INPUT, e))?
    } else {
        quote(from)
    };
    let source = if words {
        format!(r"\b(?:{source})\b")
    } else {
        source
    };
    // `^` and `$` at lines, as Emacs's are.
    let source = if fold {
        format!("(?mi){source}")
    } else {
        format!("(?m){source}")
    };
    let regex = Regex::new(&source)
        .map_err(|_| WireError::new(BAD_INPUT, format!("Invalid regexp: {from}")))?;
    Ok((regex, fold))
}

/// A match: its start and end, as character positions, and its groups' text.
type Found = (usize, usize, Vec<Option<String>>);

/// The first match of `regex` in `[from, bound)` of `buffer`, as character positions. It
/// looks through a window of the text, as the Lisp's searches do (decision 0155), not a
/// copy of the rest of the buffer.
fn find(
    ed: &Editor,
    buffer: BufferId,
    regex: &Regex,
    from: usize,
    bound: usize,
) -> Result<Option<Found>, WireError> {
    let buf = ed.buf(buffer)?;
    let bound = bound.min(buf.len_chars());
    if from > bound {
        return Ok(None);
    }
    let rope = buf.rope();
    let Some(groups) =
        crate::lisp_text::find_forward(crate::lisp_text::WINDOWS, rope, regex, from, bound)?
    else {
        return Ok(None);
    };
    let Some((start, end)) = groups[0] else {
        return Ok(None);
    };
    let groups = groups
        .iter()
        .map(|g| g.map(|(s, e)| rope.slice(s..e).to_string()))
        .collect();
    Ok(Some((start, end, groups)))
}

/// The replacement for one match: `\&` the match, `\N` group N, `\\` a backslash, in a regexp
/// replacement; the text itself otherwise. With `fold`, a lower-case replacement follows the
/// case of a match all in capitals or capitalized.
fn replacement(to: &str, regexp: bool, fold: bool, groups: &[Option<String>]) -> String {
    let whole = groups.first().cloned().flatten().unwrap_or_default();
    let mut out = String::new();
    if regexp {
        let mut chars = to.chars();
        while let Some(c) = chars.next() {
            if c != '\\' {
                out.push(c);
                continue;
            }
            match chars.next() {
                Some('&') => out.push_str(&whole),
                Some(d @ '0'..='9') => {
                    let n = d.to_digit(10).unwrap_or(0) as usize;
                    out.push_str(groups.get(n).cloned().flatten().as_deref().unwrap_or(""));
                }
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        }
    } else {
        out.push_str(to);
    }
    if !fold || out.chars().any(char::is_uppercase) {
        return out;
    }
    let letters: Vec<char> = whole.chars().filter(|c| c.is_alphabetic()).collect();
    if letters.len() > 1 && letters.iter().all(|c| c.is_uppercase()) {
        return out.to_uppercase();
    }
    if letters.first().is_some_and(|c| c.is_uppercase()) {
        let mut chars = out.chars();
        return match chars.next() {
            Some(first) => first.to_uppercase().chain(chars).collect(),
            None => out,
        };
    }
    out
}

/// Where the search of `buffer` may go: the end of the region it started in, or the end of
/// the buffer.
fn bound_of(ed: &Editor, buffer: BufferId, bound: Option<MarkId>) -> usize {
    let Some(buf) = ed.buffer(buffer) else {
        return 0;
    };
    bound
        .and_then(|id| buf.mark(id))
        .unwrap_or_else(|| buf.len_chars())
}

/// The text to search, from point (or the active region's start) to the end (or the
/// region's end): `(start, bound mark)`. The region is deactivated.
fn scope(ed: &mut Editor, buffer: BufferId) -> Result<(usize, Option<MarkId>), WireError> {
    if ed.use_region_p(buffer) {
        if let Some(selection) = ed.selection().filter(|s| s.buffer == buffer) {
            ed.deactivate_mark(buffer);
            if ed
                .evil_state()
                .is_some_and(crate::evil::EvilState::is_visual)
            {
                ed.evil_set_state(crate::evil::EvilState::Normal);
            }
            let end = selection.end;
            let mark = ed.tree.buffer_mut(buffer).map(|b| b.add_mark(end));
            return Ok((selection.start, mark));
        }
    }
    Ok((ed.buf(buffer)?.point(), None))
}

/// Replace `[start, end)` of `buffer` with `with` in the undo step `group`, point after it.
fn replace_at(
    ed: &mut Editor,
    buffer: BufferId,
    group: Group,
    (start, end): (usize, usize),
    with: &str,
) -> Result<usize, WireError> {
    let saved = ed.active_group.replace(group);
    let result = ed.edit(buffer, TxnSource::User, None, |rec| {
        rec.delete(start, end)?;
        rec.insert(start, with)?;
        rec.set_point(start + with.chars().count())
    });
    ed.active_group = saved;
    result?;
    Ok(start + with.chars().count())
}

impl Editor {
    /// Whether a query-replace is asking about a match.
    pub fn query_replacing(&self) -> bool {
        self.readers.replace.is_some()
    }

    /// The match a query-replace asks about now, `[start, end)` of its buffer.
    pub fn query_replace_match(&self) -> Option<(usize, usize)> {
        self.readers.replace.as_ref()?.at
    }

    /// Find the next match of the session from `from` and ask about it, or finish.
    fn query_replace_next(&mut self, from: usize) -> Result<(), WireError> {
        let Some(session) = self.readers.replace.as_ref() else {
            return Ok(());
        };
        let (buffer, bound) = (
            session.buffer,
            bound_of(self, session.buffer, session.bound),
        );
        let regex = session.regex.clone();
        let found = find(self, buffer, &regex, from, bound)?;
        let Some((start, end, _)) = found else {
            self.query_replace_finish();
            return Ok(());
        };
        if let Some(id) = self.readers.replace.as_mut().and_then(|s| s.range.take()) {
            self.remove_range(buffer, id);
        }
        let range = self.add_range(buffer, start, end, OWNER, Some(MATCH_FACE), Value::nil())?;
        self.set_point(buffer, end)?;
        let rev = self.buf(buffer)?.rev();
        let session = self.readers.replace.as_mut().expect("asked above");
        if let Some((s, e)) = session.at {
            session.past.push((s, e, session.done));
        }
        session.at = Some((start, end));
        session.done = false;
        session.rev = rev;
        session.range = Some(range);
        let question = format!(
            "Query replacing {}{} with {}: (y, n, !, ., ,, ^, q; ? for help)",
            if session.words { "word " } else { "" },
            session.from,
            session.to
        );
        self.set_message(question);
        Ok(())
    }

    /// End the query-replace: say how many were replaced and leave the mark where it
    /// started.
    pub(crate) fn query_replace_finish(&mut self) {
        let Some(session) = self.readers.replace.take() else {
            return;
        };
        self.clear_ranges(session.buffer, OWNER);
        if let (Some(id), Some(buf)) = (session.bound, self.tree.buffer_mut(session.buffer)) {
            buf.remove_mark(id);
        }
        self.push_mark(session.buffer, session.start, false);
        let n = session.replaced;
        self.set_message(format!(
            "Replaced {n} occurrence{}",
            if n == 1 { "" } else { "s" }
        ));
    }

    /// Replace the match asked about, then go on to the next one, stop, or stay on it
    /// (`,`). One replaced already (`,`, or `^` back to one) is only gone on from.
    fn query_replace_act(&mut self, then: Then) -> Result<(), WireError> {
        let Some(session) = self.readers.replace.as_ref() else {
            return Ok(());
        };
        let Some((start, end)) = session.at else {
            return Ok(());
        };
        let (buffer, group, regexp, fold) =
            (session.buffer, session.group, session.regexp, session.fold);
        if session.done {
            return match then {
                Then::Stay => Ok(()),
                Then::Stop => {
                    self.query_replace_finish();
                    Ok(())
                }
                Then::Next => self.query_replace_next(if start == end { end + 1 } else { end }),
            };
        }
        // Changed by someone else since it asked: the match may not be there any more.
        if self.buf(buffer).map_or(true, |b| b.rev() != session.rev) {
            let n = session.replaced;
            self.query_replace_finish();
            self.set_message(format!(
                "Query replace ended: the buffer changed under it (replaced {n})"
            ));
            return Ok(());
        }
        let to = session.to.clone();
        let regex = session.regex.clone();
        // The groups of the match, found again where it is.
        let groups = find(
            self,
            buffer,
            &regex,
            start,
            bound_of(self, buffer, session.bound),
        )?
        .filter(|(s, e, _)| (*s, *e) == (start, end))
        .map(|(_, _, groups)| groups)
        .unwrap_or_default();
        let with = replacement(&to, regexp, fold, &groups);
        let after = replace_at(self, buffer, group, (start, end), &with)?;
        let rev = self.buf(buffer)?.rev();
        let old_range = self.readers.replace.as_mut().and_then(|session| {
            session.replaced += 1;
            // What `^` comes back to, and `,` shows, is the replacement.
            session.at = Some((start, after));
            session.done = true;
            session.rev = rev;
            session.range.take()
        });
        match then {
            Then::Stop => {
                self.query_replace_finish();
                Ok(())
            }
            Then::Stay => {
                if let Some(id) = old_range {
                    self.remove_range(buffer, id);
                }
                let range =
                    self.add_range(buffer, start, after, OWNER, Some(MATCH_FACE), Value::nil())?;
                if let Some(session) = self.readers.replace.as_mut() {
                    session.range = Some(range);
                }
                Ok(())
            }
            Then::Next => {
                if let (Some(id), Some(session)) = (old_range, self.readers.replace.as_mut()) {
                    session.range = Some(id);
                }
                // An empty match is passed over, so the search goes on.
                let next = if start == end { after + 1 } else { after };
                self.query_replace_next(next)
            }
        }
    }

    /// `^`: go back to the match asked about before this one. One replaced already is
    /// shown as it now reads, and answering it only goes on.
    fn query_replace_backup(&mut self) -> Result<(), WireError> {
        let Some(session) = self.readers.replace.as_mut() else {
            return Ok(());
        };
        let Some((start, end, done)) = session.past.pop() else {
            self.set_message("No match before this one");
            return Ok(());
        };
        let buffer = session.buffer;
        if let Some(id) = session.range.take() {
            self.remove_range(buffer, id);
        }
        let range = self.add_range(buffer, start, end, OWNER, Some(MATCH_FACE), Value::nil())?;
        self.set_point(buffer, end)?;
        let rev = self.buf(buffer)?.rev();
        if let Some(session) = self.readers.replace.as_mut() {
            session.at = Some((start, end));
            session.done = done;
            session.rev = rev;
            session.range = Some(range);
        }
        Ok(())
    }

    /// Replace the match asked about and every one after it.
    fn query_replace_all(&mut self) -> Result<(), WireError> {
        while self
            .readers
            .replace
            .as_ref()
            .is_some_and(|s| s.at.is_some())
        {
            self.query_replace_act(Then::Next)?;
        }
        Ok(())
    }
}

/// The key `chord` typed while a query-replace asks: its answer, or (any other key) the
/// end of the session and `None`, so that the key is read as usual.
pub(crate) fn session_key(ed: &mut Editor, chord: KeyChord) -> Option<KeyOutcome> {
    let session = ed.readers.replace.as_ref()?;
    if ed.current_buffer() != session.buffer || ed.minibuffer().is_some() {
        ed.query_replace_finish();
        return None;
    }
    match ed.keymaps.lookup_exact(QUERY_REPLACE_MAP, &[chord]) {
        Some(command) => Some(ed.run_command_with_args(&command, None, Vec::new())),
        None => {
            ed.query_replace_finish();
            None
        }
    }
}

/// Read what to replace and what with, then run `inv`'s command with both.
fn read_both(ed: &mut Editor, inv: &Invocation, what: &'static str) -> Result<(), WireError> {
    // Emacs's prompts say when only whole words are replaced.
    let what = if whole_words(inv) {
        format!("{what} word")
    } else {
        what.to_owned()
    };
    let command = inv.command.clone();
    let prefix_arg = inv.prefix_arg;
    let history = format!("{command}-history");
    ed.prompt(
        Prompt::call(format!("{what}: "), move |ed, from| {
            if from.is_empty() {
                return Ok(AfterPrompt::Done);
            }
            let from = from.to_owned();
            let command = command.clone();
            ed.prompt(Prompt::call(
                format!("{what} {from} with: "),
                move |_, to| {
                    Ok(AfterPrompt::Run {
                        command: command.clone(),
                        prefix_arg,
                        args: vec![Value::Str(from.clone()), Value::Str(to.to_owned())],
                    })
                },
            ))?;
            Ok(AfterPrompt::Done)
        })
        .history(history),
    )
}

/// The two strings a replacement command was run with, if it was.
fn both(inv: &Invocation) -> Result<Option<(String, String)>, WireError> {
    match inv.args.as_slice() {
        [] => Ok(None),
        [Value::Str(from), Value::Str(to), ..] => Ok(Some((from.clone(), to.clone()))),
        _ => Err(WireError::new(
            BAD_INPUT,
            format!(
                "{} takes two strings: what to replace and what with",
                inv.command
            ),
        )),
    }
}

fn query_replace(ed: &mut Editor, inv: &Invocation, regexp: bool) -> Result<(), WireError> {
    let Some((from, to)) = both(inv)? else {
        let what = if regexp {
            "Query replace regexp"
        } else {
            "Query replace"
        };
        return read_both(ed, inv, what);
    };
    if from.is_empty() {
        return Err(WireError::new(BAD_INPUT, "Nothing to replace"));
    }
    let words = whole_words(inv);
    let (regex, fold) = compile(&from, regexp, words)?;
    ed.query_replace_finish();
    let buffer = inv.buffer;
    let (start, bound) = scope(ed, buffer)?;
    let group = ed.active_group.unwrap_or_else(|| ed.fresh_group());
    ed.readers.replace = Some(Session {
        buffer,
        regex,
        from,
        to,
        regexp,
        words,
        fold,
        at: None,
        bound,
        group,
        replaced: 0,
        rev: 0,
        range: None,
        // Emacs's perform-replace pushes the mark where the scope starts: point, or the
        // region's start.
        start,
        done: false,
        past: Vec::new(),
    });
    ed.query_replace_next(start)
}

fn replace_all(ed: &mut Editor, inv: &Invocation, regexp: bool) -> Result<(), WireError> {
    let Some((from, to)) = both(inv)? else {
        let what = if regexp {
            "Replace regexp"
        } else {
            "Replace string"
        };
        return read_both(ed, inv, what);
    };
    if from.is_empty() {
        return Err(WireError::new(BAD_INPUT, "Nothing to replace"));
    }
    let (regex, fold) = compile(&from, regexp, whole_words(inv))?;
    let buffer = inv.buffer;
    let (mut at, bound) = scope(ed, buffer)?;
    // The mark goes where the scope starts, as in query_replace.
    let origin = at;
    let group = ed.active_group.unwrap_or_else(|| ed.fresh_group());
    let mut replaced = 0;
    while let Some((start, end, groups)) =
        find(ed, buffer, &regex, at, bound_of(ed, buffer, bound))?
    {
        let with = replacement(&to, regexp, fold, &groups);
        let after = replace_at(ed, buffer, group, (start, end), &with)?;
        replaced += 1;
        at = if start == end { after + 1 } else { after };
    }
    if let (Some(id), Some(buf)) = (bound, ed.tree.buffer_mut(buffer)) {
        buf.remove_mark(id);
    }
    ed.push_mark(buffer, origin, false);
    ed.set_message(format!(
        "Replaced {replaced} occurrence{}",
        if replaced == 1 { "" } else { "s" }
    ));
    Ok(())
}

pub(crate) fn install(ed: &mut Editor) {
    use Effect::{Local, Reversible};
    ed.define_layer(QUERY_REPLACE_MAP, 0);
    ed.define_command(
        Command::new(
            "query-replace",
            Reversible,
            "Replace some occurrences of a string, asking about each: read the string and its \
             replacement, then show each match from point on (or in the active region) and read \
             y or SPC (replace), n or DEL (skip), ! (replace the rest), . (replace and stop), q \
             or RET (stop). Case is ignored when the string has no upper-case letter. With a \
             prefix argument (not a negative one), only whole words are replaced.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "M-%")])
        .run(|ed, inv| query_replace(ed, inv, false)),
    );
    ed.define_command(
        Command::new(
            "query-replace-regexp",
            Reversible,
            "Replace some matches of a regular expression, asking about each, as query-replace \
             does. In the replacement \\& is the match and \\N its Nth group.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-M-%")])
        .run(|ed, inv| query_replace(ed, inv, true)),
    );
    ed.define_command(
        Command::new(
            "replace-string",
            Reversible,
            "Replace every occurrence of a string after point (or in the active region) with \
             another, without asking.",
            here!(),
        )
        .run(|ed, inv| replace_all(ed, inv, false)),
    );
    ed.define_command(
        Command::new(
            "replace-regexp",
            Reversible,
            "Replace every match of a regular expression after point (or in the active region), \
             without asking. In the replacement \\& is the match and \\N its Nth group.",
            here!(),
        )
        .run(|ed, inv| replace_all(ed, inv, true)),
    );
    for (name, effect, doc, keys, run) in [
        (
            "query-replace-act",
            Reversible,
            "In a query-replace: replace this match and go to the next.",
            &["y", "SPC"][..],
            (|ed: &mut Editor| ed.query_replace_act(Then::Next))
                as fn(&mut Editor) -> Result<(), WireError>,
        ),
        (
            "query-replace-skip",
            Local,
            "In a query-replace: leave this match and go to the next.",
            &["n", "DEL"][..],
            |ed: &mut Editor| {
                let Some((start, end)) = ed.query_replace_match() else {
                    return Ok(());
                };
                ed.query_replace_next(if start == end { end + 1 } else { end })
            },
        ),
        (
            "query-replace-automatic",
            Reversible,
            "In a query-replace: replace this match and every one after it without asking. \
             Y does this too (Emacs's for every buffer of a multi-buffer replace; edom's \
             replaces in one).",
            &["!", "Y"][..],
            |ed: &mut Editor| ed.query_replace_all(),
        ),
        (
            "query-replace-act-and-exit",
            Reversible,
            "In a query-replace: replace this match and stop.",
            &["."][..],
            |ed: &mut Editor| ed.query_replace_act(Then::Stop),
        ),
        (
            "query-replace-act-and-show",
            Reversible,
            "In a query-replace: replace this match and stay on it, showing the \
             replacement; y, SPC or n then go on.",
            &[","][..],
            |ed: &mut Editor| ed.query_replace_act(Then::Stay),
        ),
        (
            "query-replace-backup",
            Local,
            "In a query-replace: go back to the match before this one, replaced or not.",
            &["^"][..],
            |ed: &mut Editor| ed.query_replace_backup(),
        ),
        (
            "query-replace-exit",
            Local,
            "In a query-replace: stop, leaving point where it is. N does this too (Emacs's \
             skips the rest of this buffer of a multi-buffer replace).",
            &["q", "RET", "ESC", "N"][..],
            |ed: &mut Editor| {
                ed.query_replace_finish();
                Ok(())
            },
        ),
        (
            "query-replace-help",
            Local,
            "In a query-replace: say what the keys do.",
            &["?"][..],
            |ed: &mut Editor| {
                ed.set_message(
                    "y or SPC: replace; n or DEL: skip; !: replace the rest; .: replace and \
                     stop; ,: replace and stay; ^: back to the match before; q or RET: stop; \
                     any other key stops and is read as usual",
                );
                Ok(())
            },
        ),
    ] {
        let layered: Vec<(&str, &str)> = keys.iter().map(|k| (QUERY_REPLACE_MAP, *k)).collect();
        ed.define_command(
            Command::new(name, effect, doc, here!())
                .keys(&layered)
                .run(move |ed, _| run(ed)),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: input/emacs-editing#R51, input/emacs-editing#R56, input/emacs-editing#R59
    #[test]
    fn replacements_follow_the_case_of_the_match() {
        let g = |m: &str| vec![Some(m.to_owned())];
        assert_eq!(replacement("bar", false, true, &g("foo")), "bar");
        assert_eq!(replacement("bar", false, true, &g("FOO")), "BAR");
        assert_eq!(replacement("bar", false, true, &g("Foo")), "Bar");
        assert_eq!(replacement("bAr", false, true, &g("FOO")), "bAr");
        assert_eq!(replacement("bar", false, false, &g("FOO")), "bar");
    }

    // spec: input/emacs-editing#R51, input/emacs-editing#R56, input/emacs-editing#R59
    #[test]
    fn regexp_replacements_take_the_match_and_its_groups() {
        let groups = vec![
            Some("ab-cd".to_owned()),
            Some("ab".into()),
            Some("cd".into()),
        ];
        assert_eq!(replacement(r"\2-\1", true, false, &groups), "cd-ab");
        assert_eq!(replacement(r"<\&>", true, false, &groups), "<ab-cd>");
        assert_eq!(replacement(r"a\\b", true, false, &groups), r"a\b");
    }
}
