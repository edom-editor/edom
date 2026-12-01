//! A reader of Emacs Lisp data: the forms of installed Lisp files that edom reads without
//! evaluating them. The input methods read their translation tables with it (`latin-ltx.el`,
//! a package's `agda-input.el`), leniently, skipping what they do not understand
//! ([`read_forms`]); bookmark imports Emacs's bookmark and eww files with it, strictly, so
//! that a damaged file is refused rather than half read ([`read_all`]).

/// A Lisp form, as far as the tables need.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sexp {
    Str(String),
    Sym(String),
    Int(i64),
    Char(char),
    /// A list, with the tail of a dotted one.
    List(Vec<Sexp>, Option<Box<Sexp>>),
    Vector(Vec<Sexp>),
}

impl Sexp {
    /// The symbol's name, if it is one.
    pub fn sym(&self) -> Option<&str> {
        match self {
            Sexp::Sym(s) => Some(s),
            _ => None,
        }
    }

    /// A proper list's or a vector's items.
    pub fn items(&self) -> Option<&[Sexp]> {
        match self {
            Sexp::List(items, None) | Sexp::Vector(items) => Some(items),
            _ => None,
        }
    }

    fn quoted(what: &str, inner: Sexp) -> Sexp {
        Sexp::List(vec![Sexp::Sym(what.to_owned()), inner], None)
    }
}

struct Reader<'a> {
    text: &'a [char],
    at: usize,
    /// Whether what cannot be read is an error ([`read_all`]) rather than skipped.
    strict: bool,
    /// The first thing that could not be read, and where.
    error: Option<String>,
}

const DELIMITERS: &str = "()[]\"';`,";

