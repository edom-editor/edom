//! The s-expression subset of docs/reference/protocol.md section 3: reader and writer.

use std::fmt;

/// One datum of the wire subset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sexp {
    Int(i64),
    Str(String),
    Sym(String),
    Bool(bool),
    List(Vec<Sexp>),
}

/// A syntax error, with the byte offset where it was detected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    pub offset: usize,
    pub message: String,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "s-expression syntax error at byte {}: {}",
            self.offset, self.message
        )
    }
}

impl std::error::Error for ParseError {}

impl Sexp {
    /// The empty list, used for "absent".
    pub fn nil() -> Sexp {
        Sexp::List(Vec::new())
    }

    pub fn sym(name: &str) -> Sexp {
        debug_assert!(is_symbol(name), "not a protocol symbol: {name:?}");
        Sexp::Sym(name.to_owned())
    }

    pub fn str(text: impl Into<String>) -> Sexp {
        Sexp::Str(text.into())
    }

    pub fn list(items: impl IntoIterator<Item = Sexp>) -> Sexp {
        Sexp::List(items.into_iter().collect())
    }

    pub fn is_nil(&self) -> bool {
        matches!(self, Sexp::List(items) if items.is_empty())
    }

    pub fn as_int(&self) -> Option<i64> {
        match self {
            Sexp::Int(n) => Some(*n),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Sexp::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_sym(&self) -> Option<&str> {
        match self {
            Sexp::Sym(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Sexp::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_list(&self) -> Option<&[Sexp]> {
        match self {
            Sexp::List(items) => Some(items),
            _ => None,
        }
    }

    /// Parse exactly one datum, allowing surrounding whitespace.
    pub fn parse(input: &str) -> Result<Sexp, ParseError> {
        let mut parser = Parser {
            input,
            pos: 0,
            comments: false,
        };
        parser.skip_whitespace();
        let datum = parser.datum(0)?;
        parser.skip_whitespace();
        if parser.pos != input.len() {
            return Err(parser.error("trailing data after datum"));
        }
        Ok(datum)
    }

    /// Parse every datum of a file written in the subset, where `;` starts a comment that
    /// runs to the end of the line (the catalogue, `api/catalogue/*.sexp`; decision 0183).
    /// The wire takes no comments: [`Sexp::parse`] refuses them.
    pub fn parse_file(input: &str) -> Result<Vec<Sexp>, ParseError> {
        let mut parser = Parser {
            input,
            pos: 0,
            comments: true,
        };
        let mut data = Vec::new();
        loop {
            parser.skip_whitespace();
            if parser.pos == input.len() {
                return Ok(data);
            }
            data.push(parser.datum(0)?);
        }
    }
}

/// `(tag rest...)`: how the files written in this syntax (the session, the undo history,
/// the bookmarks) tag a field.
pub fn tagged(tag: &str, rest: impl IntoIterator<Item = Sexp>) -> Sexp {
    Sexp::list(std::iter::once(Sexp::sym(tag)).chain(rest))
}

/// `n` as an integer datum, the largest one if it does not fit.
pub fn int(n: usize) -> Sexp {
    Sexp::Int(i64::try_from(n).unwrap_or(i64::MAX))
}

/// The arguments of the first `(key ...)` among `items`.
pub fn field<'a>(items: &'a [Sexp], key: &str) -> Option<&'a [Sexp]> {
    items.iter().find_map(|item| match item.as_list() {
        Some([head, rest @ ..]) if head.as_sym() == Some(key) => Some(rest),
        _ => None,
    })
}

/// The arguments of every `(key ...)` among `items`.
pub fn fields<'a>(items: &'a [Sexp], key: &'a str) -> impl Iterator<Item = &'a [Sexp]> + 'a {
    items.iter().filter_map(move |item| match item.as_list() {
        Some([head, rest @ ..]) if head.as_sym() == Some(key) => Some(rest),
        _ => None,
    })
}

/// The number of the first `(key N)` among `items`, 0 if there is none.
pub fn number(items: &[Sexp], key: &str) -> usize {
    field(items, key)
        .and_then(|rest| rest.first())
        .and_then(Sexp::as_int)
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(0)
}

/// The string of the first `(key "text")` among `items`.
pub fn string<'a>(items: &'a [Sexp], key: &str) -> Option<&'a str> {
    field(items, key)
        .and_then(|rest| rest.first())
        .and_then(Sexp::as_str)
}

/// Whether `name` matches the symbol grammar `[a-z][a-z0-9-]*`.
pub fn is_symbol(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some('a'..='z'))
        && chars.all(|c| matches!(c, 'a'..='z' | '0'..='9' | '-'))
}

impl fmt::Display for Sexp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Sexp::Int(n) => write!(f, "{n}"),
            Sexp::Sym(s) => f.write_str(s),
            Sexp::Bool(true) => f.write_str("#t"),
            Sexp::Bool(false) => f.write_str("#f"),
            Sexp::Str(s) => write_string(f, s),
            Sexp::List(items) => {
                f.write_str("(")?;
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        f.write_str(" ")?;
                    }
                    write!(f, "{item}")?;
                }
                f.write_str(")")
            }
        }
    }
}

