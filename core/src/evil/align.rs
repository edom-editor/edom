//! Align: line up a character, or what a regular expression matches, across lines.
//!
//! The model is evil-lion with its default settings. `gl{motion}{char}` puts blanks before
//! the character, `gL{motion}{char}` after it; `/` instead of the character reads an Emacs
//! regular expression. See EV-0016 in docs/design/decisions/evil.md.

use edom_protocol::{BufferId, Effect};
use regex::Regex;

use crate::command::Command;
use crate::editor::Editor;
use crate::evil::commands::{
    read_line, resolve_target, rewrite_lines, run_addon_operator, Line, Outcome, Span, NORMAL,
    OPERATOR, VISUAL,
};
use crate::evil::{LineUse, Operator, Target};
use crate::here;

/// Translate an Emacs regular expression (the syntax of the Emacs Lisp Reference Manual,
/// "Syntax of Regular Expressions") into one for the `regex` crate. Groups, alternatives
/// and intervals are written with a backslash (`\(…\)`, `\|`, `\{2,\}`) and their bare
/// characters stand for themselves; inside brackets a backslash is an ordinary character;
/// `^` and `$` are anchors only where Emacs takes them as such.
///
/// The dialect is elisp-lite's (`lisp/elisp-lite/regexp.rkt`, with the standard syntax
/// table), so a regexp means the same in a core buffer as in a string (C-24 in
/// `docs/design/decisions/elisp-lite.md`): `\w` is a letter, mark or digit (not `_`, a
/// symbol constituent), the syntax classes are the standard table's, and the named classes
/// in brackets are Unicode's. What the `regex` crate cannot do is refused: backreferences,
/// `\c` and `\=`. Its boundaries (`\b`, `\<`, `\>`, `\_<`, `\_>`) are its own Unicode word
/// boundaries, as it has no lookaround.
pub(crate) fn emacs_regexp(text: &str) -> Result<Regex, String> {
    let out = emacs_regexp_source(text)?;
    let invalid = |why: &str| format!("Invalid regexp: \"{why}\"");
    Regex::new(&out).map_err(|error| match error {
        regex::Error::Syntax(_) => invalid("Malformed regexp"),
        _ => invalid("Regular expression too big"),
    })
}

