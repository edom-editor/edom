//! evil-tex: LaTeX's text objects, toggles, section motions and surround pairs, on in
//! buffers of LaTeX files as `evil-tex-mode` on `LaTeX-mode-hook` turns it on in Emacs.
//!
//! Written from evil-tex 20230715 (`~/.emacs.d/elpa/evil-tex-*`), with its default
//! settings (`evil-tex-toggle-override-m`, newlines selected and inserted with
//! environments). Like evil-tex, the objects are found by searching the text, not from a
//! parse: a document being typed is rarely well formed. See EV-0028 in
//! docs/design/decisions/evil.md.
//!
//! Everything here is a pure function of the text and a position; `tex_commands.rs` wires
//! them to keys.

/// A delimited object: the delimiters are `[outer.0, inner.0)` and `[inner.1, outer.1)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Obj {
    pub(crate) outer: (usize, usize),
    pub(crate) inner: (usize, usize),
}

/// The objects of evil-tex's text object maps, by their key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TexObject {
    /// `m`: `\(…\)`, `\[…\]` or `$…$`, whichever is closest.
    Math,
    /// `d`: `(…)`, `[…]`, `\{…\}`, `\langle…\rangle`, `\lvert…\rvert`, `\lVert…\rVert`,
    /// bare or with `\left`/`\right`, `\bigl`/`\bigr` and the other sizes.
    Delim,
    /// `c`: a command with its arguments; inner is inside its braces or brackets.
    Command,
    /// `e`: `\begin{…}…\end{…}`; inner leaves out the newline after `\begin` and before
    /// `\end`.
    Env,
    /// `S`: a heading and its text up to the next heading as important.
    Section,
    /// `^`: a superscript, with `^` and its braces outside.
    Superscript,
    /// `_`: a subscript.
    Subscript,
    /// `q`: `` `…' ``.
    SingleQuote,
    /// `Q`: ``` ``…'' ```.
    DoubleQuote,
}

impl TexObject {
    pub const ALL: [TexObject; 9] = [
        TexObject::Env,
        TexObject::Command,
        TexObject::Math,
        TexObject::Delim,
        TexObject::Section,
        TexObject::Superscript,
        TexObject::Subscript,
        TexObject::SingleQuote,
        TexObject::DoubleQuote,
    ];

    /// Its key after `i` and `a`.
    pub fn key(self) -> char {
        match self {
            TexObject::Math => 'm',
            TexObject::Delim => 'd',
            TexObject::Command => 'c',
            TexObject::Env => 'e',
            TexObject::Section => 'S',
            TexObject::Superscript => '^',
            TexObject::Subscript => '_',
            TexObject::SingleQuote => 'q',
            TexObject::DoubleQuote => 'Q',
        }
    }

    /// The object of the key `c`.
    pub fn of_key(c: char) -> Option<TexObject> {
        TexObject::ALL.into_iter().find(|o| o.key() == c)
    }

    /// The name of its commands after `evil-tex-a-` and `evil-tex-inner-`.
    pub fn name(self) -> &'static str {
        match self {
            TexObject::Math => "math",
            TexObject::Delim => "delim",
            TexObject::Command => "command",
            TexObject::Env => "env",
            TexObject::Section => "section",
            TexObject::Superscript => "superscript",
            TexObject::Subscript => "subscript",
            TexObject::SingleQuote => "single-latex-quote",
            TexObject::DoubleQuote => "double-latex-quote",
        }
    }

    pub fn describe(self) -> &'static str {
        match self {
            TexObject::Math => "the math around point: \\(…\\), \\[…\\] or $…$, the closest",
            TexObject::Delim => {
                "the delimiters around point: (…), […], \\{…\\}, \\langle…\\rangle, \
                 \\lvert…\\rvert or \\lVert…\\rVert, bare or sized (\\left, \\bigl, …)"
            }
            TexObject::Command => "the LaTeX command at point with its arguments",
            TexObject::Env => "the environment around point (\\begin{…} to \\end{…})",
            TexObject::Section => {
                "the section at point: its heading, down to the next heading as important"
            }
            TexObject::Superscript => "the superscript at point (^x, ^{…}, ^\\cmd)",
            TexObject::Subscript => "the subscript at point (_x, _{…}, _\\cmd)",
            TexObject::SingleQuote => "the LaTeX single quote around point (`…')",
            TexObject::DoubleQuote => "the LaTeX double quote around point (``…'')",
        }
    }

    /// The object at `pos` in `text`.
    pub(crate) fn find(self, text: &[char], pos: usize) -> Option<Obj> {
        match self {
            TexObject::Math => math(text, pos),
            TexObject::Delim => delim(text, pos),
            TexObject::Command => command(text, pos).map(|(obj, _)| obj),
            TexObject::Env => env(text, pos),
            TexObject::Section => section(text, pos).map(|(obj, _)| obj),
            TexObject::Superscript => script(text, pos, '^'),
            TexObject::Subscript => script(text, pos, '_'),
            TexObject::SingleQuote => closest(text, pos, paired(text, pos, "`", "'")),
            TexObject::DoubleQuote => closest(text, pos, paired(text, pos, "``", "''")),
        }
    }
}