fn write_string(f: &mut fmt::Formatter<'_>, s: &str) -> fmt::Result {
    f.write_str("\"")?;
    for c in s.chars() {
        match c {
            '\\' => f.write_str("\\\\")?,
            '"' => f.write_str("\\\"")?,
            '\n' => f.write_str("\\n")?,
            '\t' => f.write_str("\\t")?,
            '\r' => f.write_str("\\r")?,
            c if (c as u32) < 0x20 || c as u32 == 0x7f => write!(f, "\\U{:08X}", c as u32)?,
            c => write!(f, "{c}")?,
        }
    }
    f.write_str("\"")
}

/// Nesting limit, so hostile input cannot overflow the stack.
const MAX_DEPTH: usize = 128;

struct Parser<'a> {
    input: &'a str,
    pos: usize,
    /// Whether `;` starts a comment to the end of the line (a file, not the wire).
    comments: bool,
}

impl Parser<'_> {
    fn error(&self, message: &str) -> ParseError {
        ParseError {
            offset: self.pos,
            message: message.to_owned(),
        }
    }

    fn peek(&self) -> Option<char> {
        self.input[self.pos..].chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += c.len_utf8();
        Some(c)
    }

    fn skip_whitespace(&mut self) {
        loop {
            match self.peek() {
                Some(c) if c.is_whitespace() => {
                    self.bump();
                }
                Some(';') if self.comments => while !matches!(self.bump(), None | Some('\n')) {},
                _ => return,
            }
        }
    }

    fn at_delimiter(&self) -> bool {
        match self.peek() {
            None => true,
            Some(';') => self.comments,
            Some(c) => c.is_whitespace() || c == '(' || c == ')' || c == '"',
        }
    }

    fn datum(&mut self, depth: usize) -> Result<Sexp, ParseError> {
        if depth > MAX_DEPTH {
            return Err(self.error("nesting too deep"));
        }
        match self.peek() {
            None => Err(self.error("unexpected end of input")),
            Some('(') => {
                self.bump();
                let mut items = Vec::new();
                loop {
                    self.skip_whitespace();
                    match self.peek() {
                        None => return Err(self.error("unterminated list")),
                        Some(')') => {
                            self.bump();
                            return Ok(Sexp::List(items));
                        }
                        Some(_) => items.push(self.datum(depth + 1)?),
                    }
                }
            }
            Some(')') => Err(self.error("unexpected ')'")),
            Some('"') => self.string(),
            Some('#') => {
                self.bump();
                let value = match self.bump() {
                    Some('t') => true,
                    Some('f') => false,
                    _ => return Err(self.error("expected #t or #f")),
                };
                if !self.at_delimiter() {
                    return Err(self.error("expected #t or #f"));
                }
                Ok(Sexp::Bool(value))
            }
            Some(_) => self.atom(),
        }
    }

    fn atom(&mut self) -> Result<Sexp, ParseError> {
        let start = self.pos;
        while !self.at_delimiter() {
            self.bump();
        }
        let token = &self.input[start..self.pos];
        let digits = token.strip_prefix('-').unwrap_or(token);
        if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
            return token.parse::<i64>().map(Sexp::Int).map_err(|_| ParseError {
                offset: start,
                message: format!("integer out of range: {token}"),
            });
        }
        if is_symbol(token) {
            return Ok(Sexp::Sym(token.to_owned()));
        }
        Err(ParseError {
            offset: start,
            message: format!("invalid token: {token:?}"),
        })
    }

    fn string(&mut self) -> Result<Sexp, ParseError> {
        self.bump(); // opening quote
        let mut out = String::new();
        loop {
            match self.bump() {
                None => return Err(self.error("unterminated string")),
                Some('"') => return Ok(Sexp::Str(out)),
                Some('\\') => match self.bump() {
                    Some('\\') => out.push('\\'),
                    Some('"') => out.push('"'),
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some('r') => out.push('\r'),
                    Some('a') => out.push('\u{07}'),
                    Some('b') => out.push('\u{08}'),
                    Some('v') => out.push('\u{0B}'),
                    Some('f') => out.push('\u{0C}'),
                    Some('e') => out.push('\u{1B}'),
                    Some('u') => out.push(self.hex_escape(4)?),
                    Some('U') => out.push(self.hex_escape(8)?),
                    _ => return Err(self.error("unknown string escape")),
                },
                Some(c) => out.push(c),
            }
        }
    }

    fn hex_escape(&mut self, max_digits: usize) -> Result<char, ParseError> {
        let mut value: u32 = 0;
        let mut digits = 0;
        while digits < max_digits {
            match self.peek().and_then(|c| c.to_digit(16)) {
                Some(d) => {
                    value = value * 16 + d;
                    digits += 1;
                    self.bump();
                }
                None => break,
            }
        }
        if digits == 0 {
            return Err(self.error("expected hex digits in escape"));
        }
        char::from_u32(value).ok_or_else(|| self.error("escape is not a Unicode scalar value"))
    }
}

