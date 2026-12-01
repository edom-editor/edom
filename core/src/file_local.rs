//! File-local variables (Emacs's `hack-local-variables`, as the Emacs Lisp manual
//! describes them): what a file says of itself, read without evaluating anything.
//!
//! A file names them in two places. On its first line (its second, when the first starts
//! `#!`), between two `-*-`: either a mode's name alone, or `VAR: VALUE` pairs separated by
//! `;`. And near its end, in a block that opens with a line holding `Local Variables:` and
//! closes with one holding `End:`. The block is looked for in the file's last 3000
//! characters, after its last form feed. What comes before `Local Variables:` on its line
//! is the block's prefix and what comes after it the suffix; each line of the block is
//! read without them, and a line without the prefix is passed over. Each value is a Lisp
//! datum, read and not evaluated ([`crate::elisp_data`]); one that cannot be read is
//! passed over. `mode` and `eval` come through as any other name: what they mean is the
//! caller's (spec/packages/model.md R58).

use crate::elisp_data::{read_forms, Sexp};

/// How far from the end the block is looked for, in characters.
const TAIL: usize = 3000;

/// The file-local variables `text` names, in the order a reader meets them: the first
/// line's, then the block's. A name given twice is there twice; the later wins.
pub fn file_local_variables(text: &str) -> Vec<(String, Sexp)> {
    let mut out = first_line(text);
    out.extend(block(text));
    out
}

/// The last value `text` gives `name`, if any.
pub fn file_local_variable(text: &str, name: &str) -> Option<Sexp> {
    file_local_variables(text)
        .into_iter()
        .rev()
        .find_map(|(n, v)| (n == name).then_some(v))
}

/// One value: the first datum of `text`.
fn value(text: &str) -> Option<Sexp> {
    read_forms(text.trim()).into_iter().next()
}

fn first_line(text: &str) -> Vec<(String, Sexp)> {
    let mut lines = text.lines();
    let Some(mut line) = lines.next() else {
        return Vec::new();
    };
    if line.starts_with("#!") {
        line = lines.next().unwrap_or("");
    }
    let Some(start) = line.find("-*-") else {
        return Vec::new();
    };
    let inner = &line[start + 3..];
    let Some(end) = inner.find("-*-") else {
        return Vec::new();
    };
    let inner = inner[..end].trim();
    if !inner.contains(':') {
        // `-*- mode -*-`.
        return match inner {
            "" => Vec::new(),
            mode => vec![("mode".to_owned(), Sexp::Sym(mode.to_owned()))],
        };
    }
    inner
        .split(';')
        .filter_map(|pair| {
            let (name, v) = pair.split_once(':')?;
            let name = name.trim();
            (!name.is_empty()).then_some(())?;
            Some((name.to_owned(), value(v)?))
        })
        .collect()
}

fn block(text: &str) -> Vec<(String, Sexp)> {
    let tail_start = text.char_indices().rev().nth(TAIL).map_or(0, |(at, _)| at);
    let mut tail = &text[tail_start..];
    if let Some(page) = tail.rfind('\u{c}') {
        tail = &tail[page + 1..];
    }
    let Some(start) = tail.rfind("Local Variables:") else {
        return Vec::new();
    };
    let line_start = tail[..start].rfind('\n').map_or(0, |n| n + 1);
    let prefix = tail[line_start..start].trim_end();
    let after = &tail[start + "Local Variables:".len()..];
    let suffix = after.lines().next().unwrap_or("").trim();
    let mut out = Vec::new();
    for line in after.lines().skip(1) {
        let Some(rest) = line.trim_start().strip_prefix(prefix) else {
            continue;
        };
        let rest = rest.trim();
        let rest = rest.strip_suffix(suffix).unwrap_or(rest).trim();
        if rest.starts_with("End:") {
            break;
        }
        let Some((name, v)) = rest.split_once(':') else {
            continue;
        };
        let name = name.trim();
        if name.is_empty() || name.contains(char::is_whitespace) {
            continue;
        }
        if let Some(v) = value(v) {
            out.push((name.to_owned(), v));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: packages/model#R58
    #[test]
    fn the_block_at_the_end_is_read_with_its_prefix_and_suffix() {
        let text = "body\n%%% Local Variables:\n%%% TeX-master: \"main\"\n%%% fill: 72\n\
                    not a variable line\n%%% End:\n";
        let vars = file_local_variables(text);
        assert_eq!(
            vars,
            [
                ("TeX-master".to_owned(), Sexp::Str("main".to_owned())),
                ("fill".to_owned(), Sexp::Int(72)),
            ]
        );
        let c = "int x;\n/* Local Variables: */\n/* mode: c */\n/* tab-width: 4 */\n/* End: */\n";
        assert_eq!(
            file_local_variable(c, "mode"),
            Some(Sexp::Sym("c".to_owned()))
        );
        assert_eq!(file_local_variable(c, "tab-width"), Some(Sexp::Int(4)));
        // Before a form feed it is not looked at, nor more than 3000 characters back.
        let paged = format!("{text}\u{c}\nmore\n");
        assert!(file_local_variables(&paged).is_empty());
        let far = format!("{text}{}", "x".repeat(3100));
        assert!(file_local_variables(&far).is_empty());
    }

    // spec: packages/model#R58
    #[test]
    fn the_first_line_names_a_mode_or_pairs_and_the_block_wins() {
        assert_eq!(
            file_local_variables("-*- org -*-\n"),
            [("mode".to_owned(), Sexp::Sym("org".to_owned()))]
        );
        let text = "#!/bin/sh\n# -*- mode: sh; fill-column: 70 -*-\n# Local Variables:\n\
                    # fill-column: 80\n# End:\n";
        assert_eq!(
            file_local_variable(text, "fill-column"),
            Some(Sexp::Int(80))
        );
        assert_eq!(
            file_local_variable(text, "mode"),
            Some(Sexp::Sym("sh".to_owned()))
        );
    }
}