impl Reader<'_> {
    fn peek(&self) -> Option<char> {
        self.text.get(self.at).copied()
    }

    /// No form: `what` is why, kept if it is the first.
    fn fail<T>(&mut self, what: &str) -> Option<T> {
        if self.error.is_none() {
            self.error = Some(format!("{what} at character {}", self.at));
        }
        None
    }

    /// Whether the character after the one at point ends an atom.
    fn delimiter_follows(&self) -> bool {
        self.text
            .get(self.at + 1)
            .is_none_or(|c| c.is_whitespace() || DELIMITERS.contains(*c))
    }

    fn skip_space(&mut self) {
        while let Some(c) = self.peek() {
            if c == ';' {
                while self.peek().is_some_and(|c| c != '\n') {
                    self.at += 1;
                }
            } else if c.is_whitespace() {
                self.at += 1;
            } else {
                break;
            }
        }
    }

    /// One form, or `None` at the end or at a closing bracket.
    fn read(&mut self, depth: usize) -> Option<Sexp> {
        if depth > 200 {
            return self.fail("nested too deeply");
        }
        self.skip_space();
        let Some(c) = self.peek() else {
            return self.fail("the text ends");
        };
        match c {
            ')' | ']' => self.fail("an unexpected closing bracket"),
            '(' => {
                self.at += 1;
                let mut items = Vec::new();
                let mut tail = None;
                loop {
                    self.skip_space();
                    match self.peek() {
                        None => return self.fail("a list is not closed"),
                        Some(')') => {
                            self.at += 1;
                            break;
                        }
                        Some('.')
                            if self.delimiter_follows() && !(self.strict && items.is_empty()) =>
                        {
                            self.at += 1;
                            tail = Some(Box::new(self.read(depth + 1)?));
                            if self.strict {
                                self.skip_space();
                                if self.peek() != Some(')') {
                                    return self.fail("a dotted list does not end after its tail");
                                }
                            }
                        }
                        Some(_) => items.push(self.read(depth + 1)?),
                    }
                }
                Some(Sexp::List(items, tail))
            }
            '[' => {
                self.at += 1;
                let mut items = Vec::new();
                loop {
                    self.skip_space();
                    match self.peek() {
                        None => return self.fail("a vector is not closed"),
                        Some(']') => {
                            self.at += 1;
                            break;
                        }
                        Some(_) => items.push(self.read(depth + 1)?),
                    }
                }
                Some(Sexp::Vector(items))
            }
            '"' => {
                self.at += 1;
                self.string()
            }
            '?' => {
                self.at += 1;
                self.character()
            }
            '\'' => {
                self.at += 1;
                Some(Sexp::quoted("quote", self.read(depth + 1)?))
            }
            '`' => {
                self.at += 1;
                Some(Sexp::quoted("backquote", self.read(depth + 1)?))
            }
            ',' => {
                self.at += 1;
                if self.peek() == Some('@') {
                    self.at += 1;
                    Some(Sexp::quoted("splice", self.read(depth + 1)?))
                } else {
                    Some(Sexp::quoted("unquote", self.read(depth + 1)?))
                }
            }
            '#' if self.text.get(self.at + 1) == Some(&'\'') => {
                self.at += 2;
                Some(Sexp::quoted("function", self.read(depth + 1)?))
            }
            // A string with text properties, `#("text" 0 4 (face bold))`: the string.
            '#' if self.text.get(self.at + 1) == Some(&'(') => {
                self.at += 1;
                Some(match self.read(depth + 1)? {
                    Sexp::List(items, None) if matches!(items.first(), Some(Sexp::Str(_))) => {
                        items.into_iter().next().expect("a first item")
                    }
                    other => other,
                })
            }
            // A hash table or a record, `#s(hash-table ...)`: its list.
            '#' if self.text.get(self.at + 1) == Some(&'s')
                && self.text.get(self.at + 2) == Some(&'(') =>
            {
                self.at += 2;
                self.read(depth + 1)
            }
            _ => self.atom(),
        }
    }

    /// The character after a backslash in a string or character literal.
    fn escape(&mut self, in_string: bool) -> Option<Option<char>> {
        let c = self.peek()?;
        self.at += 1;
        Some(Some(match c {
            'n' => '\n',
            't' => '\t',
            'r' => '\r',
            'e' => '\u{1b}',
            'a' => '\u{7}',
            'f' => '\u{c}',
            's' if !in_string || self.peek() != Some('-') => ' ',
            'd' => '\u{7f}',
            '\n' if in_string => return Some(None),
            ' ' if in_string => return Some(None),
            'x' => {
                let mut code = 0u32;
                let mut any = false;
                while let Some(d) = self.peek().and_then(|c| c.to_digit(16)) {
                    code = code.checked_mul(16)?.checked_add(d)?;
                    any = true;
                    self.at += 1;
                }
                // `\x41\ ` and `\x41;`-style terminators.
                if in_string
                    && self.peek() == Some('\\')
                    && self.text.get(self.at + 1) == Some(&' ')
                {
                    self.at += 2;
                }
                if !any {
                    return Some(Some('x'));
                }
                char::from_u32(code)?
            }
            'u' | 'U' => {
                let n = if c == 'u' { 4 } else { 8 };
                let mut code = 0u32;
                for _ in 0..n {
                    let d = self.peek()?.to_digit(16)?;
                    code = code * 16 + d;
                    self.at += 1;
                }
                char::from_u32(code)?
            }
            'N' if self.peek() == Some('{') => {
                // A character by name: not known here.
                while self.peek().is_some_and(|c| c != '}') {
                    self.at += 1;
                }
                self.at += 1;
                return None;
            }
            '0'..='7' => {
                let mut code = c.to_digit(8)?;
                for _ in 0..2 {
                    match self.peek().and_then(|c| c.to_digit(8)) {
                        Some(d) => {
                            code = code * 8 + d;
                            self.at += 1;
                        }
                        None => break,
                    }
                }
                char::from_u32(code)?
            }
            other => other,
        }))
    }

    fn string(&mut self) -> Option<Sexp> {
        let mut out = String::new();
        loop {
            let Some(c) = self.peek() else {
                return self.fail("a string is not closed");
            };
            self.at += 1;
            match c {
                '"' => return Some(Sexp::Str(out)),
                '\\' => {
                    if let Some(c) = self.escape(true)? {
                        out.push(c);
                    }
                }
                c => out.push(c),
            }
        }
    }

    fn character(&mut self) -> Option<Sexp> {
        let c = self.peek()?;
        self.at += 1;
        if c == '\\' {
            // Modifier prefixes (`?\C-a`, `?\M-x`) are not translations; read and drop them.
            if matches!(self.peek(), Some('C' | 'M' | 'S' | 'H' | 's' | 'A'))
                && self.text.get(self.at + 1) == Some(&'-')
            {
                self.at += 2;
                let _ = self.character();
                return Some(Sexp::Sym("?modified".to_owned()));
            }
            return Some(match self.escape(false)? {
                Some(c) => Sexp::Char(c),
                None => Sexp::Sym("?unnamed".to_owned()),
            });
        }
        Some(Sexp::Char(c))
    }

    fn atom(&mut self) -> Option<Sexp> {
        let mut out = String::new();
        while let Some(c) = self.peek() {
            if c.is_whitespace() || DELIMITERS.contains(c) {
                break;
            }
            self.at += 1;
            if c == '\\' {
                out.push(self.peek()?);
                self.at += 1;
            } else {
                out.push(c);
            }
        }
        if out.is_empty() {
            if self.strict {
                return self.fail("an unreadable character");
            }
            // A stray delimiter: step over it.
            self.at += 1;
            return Some(Sexp::Sym(String::new()));
        }
        Some(match out.parse::<i64>() {
            Ok(n) => Sexp::Int(n),
            Err(_) => Sexp::Sym(out),
        })
    }
}