#[cfg(test)]
mod properties;

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(datum: &Sexp) {
        let text = datum.to_string();
        assert_eq!(&Sexp::parse(&text).unwrap(), datum, "text was {text}");
    }

    #[test]
    fn a_file_holds_many_data_and_comments_but_the_wire_takes_none() {
        let text = "; the catalogue\n(operation point ; a query\n  (since 1))\n\n(a;b\n c)\n;; end";
        assert_eq!(
            Sexp::parse_file(text).unwrap(),
            [
                Sexp::list([
                    Sexp::sym("operation"),
                    Sexp::sym("point"),
                    Sexp::list([Sexp::sym("since"), Sexp::Int(1)]),
                ]),
                Sexp::list([Sexp::sym("a"), Sexp::sym("c")]),
            ]
        );
        assert_eq!(Sexp::parse_file("  ; nothing\n").unwrap(), []);
        assert_eq!(
            Sexp::parse_file("(\"; not a comment\")").unwrap(),
            [Sexp::list([Sexp::str("; not a comment")])]
        );
        assert!(Sexp::parse_file("(a").is_err());
        assert!(Sexp::parse("(a) ; no").is_err());
        assert!(Sexp::parse("(a;b)").is_err());
    }

    #[test]
    fn parses_atoms() {
        assert_eq!(Sexp::parse("42").unwrap(), Sexp::Int(42));
        assert_eq!(Sexp::parse("-7").unwrap(), Sexp::Int(-7));
        assert_eq!(Sexp::parse("#t").unwrap(), Sexp::Bool(true));
        assert_eq!(Sexp::parse("#f").unwrap(), Sexp::Bool(false));
        assert_eq!(Sexp::parse("set-point").unwrap(), Sexp::sym("set-point"));
        assert_eq!(Sexp::parse("\"hi\"").unwrap(), Sexp::str("hi"));
        assert_eq!(Sexp::parse(" ( ) ").unwrap(), Sexp::nil());
    }

    #[test]
    fn parses_nested_lists() {
        let got = Sexp::parse("(ops (id 3) (list (insert 0 \"a b\")))").unwrap();
        let want = Sexp::list([
            Sexp::sym("ops"),
            Sexp::list([Sexp::sym("id"), Sexp::Int(3)]),
            Sexp::list([
                Sexp::sym("list"),
                Sexp::list([Sexp::sym("insert"), Sexp::Int(0), Sexp::str("a b")]),
            ]),
        ]);
        assert_eq!(got, want);
    }

    #[test]
    fn adjacent_tokens_need_no_whitespace_around_parens_and_strings() {
        let got = Sexp::parse("(a\"b\"(c)1)").unwrap();
        let want = Sexp::list([
            Sexp::sym("a"),
            Sexp::str("b"),
            Sexp::list([Sexp::sym("c")]),
            Sexp::Int(1),
        ]);
        assert_eq!(got, want);
    }

    #[test]
    fn accepts_racket_write_escapes() {
        let got =
            Sexp::parse(r#""a\\b\"c\n\t\r\a\b\v\f\e\u3bb\u03BBx\U0001F600\U1F600!""#).unwrap();
        assert_eq!(
            got,
            Sexp::str("a\\b\"c\n\t\r\u{7}\u{8}\u{b}\u{c}\u{1b}λλx😀😀!")
        );
    }

    #[test]
    fn writer_escapes_control_characters_with_eight_digits() {
        assert_eq!(
            Sexp::str("a\u{1}b\u{7f}").to_string(),
            "\"a\\U00000001b\\U0000007F\""
        );
        assert_eq!(Sexp::str("q\"\\\n").to_string(), r#""q\"\\\n""#);
        // An escape followed by a hex digit must not swallow it.
        roundtrip(&Sexp::str("\u{1}1f"));
    }

    #[test]
    fn roundtrips_unicode_and_extremes() {
        roundtrip(&Sexp::str("λ → 😀 \u{0} \u{1f} tab\there"));
        roundtrip(&Sexp::Int(i64::MIN));
        roundtrip(&Sexp::Int(i64::MAX));
        roundtrip(&Sexp::list([
            Sexp::nil(),
            Sexp::Bool(false),
            Sexp::sym("x1-y"),
        ]));
    }

    #[test]
    fn rejects_malformed_input() {
        for bad in [
            "",
            "(",
            ")",
            "(a",
            "\"abc",
            "\"\\q\"",
            "#x",
            "#true",
            "1 2",
            "Foo",
            "1a",
            "a_b",
            "9223372036854775808",
            "\"\\uD800\"",
            "'a",
            "(a . b)",
            "1.5",
        ] {
            assert!(Sexp::parse(bad).is_err(), "should reject {bad:?}");
        }
    }

    // spec: engine/faces-themes#R73, lisp/runtime#R68
    #[test]
    fn rejects_excessive_nesting() {
        let deep = "(".repeat(MAX_DEPTH + 2) + &")".repeat(MAX_DEPTH + 2);
        assert!(Sexp::parse(&deep).is_err());
    }

    #[test]
    fn error_reports_offset() {
        let err = Sexp::parse("(a Bad)").unwrap_err();
        assert_eq!(err.offset, 3);
    }
}