/// [`emacs_regexp`] as the `regex` crate's source text, not compiled.
pub(crate) fn emacs_regexp_source(text: &str) -> Result<String, String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    // Whether the next character starts an expression (where `*` is literal and `^` an
    // anchor): at the start, after `\(` or `\|`.
    let mut start = true;
    let invalid = |why: &str| format!("Invalid regexp: \"{why}\"");
    while i < chars.len() {
        let c = chars[i];
        let was_start = start;
        start = false;
        match c {
            '^' if was_start => {
                out.push('^');
                // `^*` is a literal star after the anchor.
                start = true;
            }
            '$' if i + 1 == chars.len()
                || chars[i + 1..].starts_with(&['\\', ')'])
                || chars[i + 1..].starts_with(&['\\', '|']) =>
            {
                out.push('$');
            }
            '*' | '+' | '?' if was_start => {
                out.push('\\');
                out.push(c);
            }
            '.' | '*' | '+' | '?' => out.push(c),
            '[' => {
                let (class, end) =
                    bracket(&chars, i).ok_or_else(|| invalid("Unmatched [ or [^"))?;
                out.push_str(&class);
                i = end;
                continue;
            }
            '\\' => {
                let Some(&next) = chars.get(i + 1) else {
                    return Err(invalid("Trailing backslash"));
                };
                i += 2;
                match next {
                    '(' => {
                        // `\(?:` is a shy group, `\(?N:` an explicitly numbered one.
                        if chars.get(i) == Some(&'?') {
                            let digits = chars[i + 1..]
                                .iter()
                                .take_while(|c| c.is_ascii_digit())
                                .count();
                            if chars.get(i + 1 + digits) == Some(&':') {
                                out.push_str(if digits == 0 { "(?:" } else { "(" });
                                i += digits + 2;
                                start = true;
                                continue;
                            }
                        }
                        out.push('(');
                        start = true;
                    }
                    ')' => out.push(')'),
                    '|' => {
                        out.push('|');
                        start = true;
                    }
                    '{' => {
                        out.push('{');
                        // `\{,N\}` is `\{0,N\}`.
                        if chars.get(i) == Some(&',') {
                            out.push('0');
                        }
                    }
                    '}' => out.push('}'),
                    'w' => out.push_str(WORD),
                    'W' => out.push_str(NOT_WORD),
                    'b' => out.push_str(r"\b"),
                    'B' => out.push_str(r"\B"),
                    '<' => out.push_str(r"\b{start}"),
                    '>' => out.push_str(r"\b{end}"),
                    '`' => out.push_str(r"\A"),
                    '\'' => out.push_str(r"\z"),
                    '_' => match chars.get(i) {
                        Some('<') => {
                            out.push_str(r"\b{start}");
                            i += 1;
                        }
                        Some('>') => {
                            out.push_str(r"\b{end}");
                            i += 1;
                        }
                        _ => return Err(invalid("Invalid \\_ construct")),
                    },
                    's' | 'S' => {
                        // The standard syntax table's classes, as elisp-lite's.
                        let class = match chars.get(i) {
                            Some('-' | ' ') => r"[ \t\n\r\x0C]",
                            Some('w') => WORD,
                            Some('_') => r"[\-_+*/&|<>=$%!?~^]",
                            Some('.') => r"[.,;:?!#@~^'`]",
                            Some('(') => r"[(\[{]",
                            Some(')') => r"[)\]}]",
                            Some('"') => "\"",
                            Some('\'') => r"['`,@#]",
                            Some('\\') => r"\\",
                            Some('<') => ";",
                            Some('>') => r"\n",
                            _ => return Err(invalid("Invalid syntax designator")),
                        };
                        i += 1;
                        if next == 'S' {
                            out.push_str(&format!("[^{}]", class_body(class)));
                        } else {
                            out.push_str(class);
                        }
                    }
                    '1'..='9' => {
                        return Err(
                            "Backreferences are not supported in a search of edom's buffers"
                                .to_owned(),
                        )
                    }
                    'c' | 'C' | '=' => {
                        return Err(format!("\\{next} is not supported"));
                    }
                    other => out.push_str(&regex::escape(&other.to_string())),
                }
                continue;
            }
            other => out.push_str(&regex::escape(&other.to_string())),
        }
        i += 1;
    }
    Ok(out)
}

/// A word constituent of the standard syntax table: a letter, mark or digit.
const WORD: &str = r"[\p{L}\p{M}\p{N}]";
const NOT_WORD: &str = r"[^\p{L}\p{M}\p{N}]";

/// A named class of a bracket expression (`[:alpha:]`) as the inside of a `regex` crate
/// class, Unicode-aware as elisp-lite's; `None` for a name Emacs does not have.
fn named_class(name: &str) -> Option<&'static str> {
    Some(match name {
        "alpha" => r"\p{L}\p{M}\p{Nl}",
        "alnum" => r"\p{L}\p{M}\p{Nl}\p{Nd}",
        "word" => r"\p{L}\p{M}\p{N}",
        "digit" => "0-9",
        "xdigit" => "0-9a-fA-F",
        "upper" => r"\p{Lu}",
        "lower" => r"\p{Ll}",
        "space" => r" \t\n\r\x0C",
        "blank" => r" \t\p{Zs}",
        "punct" => r"!-/:-@\[-`{-~\p{P}\p{S}",
        "cntrl" => r"\x00-\x1F\x7F",
        "graph" => r"!-~[^\x00-\x7F\p{Z}\p{C}]",
        "print" => r" -~[^\x00-\x7F\p{C}]",
        "ascii" | "unibyte" => r"\x00-\x7F",
        "nonascii" | "multibyte" => r"\x{80}-\x{10FFFF}",
        _ => return None,
    })
}

/// The inside of a class written as `\s`, `\w` or `[...]`, for putting inside `[^...]`.
fn class_body(class: &str) -> &str {
    class
        .strip_prefix('[')
        .and_then(|c| c.strip_suffix(']'))
        .unwrap_or(class)
}