/// Every top-level form of `text`, as far as they can be read.
pub fn read_forms(text: &str) -> Vec<Sexp> {
    let chars: Vec<char> = text.chars().collect();
    let mut reader = Reader {
        text: &chars,
        at: 0,
        strict: false,
        error: None,
    };
    let mut forms = Vec::new();
    loop {
        reader.skip_space();
        if reader.peek().is_none() {
            break;
        }
        match reader.read(0) {
            Some(form) => forms.push(form),
            // A closing bracket at top level, or an unfinished form.
            None => reader.at += 1,
        }
    }
    forms
}

/// Every top-level form of `text`, or why one cannot be read and where (`a list is not
/// closed at character 12`): an unclosed list, vector or string, a stray closing bracket, a
/// dotted list that goes on after its tail, nesting deeper than 200, a bad escape.
pub fn read_all(text: &str) -> Result<Vec<Sexp>, String> {
    let chars: Vec<char> = text.chars().collect();
    let mut reader = Reader {
        text: &chars,
        at: 0,
        strict: true,
        error: None,
    };
    let mut forms = Vec::new();
    loop {
        reader.skip_space();
        if reader.peek().is_none() {
            return Ok(forms);
        }
        match reader.read(0) {
            Some(form) => forms.push(form),
            None => {
                let at = reader.at;
                return Err(reader
                    .error
                    .unwrap_or_else(|| format!("an unreadable form at character {at}")));
            }
        }
    }
}

/// The value form of the top-level `(defcustom NAME VALUE ...)` or `(defvar NAME VALUE)`.
pub fn definition<'a>(forms: &'a [Sexp], name: &str) -> Option<&'a Sexp> {
    forms.iter().find_map(|form| {
        let items = form.items()?;
        match items {
            [head, n, value, ..]
                if matches!(head.sym(), Some("defcustom" | "defvar" | "defconst"))
                    && n.sym() == Some(name) =>
            {
                Some(value)
            }
            _ => None,
        }
    })
}

/// The string (or character) `form` denotes, quoting looked through.
pub fn string(form: &Sexp) -> Option<String> {
    match unquote(form) {
        Sexp::Str(s) => Some(s.clone()),
        Sexp::Char(c) => Some(c.to_string()),
        _ => None,
    }
}

/// `form` without a quote, backquote or unquote around it.
pub fn unquote(form: &Sexp) -> &Sexp {
    match form {
        Sexp::List(items, None) => match items.as_slice() {
            [Sexp::Sym(f), inner] if matches!(f.as_str(), "quote" | "backquote" | "unquote") => {
                unquote(inner)
            }
            _ => form,
        },
        _ => form,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_and_characters_read_their_escapes() {
        let forms = read_forms(r#"("a\"b\\c\x41\ d" ?\n ?a ?\C-x (a . b) [1 2])"#);
        let Sexp::List(items, None) = &forms[0] else {
            panic!("{forms:?}");
        };
        assert_eq!(items[0], Sexp::Str("a\"b\\cAd".to_owned()));
        assert_eq!(items[1], Sexp::Char('\n'));
        assert_eq!(items[2], Sexp::Char('a'));
        assert!(matches!(&items[4], Sexp::List(_, Some(_))));
        assert_eq!(items[5], Sexp::Vector(vec![Sexp::Int(1), Sexp::Int(2)]));
    }

    #[test]
    fn the_lenient_reader_skips_what_it_cannot_read() {
        assert_eq!(read_forms(") 1 (a b"), vec![Sexp::Int(1)]);
        let (a, b) = (Sexp::Sym("a".to_owned()), Sexp::Sym("b".to_owned()));
        assert_eq!(
            read_forms("(a . b) #'a"),
            vec![
                Sexp::List(vec![a.clone()], Some(Box::new(b))),
                Sexp::List(vec![Sexp::Sym("function".to_owned()), a], None),
            ]
        );
    }

    #[test]
    fn the_strict_reader_refuses_a_damaged_text() {
        assert_eq!(read_all(" ; nothing\n"), Ok(vec![]));
        assert!(read_all("(a b").unwrap_err().contains("not closed"));
        assert!(read_all("\"a").unwrap_err().contains("not closed"));
        assert!(read_all("a)").unwrap_err().contains("closing bracket"));
        assert!(read_all("(a . b c)").unwrap_err().contains("dotted"));
        assert!(read_all(&"(".repeat(1000)).unwrap_err().contains("deeply"));
        // Text properties and records are read as their string and their list.
        assert_eq!(
            read_all("#(\"prop\" 0 4 (face bold)) #s(a 1)"),
            Ok(vec![
                Sexp::Str("prop".to_owned()),
                Sexp::List(vec![Sexp::Sym("a".to_owned()), Sexp::Int(1)], None),
            ])
        );
    }
}