// ----- searching the text ------------------------------------------------------------------------

/// Whether `text` has `s` at `at`.
pub(crate) fn looking_at(text: &[char], at: usize, s: &str) -> bool {
    (at..).zip(s.chars()).all(|(i, c)| text.get(i) == Some(&c))
}

fn line_start(text: &[char], pos: usize) -> usize {
    let pos = pos.min(text.len());
    text[..pos]
        .iter()
        .rposition(|c| *c == '\n')
        .map_or(0, |i| i + 1)
}

fn line_end(text: &[char], pos: usize) -> usize {
    text[pos.min(text.len())..]
        .iter()
        .position(|c| *c == '\n')
        .map_or(text.len(), |i| pos + i)
}

/// Past the group that opens at `at` (`{` or `[`), counting nested groups of the same kind
/// and skipping escaped characters; `None` when it does not close.
pub(crate) fn skip_group(text: &[char], at: usize) -> Option<usize> {
    let open = *text.get(at)?;
    let close = match open {
        '{' => '}',
        '[' => ']',
        '(' => ')',
        _ => return None,
    };
    let mut depth = 0usize;
    let mut i = at;
    while i < text.len() {
        match text[i] {
            '\\' => i += 1,
            c if c == open => depth += 1,
            c if c == close => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// The start of the group that closes just before `end` (`}`), as `backward-sexp`.
fn group_start(text: &[char], end: usize) -> Option<usize> {
    let close = *text.get(end.checked_sub(1)?)?;
    let open = match close {
        '}' => '{',
        ']' => '[',
        ')' => '(',
        _ => return None,
    };
    let mut depth = 0usize;
    let mut i = end;
    while i > 0 {
        i -= 1;
        let escaped = i > 0 && text[i - 1] == '\\';
        match text[i] {
            c if c == close && !escaped => depth += 1,
            c if c == open && !escaped => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// The pairs of `open` and `close` (strings) in `text` whose span holds `pos`, innermost
/// first, as `evil-select-paren` finds them: nested pairs counted, delimiters included in
/// the span. The inner part leaves out a line end right after `open` and the blanks before
/// `close` on its line, as evil's exclusive selection does.
fn paired(text: &[char], pos: usize, open: &str, close: &str) -> Vec<Obj> {
    let (open_len, close_len) = (open.chars().count(), close.chars().count());
    let mut stack: Vec<usize> = Vec::new();
    let mut found = Vec::new();
    let mut i = 0;
    while i < text.len() {
        if looking_at(text, i, close) && !stack.is_empty() {
            let start = stack.pop().unwrap_or(0);
            let end = i + close_len;
            if start <= pos && pos < end {
                found.push(Obj {
                    outer: (start, end),
                    inner: trim_inner(text, start + open_len, i),
                });
            }
            i = end;
        } else if looking_at(text, i, open) {
            stack.push(i);
            i += open_len;
        } else {
            i += 1;
        }
    }
    found.sort_by_key(|obj| std::cmp::Reverse(obj.outer.0));
    found
}

/// `[start, end)` without a line end that follows `start` on a line of blanks, and without
/// the blanks of `end`'s line before it when nothing else is there.
fn trim_inner(text: &[char], start: usize, end: usize) -> (usize, usize) {
    let mut s = start;
    let blank = |c: &char| *c == ' ' || *c == '\t';
    let rest = line_end(text, start).min(end);
    if rest < end && text[start..rest].iter().all(blank) {
        s = rest + 1;
    }
    let mut e = end;
    let bol = line_start(text, end).max(s);
    if bol > s && text[bol..end].iter().all(blank) {
        e = bol;
    }
    (s, e.max(s))
}

/// The `$…$` pairs of `pos`'s line: unescaped dollars paired in order. The pair that holds
/// `pos`, else the next one after it, as evil's quote objects choose.
fn dollars(text: &[char], pos: usize) -> Option<Obj> {
    let (start, end) = (line_start(text, pos), line_end(text, pos));
    let marks: Vec<usize> = (start..end)
        .filter(|&i| text[i] == '$' && (i == 0 || text[i - 1] != '\\'))
        .collect();
    let pairs: Vec<Obj> = marks
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&[open, close]| Obj {
            outer: (open, close + 1),
            inner: (open + 1, close),
        })
        .collect();
    pairs
        .iter()
        .find(|obj| obj.outer.0 <= pos && pos < obj.outer.1)
        .or_else(|| pairs.iter().find(|obj| obj.outer.0 > pos))
        .copied()
}

/// evil-tex's choice between candidates (`evil-tex--delim-compare`): one that holds `pos`
/// over one that does not; of two that hold it, the one whose inner part starts closer
/// (the innermost), and of two with the same inner start the wider (`\left(` over `(`); of
/// two in front, the one whose inner part starts closer.
fn better(pos: usize, x: &Obj, y: &Obj) -> bool {
    let p = i64::try_from(pos).unwrap_or(i64::MAX);
    let at = |v: usize| p - i64::try_from(v).unwrap_or(i64::MAX);
    let (ldix, ldax, rdax) = (at(x.inner.0), at(x.outer.0), at(x.outer.1));
    let (ldiy, lday, rday) = (at(y.inner.0), at(y.outer.0), at(y.outer.1));
    let inx = ldax >= 0 && rdax <= 0;
    let iny = lday >= 0 && rday <= 0;
    match (inx, iny) {
        (false, false) => ldix.abs() < ldiy.abs(),
        (false, true) => false,
        (true, false) => true,
        (true, true) => ldix < ldiy || (ldix == ldiy && ldax > lday),
    }
}

/// The best of `candidates` for `pos`.
fn closest(_text: &[char], pos: usize, candidates: Vec<Obj>) -> Option<Obj> {
    let mut best: Option<Obj> = None;
    for obj in candidates {
        match &best {
            Some(b) if !better(pos, &obj, b) => {}
            _ => best = Some(obj),
        }
    }
    best
}

fn math(text: &[char], pos: usize) -> Option<Obj> {
    let mut candidates = Vec::new();
    candidates.extend(paired(text, pos, "\\(", "\\)").into_iter().next());
    candidates.extend(paired(text, pos, "\\[", "\\]").into_iter().next());
    candidates.extend(dollars(text, pos));
    closest(text, pos, candidates)
}

/// The delimiters of [`TexObject::Delim`] and the sizes they come in.
const DELIMS: [(&str, &str); 6] = [
    ("(", ")"),
    ("[", "]"),
    ("\\{", "\\}"),
    ("\\langle", "\\rangle"),
    ("\\lvert", "\\rvert"),
    ("\\lVert", "\\rVert"),
];
const SIZES: [(&str, &str); 10] = [
    ("", ""),
    ("\\left", "\\right"),
    ("\\bigl", "\\bigr"),
    ("\\big", "\\big"),
    ("\\biggl", "\\biggr"),
    ("\\bigg", "\\bigg"),
    ("\\Bigl", "\\Bigr"),
    ("\\Big", "\\Big"),
    ("\\Biggl", "\\Biggr"),
    ("\\Bigg", "\\Bigg"),
];

fn delim(text: &[char], pos: usize) -> Option<Obj> {
    let mut candidates = Vec::new();
    for (l, r) in DELIMS {
        for (pl, pr) in SIZES {
            let (open, close) = (format!("{pl}{l}"), format!("{pr}{r}"));
            candidates.extend(paired(text, pos, &open, &close).into_iter().next());
        }
    }
    closest(text, pos, candidates)
}

/// The end of the command whose backslash is at `start`: its name (letters and `@`, or one
/// other character), a `*`, and the `{…}` and `[…]` groups right after it.
fn command_end(text: &[char], start: usize) -> usize {
    let mut i = start + 1;
    let letter = |c: char| c.is_ascii_alphabetic() || c == '@';
    if text.get(i).copied().is_some_and(letter) {
        while text.get(i).copied().is_some_and(letter) {
            i += 1;
        }
        if text.get(i) == Some(&'*') {
            i += 1;
        }
    } else if i < text.len() {
        i += 1;
    }
    while let Some(end) = skip_group(text, i) {
        i = end;
    }
    i
}

/// The command at `pos` (`TeX-find-macro-boundaries`): the nearest backslash at or before
/// `pos` whose command reaches past it. Inner is from after its first brace or bracket (or
/// its end, when it has none) to before its last brace or bracket. Also whether it has no
/// argument (`\epsilon`), which `csc` keeps.
pub(crate) fn command(text: &[char], pos: usize) -> Option<(Obj, bool)> {
    let pos = pos.min(text.len().saturating_sub(1));
    let mut b = pos + 1;
    while b > 0 {
        b -= 1;
        if text[b] != '\\' || (b > 0 && text[b - 1] == '\\' && !is_command_start(text, b)) {
            continue;
        }
        let end = command_end(text, b);
        if pos < end {
            let brace = (b..end).find(|&i| text[i] == '{' || text[i] == '[');
            let inner_start = brace.map_or(end, |i| i + 1);
            let inner_end = if brace.is_some() && matches!(text.get(end - 1), Some('}' | ']')) {
                end - 1
            } else {
                end
            };
            let obj = Obj {
                outer: (b, end),
                inner: (inner_start, inner_end.max(inner_start)),
            };
            return Some((obj, brace.is_none()));
        }
    }
    None
}

/// Whether the backslash at `at`, after another, starts a command: it does when the one
/// before is itself the second of a pair (`\\\alpha`).
fn is_command_start(text: &[char], at: usize) -> bool {
    let run = text[..at].iter().rev().take_while(|c| **c == '\\').count();
    run % 2 == 0
}

/// `\begin{NAME}` or `\end{NAME}` at `at`: whether it begins, and where it ends.
fn env_token(text: &[char], at: usize) -> Option<(bool, usize)> {
    let begins = if looking_at(text, at, "\\begin{") {
        true
    } else if looking_at(text, at, "\\end{") {
        false
    } else {
        return None;
    };
    let brace = at + if begins { 6 } else { 4 };
    Some((begins, skip_group(text, brace)?))
}

/// The environments of `text` that hold `pos`, innermost first: begins and ends matched
/// as `LaTeX-find-matching-begin` counts them, whatever their names.
fn env(text: &[char], pos: usize) -> Option<Obj> {
    let mut stack: Vec<(usize, usize)> = Vec::new();
    let mut best: Option<Obj> = None;
    let mut i = 0;
    while i < text.len() {
        if text[i] == '%' && (i == 0 || text[i - 1] != '\\') {
            i = line_end(text, i);
            continue;
        }
        let Some((begins, end)) = env_token(text, i) else {
            i += 1;
            continue;
        };
        if begins {
            stack.push((i, end));
        } else if let Some((start, head_end)) = stack.pop() {
            if start <= pos && pos < end && best.is_none_or(|b| start > b.outer.0) {
                // Past the arguments after `\begin{…}`, then a newline and indentation.
                let mut inner_start = head_end;
                while let Some(next) = skip_group(text, inner_start) {
                    inner_start = next;
                }
                if text.get(inner_start) == Some(&'\n') {
                    inner_start += 1;
                    while matches!(text.get(inner_start), Some(' ' | '\t')) {
                        inner_start += 1;
                    }
                }
                let mut inner_end = i;
                let bol = line_start(text, i);
                if bol > inner_start && text[bol..i].iter().all(|c| *c == ' ' || *c == '\t') {
                    inner_end = bol - 1;
                }
                best = Some(Obj {
                    outer: (start, end),
                    inner: (inner_start, inner_end.max(inner_start)),
                });
            }
        }
        i = end;
    }
    best
}

/// The heading commands, most important first.
const SECTIONS: [&str; 7] = [
    "part",
    "chapter",
    "section",
    "subsection",
    "subsubsection",
    "paragraph",
    "subparagraph",
];

/// The heading command at `at` (`\section`, `\section*`): its rank in [`SECTIONS`].
fn heading_at(text: &[char], at: usize) -> Option<usize> {
    if text.get(at) != Some(&'\\') {
        return None;
    }
    SECTIONS.iter().position(|name| {
        let after = at + 1 + name.len();
        looking_at(text, at + 1, name)
            && !text
                .get(after)
                .is_some_and(|c| c.is_alphanumeric() || *c == '_')
    })
}

/// The section at `pos`: from its heading's backslash down to the line of the next heading
/// as important or more, `\end{document}` or the end. Inner starts after the heading's
/// title (and its line end). Also the heading's rank.
pub(crate) fn section(text: &[char], pos: usize) -> Option<(Obj, usize)> {
    let pos = pos.min(text.len());
    // On the heading's line, the backslash before point; else the heading before.
    let bol = line_start(text, pos);
    let on_line = (bol..=pos.min(text.len().saturating_sub(1)))
        .rev()
        .find(|&i| text.get(i) == Some(&'\\'));
    let (start, rank) = match on_line.and_then(|i| heading_at(text, i).map(|r| (i, r))) {
        Some(found) => found,
        None => (0..pos)
            .rev()
            .find_map(|i| heading_at(text, i).map(|r| (i, r)))?,
    };
    let brace = (start..text.len()).find(|&i| text[i] == '{')?;
    let mut inner_start = skip_group(text, brace)?;
    if text.get(inner_start) == Some(&'\n') {
        inner_start += 1;
    }
    let mut end = text.len();
    let mut i = inner_start;
    while i < text.len() {
        if heading_at(text, i).is_some_and(|r| r <= rank) || looking_at(text, i, "\\end{document}")
        {
            end = line_start(text, i);
            break;
        }
        i += 1;
    }
    let end = end.max(inner_start);
    Some((
        Obj {
            outer: (start, end),
            inner: (inner_start, end),
        },
        rank,
    ))
}

/// The next heading after `pos` (`forward`) or before it.
pub(crate) fn heading_near(text: &[char], pos: usize, forward: bool) -> Option<usize> {
    if forward {
        let from = match heading_at(text, pos) {
            Some(_) => pos + 1,
            None => pos,
        };
        (from..text.len()).find(|&i| heading_at(text, i).is_some())
    } else {
        (0..pos.min(text.len()))
            .rev()
            .find(|&i| heading_at(text, i).is_some())
    }
}

/// Past the `^` or `_` of the script at `pos` (`evil-tex--goto-script-prefix`): one within
/// the next two lines whose base (`a`, `{…}`, `\cmd`) point is on, else the one before
/// point back to the start of the previous line.
fn script_prefix(text: &[char], pos: usize, sign: char) -> Option<usize> {
    let limit = line_end(text, (line_end(text, pos) + 1).min(text.len()));
    if let Some(m) = (pos..limit).find(|&i| text[i] == sign) {
        let base = if m > 0 && text[m - 1] == '}' {
            group_start(text, m)
        } else {
            let bol = line_start(text, m);
            let command = (bol..m).rev().find(|&i| text[i] == '\\').filter(|&b| {
                let mut e = b + 1;
                while text
                    .get(e)
                    .is_some_and(|c| c.is_ascii_alphabetic() || *c == '@' || *c == '*')
                {
                    e += 1;
                }
                e > b + 1 && e == m
            });
            command.or(m.checked_sub(1))
        };
        if base.is_some_and(|b| b <= pos && pos <= m) {
            return Some(m + 1);
        }
    }
    let back = line_start(text, line_start(text, pos).saturating_sub(1));
    (back..pos).rev().find(|&i| text[i] == sign).map(|m| m + 1)
}

fn script(text: &[char], pos: usize, sign: char) -> Option<Obj> {
    let after = script_prefix(text, pos, sign)?;
    let outer_start = after - 1;
    let (inner_start, inner_end, outer_end) = if text.get(after) == Some(&'{') {
        let end = skip_group(text, after)?;
        (after + 1, end - 1, end)
    } else if text.get(after) == Some(&'\\')
        && text
            .get(after + 1)
            .is_some_and(|c| c.is_ascii_alphabetic() || *c == '@' || *c == '*')
    {
        let mut end = after + 1;
        while text
            .get(end)
            .is_some_and(|c| c.is_ascii_alphabetic() || *c == '@' || *c == '*')
        {
            end += 1;
        }
        while let Some(next) = skip_group(text, end) {
            end = next;
        }
        (after, end, end)
    } else {
        let end = (after + 1).min(text.len());
        (after, end, end)
    };
    Some(Obj {
        outer: (outer_start, outer_end),
        inner: (inner_start, inner_end),
    })
}

/// Whether `pos` is in math (`texmathp`, roughly): in a math object, or in an environment
/// of displayed math.
pub(crate) fn in_math(text: &[char], pos: usize) -> bool {
    if math(text, pos).is_some_and(|m| m.inner.0 <= pos && pos <= m.inner.1) {
        return true;
    }
    let Some(env) = env(text, pos) else {
        return false;
    };
    let name: String = text[env.outer.0 + 7..]
        .iter()
        .take_while(|c| **c != '}')
        .collect();
    let base = name.trim_end_matches('*');
    matches!(
        base,
        "equation"
            | "align"
            | "alignat"
            | "flalign"
            | "gather"
            | "multline"
            | "eqnarray"
            | "math"
            | "displaymath"
            | "array"
            | "cases"
    )
}

/// `M-n` (`evil-tex-brace-movement`): from inside a group, to just after it; if another
/// group follows, to just before its closing brace.
pub(crate) fn brace_movement(text: &[char], pos: usize) -> Option<usize> {
    let bol = line_start(text, pos);
    let open = (bol..pos.min(text.len())).rev().find(|&i| text[i] == '{')?;
    let after = skip_group(text, open)?;
    if text.get(after) == Some(&'{') {
        Some(skip_group(text, after)? - 1)
    } else {
        Some(after)
    }
}

// ----- the surround pairs and the toggles ---------------------------------------------------------

/// The environments of evil-tex's env map (after `yse`, `cse`): key and name. `x` asks for
/// a name; `t` starts the theorem keys.
pub(crate) const ENVS: [(&str, &str); 31] = [
    ("e", "equation"),
    ("E", "equation*"),
    ("f", "figure"),
    ("i", "itemize"),
    ("I", "enumerate"),
    ("b", "frame"),
    ("a", "align"),
    ("A", "align*"),
    ("y", "array"),
    ("n", "alignat"),
    ("N", "alignat*"),
    ("r", "eqnarray"),
    ("l", "flalign"),
    ("L", "flalign*"),
    ("g", "gather"),
    ("G", "gather*"),
    ("m", "multline"),
    ("M", "multline*"),
    ("c", "cases"),
    ("z", "tikzpicture"),
    ("ta", "axiom"),
    ("tc", "corollary"),
    ("tC", "claim"),
    ("td", "definition"),
    ("te", "examples"),
    ("ts", "exercise"),
    ("tl", "lemma"),
    ("tp", "proof"),
    ("tq", "question"),
    ("tr", "remark"),
    ("tt", "theorem"),
];

/// The pair that surrounds with the environment `name`, on lines of their own.
pub(crate) fn env_pair(name: &str) -> (String, String) {
    (format!("\\begin{{{name}}}\n"), format!("\n\\end{{{name}}}"))
}

/// The delimiter map (after `ysd`, `csd`): key, left, right.
pub(crate) const DELIM_PAIRS: [(char, &str, &str); 12] = [
    ('P', "(", ")"),
    ('p', "\\left(", "\\right)"),
    ('S', "[", "]"),
    ('s', "\\left[", "\\right]"),
    ('C', "\\{", "\\}"),
    ('c', "\\left\\{", "\\right\\}"),
    ('R', "\\langle ", "\\rangle"),
    ('r', "\\left\\langle ", "\\right\\rangle"),
    ('v', "\\left\\lvert", "\\right\\rvert"),
    ('V', "\\lvert", "\\rvert"),
    ('n', "\\left\\lVert", "\\right\\rVert"),
    ('N', "\\lVert", "\\rVert"),
];

/// The accent map (after `ys;`): key and command (`\hat{`…`}`); the styles depend on
/// whether the text is in math, and the sizes are groups.
pub(crate) fn accent_pair(key: char, math: bool) -> Option<(String, String)> {
    let command = match key {
        '.' => "dot",
        ':' => "ddot",
        '~' => "tilde",
        'N' => "widetilde",
        '^' => "hat",
        'H' => "widehat",
        '-' => "bar",
        'T' => "overline",
        '_' => "underline",
        '{' => "overbrace",
        '}' => "underbrace",
        '>' => "vec",
        '/' => "grave",
        '"' => "acute",
        'v' => "check",
        'u' => "breve",
        'm' => "mbox",
        'c' => "mathcal",
        'q' => "sqrt",
        'l' => "textsl",
        'r' => pick(math, "mathrm", "textrm"),
        'i' => pick(math, "mathit", "textit"),
        'b' => pick(math, "mathbf", "textbf"),
        'e' => pick(math, "mathem", "emph"),
        'y' => pick(math, "mathtt", "texttt"),
        'f' => pick(math, "mathsf", "textsf"),
        '0' => return Some(("{\\textstyle ".into(), "}".into())),
        '1' => return Some(("{\\displaystyle ".into(), "}".into())),
        '2' => return Some(("{\\scriptstyle ".into(), "}".into())),
        '3' => return Some(("{\\scriptscriptstyle ".into(), "}".into())),
        _ => return None,
    };
    Some((format!("\\{command}{{"), "}".into()))
}

fn pick(math: bool, yes: &'static str, no: &'static str) -> &'static str {
    if math {
        yes
    } else {
        no
    }
}

/// The pairs of evil-tex's surround characters that need nothing more read.
pub(crate) fn simple_pair(c: char) -> Option<(&'static str, &'static str)> {
    Some(match c {
        'm' => ("\\(", "\\)"),
        'M' => ("\\[", "\\]"),
        'q' => ("`", "'"),
        'Q' => ("``", "''"),
        '^' => ("^{", "}"),
        '_' => ("_{", "}"),
        'T' => ("&", "&"),
        _ => return None,
    })
}

/// An edit: replace `[start, end)` with the text.
pub(crate) type Edit = (usize, usize, String);

/// The size commands `mtd` takes off a delimiter, longest first.
const SIZE_WORDS: [&str; 14] = [
    "\\left", "\\right", "\\biggl", "\\biggr", "\\Biggl", "\\Biggr", "\\bigl", "\\bigr", "\\Bigl",
    "\\Bigr", "\\bigg", "\\Bigg", "\\big", "\\Big",
];

fn strip_size(s: &str) -> &str {
    SIZE_WORDS
        .iter()
        .find_map(|w| s.strip_prefix(w))
        .unwrap_or(s)
}

/// `mtd`: `(x)` to `\left(x\right)`, and a sized pair back to a bare one.
pub(crate) fn toggle_delim(text: &[char], pos: usize) -> Option<Vec<Edit>> {
    let obj = delim(text, pos)?;
    let left: String = text[obj.outer.0..obj.inner.0].iter().collect();
    let right: String = text[obj.inner.1..obj.outer.1].iter().collect();
    let sized = SIZE_WORDS.iter().any(|w| left.starts_with(w));
    let (l, r) = if sized {
        (strip_size(&left).to_owned(), strip_size(&right).to_owned())
    } else {
        (format!("\\left{left}"), format!("\\right{right}"))
    };
    Some(vec![
        (obj.inner.1, obj.outer.1, r),
        (obj.outer.0, obj.inner.0, l),
    ])
}

/// `mte`: `\begin{equation}` to `\begin{equation*}` and back, with its `\end`.
pub(crate) fn toggle_env(text: &[char], pos: usize) -> Option<Vec<Edit>> {
    let obj = env(text, pos)?;
    let star = |brace_end: usize| -> Edit {
        // `brace_end` is just past the name's closing brace.
        let at = brace_end - 1;
        if text.get(at - 1) == Some(&'*') {
            (at - 1, at, String::new())
        } else {
            (at, at, "*".to_owned())
        }
    };
    let begin_end = skip_group(text, obj.outer.0 + 6)?;
    Some(vec![star(obj.outer.1), star(begin_end)])
}

/// `mtm`: `\(x\)` to `\[x\]` and back. `$x$` stays.
pub(crate) fn toggle_math(text: &[char], pos: usize) -> Option<Vec<Edit>> {
    let obj = math(text, pos)?;
    let (l, r) = if looking_at(text, obj.outer.0, "\\(") {
        ("\\[", "\\]")
    } else if looking_at(text, obj.outer.0, "\\[") {
        ("\\(", "\\)")
    } else {
        return None;
    };
    Some(vec![
        (obj.inner.1, obj.outer.1, r.to_owned()),
        (obj.outer.0, obj.inner.0, l.to_owned()),
    ])
}

/// `mtM`: math to an `align*` environment on lines of its own, and an environment to
/// `\[…\]`.
pub(crate) fn toggle_math_align(text: &[char], pos: usize) -> Option<Vec<Edit>> {
    if let Some(obj) = math(text, pos).filter(|m| m.outer.0 <= pos && pos < m.outer.1) {
        let (mut l, r) = env_pair("align*");
        if obj.outer.0 > 0 && text[obj.outer.0 - 1] != '\n' {
            l.insert(0, '\n');
        }
        return Some(vec![
            (obj.inner.1, obj.outer.1, r),
            (obj.outer.0, obj.inner.0, l),
        ]);
    }
    let obj = env(text, pos)?;
    Some(vec![
        (obj.inner.1, obj.outer.1, "\\]".to_owned()),
        (obj.outer.0, obj.inner.0, "\\[".to_owned()),
    ])
}

/// `mtc`: `\foo` to `\foo*` and back.
pub(crate) fn toggle_command(text: &[char], pos: usize) -> Option<Vec<Edit>> {
    let (obj, _) = command(text, pos)?;
    let mut at = obj.inner.0.checked_sub(1)?;
    if matches!(text.get(at), Some('{' | '[')) {
        at = at.checked_sub(1)?;
    }
    Some(vec![if text.get(at) == Some(&'*') {
        (at, at + 1, String::new())
    } else {
        (at + 1, at + 1, "*".to_owned())
    }])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The text with `|` taken out, and where it was.
    fn at(sample: &str) -> (Vec<char>, usize) {
        let pos = sample.find('|').expect("a | in the sample");
        let pos = sample[..pos].chars().count();
        (sample.chars().filter(|c| *c != '|').collect(), pos)
    }

    /// The object's outer and inner text.
    fn show(sample: &str, object: TexObject) -> Option<(String, String)> {
        let (text, pos) = at(sample);
        let obj = object.find(&text, pos)?;
        let s = |(a, b): (usize, usize)| text[a..b].iter().collect::<String>();
        Some((s(obj.outer), s(obj.inner)))
    }

    fn both(outer: &str, inner: &str) -> Option<(String, String)> {
        Some((outer.to_owned(), inner.to_owned()))
    }

    #[test]
    fn math_is_the_closest_of_the_three_kinds() {
        assert_eq!(show("a $x^|2$ b", TexObject::Math), both("$x^2$", "x^2"));
        assert_eq!(show("$a$ and $|b$", TexObject::Math), both("$b$", "b"));
        assert_eq!(
            show("see \\(a + |b\\) here", TexObject::Math),
            both("\\(a + b\\)", "a + b")
        );
        assert_eq!(
            show("\\[\n  x |= 1\n\\]", TexObject::Math),
            both("\\[\n  x = 1\n\\]", "  x = 1\n")
        );
        // Before any math on the line: the next $…$.
        assert_eq!(show("|so $y$", TexObject::Math), both("$y$", "y"));
        assert_eq!(show("no | math", TexObject::Math), None);
    }

    #[test]
    fn delimiters_take_their_size_along() {
        assert_eq!(
            show("\\left( a |+ b \\right)", TexObject::Delim),
            both("\\left( a + b \\right)", " a + b ")
        );
        assert_eq!(show("f(x, (|y))", TexObject::Delim), both("(y)", "y"));
        assert_eq!(
            show("\\bigl\\{ |z \\bigr\\}", TexObject::Delim),
            both("\\bigl\\{ z \\bigr\\}", " z ")
        );
        assert_eq!(
            show("\\langle u, |v\\rangle", TexObject::Delim),
            both("\\langle u, v\\rangle", " u, v")
        );
    }

    #[test]
    fn commands_and_their_arguments() {
        assert_eq!(
            show("\\frac{a}{|b} c", TexObject::Command),
            both("\\frac{a}{b}", "a}{b")
        );
        assert_eq!(
            show("x \\eps|ilon y", TexObject::Command),
            both("\\epsilon", "")
        );
        assert_eq!(
            show("\\textbf{bo|ld} x", TexObject::Command),
            both("\\textbf{bold}", "bold")
        );
        assert_eq!(
            show("\\frac{\\al|pha}{2}", TexObject::Command),
            both("\\alpha", "")
        );
        let (text, pos) = at("x \\eps|ilon y");
        assert_eq!(command(&text, pos).map(|(_, empty)| empty), Some(true));
    }

    #[test]
    fn environments_nest_and_leave_their_lines_out_of_the_inner_part() {
        let doc = "\\begin{itemize}\n  \\item a\n  \\begin{enumerate}[x]\n    \\item |b\n  \\end{enumerate}\n\\end{itemize}\n";
        assert_eq!(
            show(doc, TexObject::Env),
            both(
                "\\begin{enumerate}[x]\n    \\item b\n  \\end{enumerate}",
                "\\item b"
            )
        );
        let outer = "\\begin{itemize}\n  \\item |a\n\\end{itemize}";
        assert_eq!(
            show(outer, TexObject::Env),
            both("\\begin{itemize}\n  \\item a\n\\end{itemize}", "\\item a")
        );
        // On the \begin or the \end itself.
        assert_eq!(
            show("|\\begin{x}y\\end{x}", TexObject::Env),
            both("\\begin{x}y\\end{x}", "y")
        );
        assert_eq!(
            show("\\begin{x}y\\end{|x}", TexObject::Env),
            both("\\begin{x}y\\end{x}", "y")
        );
    }

    #[test]
    fn scripts_take_their_braces_or_their_command() {
        assert_eq!(
            show("x|_{ij} + y", TexObject::Subscript),
            both("_{ij}", "ij")
        );
        assert_eq!(show("|a_1 + b", TexObject::Subscript), both("_1", "1"));
        assert_eq!(
            show("e^{i|\\pi}", TexObject::Superscript),
            both("^{i\\pi}", "i\\pi")
        );
        assert_eq!(
            show("x^\\al|pha", TexObject::Superscript),
            both("^\\alpha", "\\alpha")
        );
        assert_eq!(show("{(ab)}|^c", TexObject::Superscript), both("^c", "c"));
    }

    #[test]
    fn sections_run_to_the_next_heading_as_important() {
        let doc = "\\section{A}\nintro |text\n\\subsection{B}\nmore\n\\section{C}\nlast\n";
        assert_eq!(
            show(doc, TexObject::Section),
            both(
                "\\section{A}\nintro text\n\\subsection{B}\nmore\n",
                "intro text\n\\subsection{B}\nmore\n"
            )
        );
        assert_eq!(
            show("\\subsection{B}\nm|ore\n\\section{C}\n", TexObject::Section),
            both("\\subsection{B}\nmore\n", "more\n")
        );
        let (text, _) = at("|\\section{A}\nx\n\\section*{B}\n");
        assert_eq!(heading_near(&text, 0, true), Some(14));
        assert_eq!(heading_near(&text, 14, false), Some(0));
    }

    #[test]
    fn latex_quotes() {
        assert_eq!(
            show("say ``h|i'' now", TexObject::DoubleQuote),
            both("``hi''", "hi")
        );
        assert_eq!(
            show("say `h|i' now", TexObject::SingleQuote),
            both("`hi'", "hi")
        );
    }

    fn apply(text: &[char], edits: Vec<Edit>) -> String {
        let mut s: Vec<char> = text.to_vec();
        for (start, end, with) in edits {
            s.splice(start..end, with.chars());
        }
        s.into_iter().collect()
    }

    #[test]
    fn toggles() {
        let (t, p) = at("(a |+ b)");
        assert_eq!(
            apply(&t, toggle_delim(&t, p).unwrap()),
            "\\left(a + b\\right)"
        );
        let (t, p) = at("\\left[a |+ b\\right]");
        assert_eq!(apply(&t, toggle_delim(&t, p).unwrap()), "[a + b]");
        let (t, p) = at("\\bigl(a |+ b\\bigr)");
        assert_eq!(apply(&t, toggle_delim(&t, p).unwrap()), "(a + b)");
        let (t, p) = at("\\begin{equation}\n|x\n\\end{equation}");
        assert_eq!(
            apply(&t, toggle_env(&t, p).unwrap()),
            "\\begin{equation*}\nx\n\\end{equation*}"
        );
        let (t, p) = at("\\begin{align*}\n|x\n\\end{align*}");
        assert_eq!(
            apply(&t, toggle_env(&t, p).unwrap()),
            "\\begin{align}\nx\n\\end{align}"
        );
        let (t, p) = at("so \\(|x\\) is");
        assert_eq!(apply(&t, toggle_math(&t, p).unwrap()), "so \\[x\\] is");
        let (t, p) = at("so \\(|x\\) is");
        assert_eq!(
            apply(&t, toggle_math_align(&t, p).unwrap()),
            "so \n\\begin{align*}\nx\n\\end{align*} is"
        );
        let (t, p) = at("\\begin{align*}\n|x\n\\end{align*}");
        assert_eq!(apply(&t, toggle_math_align(&t, p).unwrap()), "\\[x\\]");
        let (t, p) = at("\\sec|tion{A}");
        assert_eq!(apply(&t, toggle_command(&t, p).unwrap()), "\\section*{A}");
        let (t, p) = at("\\section*{|A}");
        assert_eq!(apply(&t, toggle_command(&t, p).unwrap()), "\\section{A}");
        let (t, p) = at("\\eps|ilon");
        assert_eq!(apply(&t, toggle_command(&t, p).unwrap()), "\\epsilon*");
    }

    #[test]
    fn math_is_known_for_the_styles() {
        let (t, p) = at("$a|b$ and \\begin{align}x|\\end{align}");
        assert!(in_math(&t, p));
        let (t, p) = at("text |here $a$");
        assert!(!in_math(&t, p));
        let (t, p) = at("\\begin{align}\nx|\n\\end{align}");
        assert!(in_math(&t, p));
    }

    #[test]
    fn brace_movement_goes_to_the_next_argument() {
        let (t, p) = at("\\frac{a|}{b}");
        assert_eq!(brace_movement(&t, p), Some(10));
        let (t, p) = at("\\bar{h|} x");
        assert_eq!(brace_movement(&t, p), Some(7));
    }
}