/// The bracket expression of an Emacs regular expression that starts at `chars[at]`, as the
/// `regex` crate writes it, and the index after it. `None` if it does not end.
fn bracket(chars: &[char], at: usize) -> Option<(String, usize)> {
    let mut out = String::from("[");
    let mut i = at + 1;
    if chars.get(i) == Some(&'^') {
        out.push('^');
        i += 1;
    }
    // A `]` first is an ordinary character.
    if chars.get(i) == Some(&']') {
        out.push_str(r"\]");
        i += 1;
    }
    loop {
        let c = *chars.get(i)?;
        match c {
            ']' => {
                out.push(']');
                return Some((out, i + 1));
            }
            '[' if chars.get(i + 1) == Some(&':') => {
                // A character class, `[:alpha:]`, written the same way.
                let rest: String = chars[i..].iter().collect();
                let end = rest.find(":]")?;
                // A name Emacs does not have is left for the `regex` crate to refuse.
                match named_class(&rest[2..end]) {
                    Some(class) => out.push_str(class),
                    None => out.push_str(&rest[..end + 2]),
                }
                i += rest[..end + 2].chars().count();
                continue;
            }
            // Characters the `regex` crate gives a meaning inside brackets.
            '\\' | '[' | '&' | '~' => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
        i += 1;
    }
}

/// Where `pattern` matches in `chars` at or after column `from`, without overlaps and
/// leaving out empty matches: the columns each match starts and ends at.
fn occurrences(chars: &[char], pattern: &Regex, from: usize) -> Vec<(usize, usize)> {
    let text: String = chars.iter().collect();
    // Byte offset of each column, and of the end.
    let mut bytes = Vec::with_capacity(chars.len() + 1);
    let mut offset = 0;
    for c in chars {
        bytes.push(offset);
        offset += c.len_utf8();
    }
    bytes.push(offset);
    let column = |byte: usize| bytes.partition_point(|b| *b < byte);
    let Some(&start) = bytes.get(from) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    let mut at = start;
    while let Some(m) = pattern.find_at(&text, at) {
        if m.is_empty() {
            // An empty match lines nothing up; look on from the next character.
            match text[m.end()..].chars().next() {
                Some(c) => at = m.end() + c.len_utf8(),
                None => break,
            }
            continue;
        }
        found.push((column(m.start()), column(m.end())));
        at = m.end();
    }
    found
}

/// Whether the `index`th occurrence on a line (from 0) takes part: all of them, or only the
/// `nth` (from 1).
fn takes_part(index: usize, nth: Option<usize>) -> bool {
    nth.is_none_or(|nth| index + 1 == nth)
}

/// `evil-lion-squeeze-spaces`: two or more spaces next to an occurrence that takes part, on
/// the side where blanks will be added, become one.
fn squeeze(line: &mut Line, pattern: &Regex, right: bool, nth: Option<usize>) {
    let mut from = 0;
    let mut index = 0;
    while let Some(&(at, mut end)) = occurrences(&line.chars, pattern, from).first() {
        if takes_part(index, nth) {
            if right {
                let spaces = line.chars[end..].iter().take_while(|c| **c == ' ').count();
                if spaces >= 2 {
                    line.remove(end + 1, end + spaces);
                }
            } else {
                let spaces = line.chars[..at]
                    .iter()
                    .rev()
                    .take_while(|c| **c == ' ')
                    .count();
                if spaces >= 2 {
                    line.remove(at - spaces + 1, at);
                    end -= spaces - 1;
                }
            }
        }
        from = end;
        index += 1;
    }
}

/// Align `lines` on the matches of `pattern`. Each match that takes part is a column: the
/// first matches of all lines are lined up, then the second ones, and so on. Blanks are
/// added before the match, or, with `right`, after it, so that what follows it lines up. A
/// column is as wide as its longest line needs and no wider: runs of spaces where blanks
/// would be added are first cut to one. With `nth`, only the `nth` match on each line takes
/// part.
pub(crate) fn align_lines(lines: &mut [Line], pattern: &Regex, right: bool, nth: Option<usize>) {
    for line in lines.iter_mut() {
        squeeze(line, pattern, right, nth);
    }
    // For each line, where blanks may be added, in the order of the columns.
    let mut places: Vec<Vec<usize>> = lines
        .iter()
        .map(|line| {
            occurrences(&line.chars, pattern, 0)
                .into_iter()
                .enumerate()
                .filter(|(index, _)| takes_part(*index, nth))
                .map(|(_, (start, end))| if right { end } else { start })
                // Nothing follows the occurrence: there is nothing to line up, and no
                // blanks are left at the end of the line.
                .filter(|at| !right || *at < line.trimmed_len())
                .collect()
        })
        .collect();
    let columns = places.iter().map(Vec::len).max().unwrap_or(0);
    for column in 0..columns {
        let Some(target) = places
            .iter()
            .filter_map(|line| line.get(column))
            .max()
            .copied()
        else {
            break;
        };
        for (line, places) in lines.iter_mut().zip(&mut places) {
            let Some(&at) = places.get(column) else {
                continue;
            };
            let pad = target - at;
            line.insert(at, &" ".repeat(pad));
            for later in &mut places[column + 1..] {
                *later += pad;
            }
        }
    }
}

/// Align the lines `first..=last` of `buffer` as one edit. Point stays on its character.
pub(crate) fn align(
    ed: &mut Editor,
    buffer: BufferId,
    first: usize,
    last: usize,
    pattern: &Regex,
    right: bool,
    nth: Option<usize>,
) -> Outcome {
    rewrite_lines(ed, buffer, first, last, |lines| {
        align_lines(lines, pattern, right, nth);
    })
}

/// The character `gl` or `gL` was waiting for: the character to align on, `/` to read a
/// regular expression, or `RET`, which evil-lion gives to the rules of align.el.
pub(crate) fn char_argument(
    ed: &mut Editor,
    buffer: BufferId,
    target: Target,
    right: bool,
    nth: Option<usize>,
    c: Option<char>,
) -> Outcome {
    let Some((span, _)) = resolve_target(ed, buffer, target)? else {
        return Ok(());
    };
    let buf = ed.buf(buffer)?;
    let (first, last) = match span {
        Span::Lines(first, last) => (first, last),
        Span::Chars(start, end) => (
            buf.line_of(start),
            buf.line_of(end.saturating_sub(1).max(start)),
        ),
    };
    match c {
        None => {
            ed.set_message("Aligning by the rules of a file type (RET) is not available");
            Ok(())
        }
        Some('/') => {
            read_line(
                ed,
                LineUse::Pattern {
                    first,
                    last,
                    right,
                    nth,
                },
            );
            Ok(())
        }
        Some(c) => {
            // evil-lion quotes the character: it stands for itself.
            let pattern = Regex::new(&regex::escape(&c.to_string())).expect("a quoted text");
            align(ed, buffer, first, last, &pattern, right, nth)
        }
    }
}

pub(crate) fn install(ed: &mut Editor) {
    for (name, key, right, side, lines_up) in [
        (
            "evil-lion-left",
            "g l",
            false,
            "before",
            "the character itself lines up",
        ),
        (
            "evil-lion-right",
            "g L",
            true,
            "after",
            "what follows the character lines up",
        ),
    ] {
        ed.define_command(
            Command::new(
                name,
                Effect::Local,
                format!(
                    "Read a character and align the lines the next motion or text object touches, \
                     or the lines of the selection, on it: blanks are added {side} each of its \
                     occurrences so that {lines_up}. With a count only that occurrence on each \
                     line is aligned. / reads an Emacs regular expression to align on instead, \
                     ended with RET. The edit is made by evil-char-argument (effect: \
                     reversible)."
                ),
                here!(),
            )
            .keys(&[(NORMAL, key), (OPERATOR, key), (VISUAL, key)])
            .run(move |ed, inv| run_addon_operator(ed, inv, Operator::Align { right })),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn aligned(text: &str, pattern: &str, right: bool, nth: Option<usize>) -> String {
        let mut lines: Vec<Line> = text
            .split('\n')
            .map(|line| Line {
                chars: line.chars().collect(),
                mark: None,
            })
            .collect();
        let pattern = Regex::new(&regex::escape(pattern)).unwrap();
        align_lines(&mut lines, &pattern, right, nth);
        lines
            .iter()
            .map(|line| line.chars.iter().collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn blanks_go_before_the_character() {
        for (text, pattern, nth, want) in [
            ("a = 1\nbbb = 2", "=", None, "a   = 1\nbbb = 2"),
            ("a=1\nbbb=2\n\ncc", "=", None, "a  =1\nbbb=2\n\ncc"),
            // Runs of spaces before the character are cut to one first.
            ("a     = 1\nbb = 2", "=", None, "a  = 1\nbb = 2"),
            // Every occurrence is a column.
            (
                "a,b,c\naaa,bbb,c\n,,",
                ",",
                None,
                "a  ,b  ,c\naaa,bbb,c\n   ,   ,",
            ),
            // With a count only that occurrence is.
            ("a,b,c\naaa,bbb,c", ",", Some(1), "a  ,b,c\naaa,bbb,c"),
            ("a,b,c\naaa,bbb,c", ",", Some(2), "a,b    ,c\naaa,bbb,c"),
            ("a,b\naaa", ",", Some(3), "a,b\naaa"),
            // A text of several characters, and characters of several bytes.
            ("a := 1\nbbb := 2", ":=", None, "a   := 1\nbbb := 2"),
            ("é → 1\nééé → 2", "→", None, "é   → 1\nééé → 2"),
            ("a\nb", "=", None, "a\nb"),
            ("a=1", "", None, "a=1"),
        ] {
            assert_eq!(aligned(text, pattern, false, nth), want, "{text:?}");
        }
    }

    #[test]
    fn or_after_it() {
        for (text, pattern, nth, want) in [
            ("a, 1\nbbb, 2", ",", None, "a,   1\nbbb, 2"),
            ("a,1,x\nbbb,22,y", ",", None, "a,  1, x\nbbb,22,y"),
            ("a,     1\nbbb, 2", ",", None, "a,   1\nbbb, 2"),
            // Nothing follows: no blanks are left at the end of a line.
            ("a,\nbbb, 2", ",", None, "a,\nbbb, 2"),
            ("a,b,c\naaa,bbb,c", ",", Some(2), "a,b,    c\naaa,bbb,c"),
        ] {
            assert_eq!(aligned(text, pattern, true, nth), want, "{text:?}");
        }
    }

    fn translated(emacs: &str) -> String {
        emacs_regexp(emacs).unwrap().as_str().to_owned()
    }

    // spec: lisp/elisp-lite#R101
    #[test]
    fn emacs_regular_expressions_are_translated() {
        for (emacs, rust) in [
            ("=", "="),
            (r"\(a\|b\)+", "(a|b)+"),
            (r"\(?:a\)", "(?:a)"),
            (r"\(?2:a\)", "(a)"),
            ("(a|b){2}", r"\(a\|b\)\{2\}"),
            (r"a\{2,3\}", "a{2,3}"),
            ("^a$", "^a$"),
            ("a^b$c", r"a\^b\$c"),
            (r"\(^a$\|^b$\)", "(^a$|^b$)"),
            ("*a", r"\*a"),
            ("^*", r"^\*"),
            (r"[]a\-]", r"[\]a\\-]"),
            ("[[:space:]&]", r"[ \t\n\r\x0C\&]"),
            (
                r"\s-+\sw\S-",
                r"[ \t\n\r\x0C]+[\p{L}\p{M}\p{N}][^ \t\n\r\x0C]",
            ),
            (
                r"\w\W\s_",
                r"[\p{L}\p{M}\p{N}][^\p{L}\p{M}\p{N}][\-_+*/&|<>=$%!?~^]",
            ),
            (r"a\{,2\}", "a{0,2}"),
            (r"\<w\>\_<\`\'", r"\b{start}w\b{end}\b{start}\A\z"),
            (r"\.\*\[\\", r"\.\*\[\\"),
            ("é→", "é→"),
        ] {
            assert_eq!(translated(emacs), rust, "{emacs}");
        }
        for bad in [r"\(a", "[a", r"a\", r"\(a\)\1", r"\sQ", r"a\{x\}"] {
            assert!(emacs_regexp(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_regular_expression_aligns_what_it_matches() {
        let align = |text: &str, emacs: &str, right: bool| {
            let mut lines: Vec<Line> = text
                .split('\n')
                .map(|line| Line {
                    chars: line.chars().collect(),
                    mark: None,
                })
                .collect();
            align_lines(&mut lines, &emacs_regexp(emacs).unwrap(), right, None);
            lines
                .iter()
                .map(|line| line.chars.iter().collect::<String>())
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert_eq!(
            align("a := 1\nbbb = 2\ncc => 3", r"\(:=\|=>\|=\)", false),
            "a   := 1\nbbb = 2\ncc  => 3"
        );
        assert_eq!(align("a: 1\nbbb:  2", ":[ ]*", true), "a:    1\nbbb:  2");
        assert_eq!(align("x1 y\nxx22 y", "[0-9]+", false), "x 1 y\nxx22 y");
        // An empty match lines nothing up.
        assert_eq!(align("a=1\nbb=2", "x*", false), "a=1\nbb=2");
        // `^` matches at the start of the line only.
        assert_eq!(align("ab\naab", "^a", false), "ab\naab");
    }
}
