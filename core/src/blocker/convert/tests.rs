//! Tests of the converter. Every filter here was written for these tests; no line of a
//! published filter list is in this repository.
//!
//! Three tools check what the converter writes:
//!
//! - [`Regex`] parses a `url-filter` by the grammar WebKit accepts (the checks of
//!   `URLFilterParser.cpp`) and refuses everything else, and matches it the way WebKit does:
//!   anywhere in the URL unless anchored, ignoring case unless told otherwise.
//! - [`abp_matches`] says whether an Adblock Plus pattern matches a URL, straight from the
//!   syntax's definition and without regular expressions.
//! - [`Json`] reads the lists back.

use std::collections::BTreeSet;

use proptest::prelude::*;

use super::*;

// ----- WebKit's url-filter grammar -----------------------------------------------------------

#[derive(Debug, Clone)]
enum Node {
    Char(u8),
    Any,
    Class { negated: bool, set: Vec<u8> },
    Group(Vec<Term>),
    End,
}

#[derive(Debug, Clone)]
struct Term {
    node: Node,
    /// May be left out.
    optional: bool,
    /// May repeat.
    many: bool,
}

#[derive(Debug, Clone)]
struct Regex {
    anchored: bool,
    terms: Vec<Term>,
}

const ESCAPABLE: &[u8] = b"\\.+?$*^{}()[]|/-";

struct Parser<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Parser<'_> {
    fn class(&mut self) -> Result<Node, String> {
        let negated = self.bytes.get(self.at) == Some(&b'^');
        if negated {
            self.at += 1;
        }
        let mut set = Vec::new();
        loop {
            let Some(&b) = self.bytes.get(self.at) else {
                return Err("a class is not closed".to_owned());
            };
            self.at += 1;
            let low = match b {
                b']' if set.is_empty() => return Err("an empty class".to_owned()),
                b']' => return Ok(Node::Class { negated, set }),
                b'[' => return Err("a class in a class".to_owned()),
                b'\\' => {
                    let Some(&escaped) = self.bytes.get(self.at) else {
                        return Err("a lone backslash".to_owned());
                    };
                    if !ESCAPABLE.contains(&escaped) {
                        return Err(format!("\\{} in a class", char::from(escaped)));
                    }
                    self.at += 1;
                    escaped
                }
                b => b,
            };
            // A range, unless the `-` is the last thing in the class.
            if self.bytes.get(self.at) == Some(&b'-') && self.bytes.get(self.at + 1) != Some(&b']')
            {
                let Some(&high) = self.bytes.get(self.at + 1) else {
                    return Err("a class is not closed".to_owned());
                };
                if high < low || high == b'\\' || high == b'[' {
                    return Err("a bad range".to_owned());
                }
                self.at += 2;
                set.extend(low..=high);
            } else {
                set.push(low);
            }
        }
    }

    /// The terms up to the end, or up to the `)` that closes a group.
    fn terms(&mut self, in_group: bool) -> Result<Vec<Term>, String> {
        let mut terms: Vec<Term> = Vec::new();
        // Whether the last term may still take a quantifier.
        let mut open = false;
        loop {
            let Some(&b) = self.bytes.get(self.at) else {
                if in_group {
                    return Err("a group is not closed".to_owned());
                }
                return Ok(terms);
            };
            self.at += 1;
            if matches!(
                terms.last(),
                Some(Term {
                    node: Node::End,
                    ..
                })
            ) {
                return Err("something after $ (MisplacedEndOfLine)".to_owned());
            }
            let node = match b {
                b')' if in_group && !terms.is_empty() => return Ok(terms),
                b')' => return Err("an empty or unopened group".to_owned()),
                b'?' | b'+' | b'*' => {
                    let Some(last) = terms.last_mut().filter(|_| open) else {
                        return Err(format!("nothing for {} to repeat", char::from(b)));
                    };
                    last.optional = b != b'+';
                    last.many = b != b'?';
                    open = false;
                    continue;
                }
                b'^' => return Err("^ that is not first (MisplacedStartOfLine)".to_owned()),
                b'|' => return Err("alternation (Disjunction)".to_owned()),
                b'{' | b'}' => return Err("a brace (InvalidQuantifier)".to_owned()),
                b'$' if in_group => return Err("$ in a group".to_owned()),
                b'$' => Node::End,
                b'.' => Node::Any,
                b'[' => self.class()?,
                b'(' => {
                    if self.bytes.get(self.at) == Some(&b'?') {
                        return Err("an assertion or a named group (Group)".to_owned());
                    }
                    Node::Group(self.terms(true)?)
                }
                b'\\' => {
                    let Some(&escaped) = self.bytes.get(self.at) else {
                        return Err("a lone backslash".to_owned());
                    };
                    if !ESCAPABLE.contains(&escaped) {
                        return Err(format!(
                            "\\{} (a class or a reference)",
                            char::from(escaped)
                        ));
                    }
                    self.at += 1;
                    Node::Char(escaped)
                }
                b => Node::Char(b),
            };
            open = !matches!(node, Node::End);
            terms.push(Term {
                node,
                optional: false,
                many: false,
            });
        }
    }
}

fn can_be_empty(terms: &[Term]) -> bool {
    terms.iter().all(|term| {
        term.optional
            || match &term.node {
                Node::Group(inner) => can_be_empty(inner),
                Node::End => true,
                _ => false,
            }
    })
}

impl Regex {
    /// Parse `source` as WebKit would, refusing what WebKit refuses.
    fn parse(source: &str) -> Result<Regex, String> {
        if source.is_empty() {
            return Err("empty (EmptyPattern)".to_owned());
        }
        if !source.bytes().all(|b| (b' '..0x7f).contains(&b)) {
            return Err("not printable ASCII (NonASCII)".to_owned());
        }
        let anchored = source.starts_with('^');
        let mut parser = Parser {
            bytes: source.as_bytes(),
            at: usize::from(anchored),
        };
        let terms = parser.terms(false)?;
        // WebKit takes such a pattern to match every URL. The converter writes that on
        // purpose in one way only.
        if source != ".*" && can_be_empty(&terms) {
            return Err("matches the empty string (MatchesEverything)".to_owned());
        }
        Ok(Regex { anchored, terms })
    }

    fn node_ends(node: &Node, text: &[u8], at: usize, exact: bool) -> BTreeSet<usize> {
        let same = |a: u8, b: u8| a == b || (!exact && a.eq_ignore_ascii_case(&b));
        let one = |hit: bool| {
            if hit {
                BTreeSet::from([at + 1])
            } else {
                BTreeSet::new()
            }
        };
        match node {
            Node::Char(c) => one(text.get(at).is_some_and(|b| same(*b, *c))),
            Node::Any => one(at < text.len()),
            Node::Class { negated, set } => one(text
                .get(at)
                .is_some_and(|b| set.iter().any(|c| same(*b, *c)) != *negated)),
            Node::Group(terms) => Regex::ends(terms, text, at, exact),
            Node::End => {
                if at == text.len() {
                    BTreeSet::from([at])
                } else {
                    BTreeSet::new()
                }
            }
        }
    }

    /// Where a match of `terms` that starts at `at` can end.
    fn ends(terms: &[Term], text: &[u8], at: usize, exact: bool) -> BTreeSet<usize> {
        let mut places = BTreeSet::from([at]);
        for term in terms {
            let mut next = BTreeSet::new();
            for place in &places {
                if term.optional {
                    next.insert(*place);
                }
                let mut frontier = Regex::node_ends(&term.node, text, *place, exact);
                while let Some(end) = frontier.pop_first() {
                    if next.insert(end) && term.many {
                        frontier.extend(Regex::node_ends(&term.node, text, end, exact));
                    }
                }
            }
            places = next;
        }
        places
    }

    fn matches(&self, text: &str, exact: bool) -> bool {
        let text = text.as_bytes();
        let starts = if self.anchored {
            0..1
        } else {
            0..text.len() + 1
        };
        starts
            .into_iter()
            .any(|start| !Regex::ends(&self.terms, text, start, exact).is_empty())
    }
}

/// Whether `filter` matches `url` in WebKit.
fn webkit_matches(filter: &str, url: &str) -> bool {
    Regex::parse(filter)
        .unwrap_or_else(|error| panic!("{filter:?} is outside WebKit's grammar: {error}"))
        .matches(url, false)
}

// spec: web/browser#R121, web/browser#R122
#[test]
fn the_grammar_check_refuses_what_webkit_refuses() {
    for good in [
        "ads",
        ".*",
        "^https?://",
        "^[^:]+://+([^:/]+\\.)?example\\.com[:/]",
        "a[^a-zA-Z0-9_.%-]b",
        "x([^a-zA-Z0-9_.%-].*)?$",
        "a\\.b\\?c\\$d\\{e\\}f\\(g\\)h\\[i\\]j\\|k\\\\",
        "a.+b*c?",
    ] {
        assert!(
            Regex::parse(good).is_ok(),
            "{good}: {:?}",
            Regex::parse(good)
        );
    }
    for bad in [
        "",
        "a|b",
        "a{2}",
        "a^b",
        "a$b",
        "(a$)",
        "\\d+",
        "\\bword",
        "(a)\\1",
        "(?:a)",
        "(?=a)",
        "a**",
        "*a",
        "a(",
        "a)",
        "()",
        "[]",
        "[a",
        "caf\u{e9}",
        "a?",
        "(a.*)?$",
        "a\tb",
    ] {
        assert!(Regex::parse(bad).is_err(), "{bad:?} should be refused");
    }
    assert!(webkit_matches("b.d", "abcde"));
    assert!(webkit_matches("B.D", "abcde"));
    assert!(!webkit_matches("^b", "abcde"));
    assert!(webkit_matches("e$", "abcde"));
    assert!(!webkit_matches("d$", "abcde"));
    assert!(webkit_matches("a(bc)+d", "abcbcd"));
    assert!(webkit_matches("x([^a-z].*)?$", "x"));
    assert!(webkit_matches("x([^a-z].*)?$", "x/yz"));
    assert!(!webkit_matches("x([^a-z].*)?$", "xy"));
}

// ----- Adblock Plus patterns, from their definition ------------------------------------------

fn is_separator(b: u8) -> bool {
    !(b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'%'))
}

/// Whether the Adblock Plus pattern `pattern` matches `url`.
fn abp_matches(pattern: &str, url: &str) -> bool {
    let url = url.as_bytes();
    let (host, start, rest) = if let Some(rest) = pattern.strip_prefix("||") {
        (true, false, rest)
    } else if let Some(rest) = pattern.strip_prefix('|') {
        (false, true, rest)
    } else {
        (false, false, pattern)
    };
    let (end, rest) = match rest.strip_suffix('|') {
        Some(rest) => (true, rest),
        None => (false, rest),
    };
    let mut places: BTreeSet<usize> = if host {
        // The start of the host, or of one of its parent domains.
        let scheme = url
            .windows(3)
            .position(|w| w == b"://")
            .map_or(0, |at| at + 3);
        let host_end = url[scheme..]
            .iter()
            .position(|b| matches!(b, b'/' | b':'))
            .map_or(url.len(), |at| scheme + at);
        std::iter::once(scheme)
            .chain(
                (scheme..host_end)
                    .filter(|at| url[*at] == b'.')
                    .map(|at| at + 1),
            )
            .collect()
    } else if start {
        BTreeSet::from([0])
    } else {
        (0..=url.len()).collect()
    };
    for b in rest.bytes() {
        let mut next = BTreeSet::new();
        for place in places {
            match b {
                b'*' => next.extend(place..=url.len()),
                b'^' => {
                    if place == url.len() {
                        next.insert(place);
                    } else if is_separator(url[place]) {
                        next.insert(place + 1);
                    }
                }
                b => {
                    if url.get(place).is_some_and(|c| c.eq_ignore_ascii_case(&b)) {
                        next.insert(place + 1);
                    }
                }
            }
        }
        places = next;
    }
    if end {
        places.contains(&url.len())
    } else {
        !places.is_empty()
    }
}

fn filter_of(pattern: &str) -> String {
    url_filter(pattern)
        .unwrap_or_else(|reason| panic!("{pattern}: {reason}"))
        .regex
}

// spec: web/browser#R121, web/browser#R122
#[test]
fn patterns_become_url_filters() {
    let host = "^[^:]+://+([^:/]+\\.)?";
    let sep = "[^a-zA-Z0-9_.%-]";
    for (pattern, expected) in [
        (
            "||ads.example.com^",
            format!("{host}ads\\.example\\.com[:/]"),
        ),
        ("||example.com", format!("{host}example\\.com")),
        (
            "||example.com/banner/",
            format!("{host}example\\.com/banner/"),
        ),
        (
            "||example.com^banner",
            format!("{host}example\\.com{sep}banner"),
        ),
        (
            "||example.com/track^",
            format!("{host}example\\.com/track({sep}.*)?$"),
        ),
        (
            "|https://example.com/",
            "^https://example\\.com/".to_owned(),
        ),
        ("/banner/*/img", "/banner/.*/img".to_owned()),
        ("-ad-300x250.", "-ad-300x250\\.".to_owned()),
        ("&adslot=", "&adslot=".to_owned()),
        ("/ad.js?v=", "/ad\\.js\\?v=".to_owned()),
        (".swf|", "\\.swf$".to_owned()),
        ("|http://a.test/x|", "^http://a\\.test/x$".to_owned()),
        ("*/ads/*", "/ads/".to_owned()),
        ("/a**b", "/a.*b".to_owned()),
        ("ad^", format!("ad({sep}.*)?$")),
        ("^ad^", format!("{sep}ad({sep}.*)?$")),
        ("ad^|", format!("ad{sep}?$")),
        ("|*ad", "ad".to_owned()),
        (
            "||*.example.com^",
            format!("^[^:]+://+.*\\.example\\.com({sep}.*)?$"),
        ),
        (
            "a(b)[c]{d}+e$f|g",
            "a\\(b\\)\\[c\\]\\{d\\}\\+e\\$f\\|g".to_owned(),
        ),
    ] {
        assert_eq!(filter_of(pattern), expected, "{pattern}");
        assert!(Regex::parse(&expected).is_ok(), "{pattern}");
    }
    let all = url_filter("*").unwrap();
    assert!(all.everything);
    assert_eq!(all.regex, ".*");
    assert!(url_filter("").unwrap().everything);
    assert_eq!(
        url_filter("||Ads.Example.com^").unwrap().host.as_deref(),
        Some("ads.example.com")
    );
    assert_eq!(url_filter("||example.com/x^").unwrap().host, None);
    assert_eq!(url_filter("||example.com").unwrap().host, None);
    for (bad, reason) in [
        ("^", "malformed filter"),
        ("^*^", "malformed filter"),
        ("|", "malformed filter"),
        ("||", "malformed filter"),
        ("||*", "malformed filter"),
        ("a b", "malformed filter"),
        ("/caf\u{e9}/x", "pattern is not ASCII"),
        ("||example.com/caf\u{e9}", "pattern is not ASCII"),
    ] {
        assert_eq!(url_filter(bad).unwrap_err(), reason, "{bad:?}");
    }
    // A host that is not ASCII is written as punycode.
    assert_eq!(
        filter_of("||b\u{fc}cher.example^"),
        format!("{host}xn--bcher-kva\\.example[:/]")
    );
}

// spec: web/browser#R121, web/browser#R122
#[test]
fn url_filters_match_what_the_patterns_match() {
    for (pattern, url, expected) in [
        ("||example.com^", "https://example.com/", true),
        ("||example.com^", "https://ads.cdn.example.com/x.js", true),
        ("||example.com^", "http://example.com:8080/x", true),
        ("||example.com^", "https://notexample.com/", false),
        ("||example.com^", "https://example.com.evil.test/", false),
        (
            "||example.com^",
            "https://other.test/?u=https://example.com/",
            false,
        ),
        ("||example.com", "https://example.community/", true),
        (
            "||example.com/ads",
            "https://www.example.com/ads/1.gif",
            true,
        ),
        (
            "||example.com/ads",
            "https://www.example.com/news/ads",
            false,
        ),
        ("|https://a.test", "https://a.test/x", true),
        ("|https://a.test", "http://b.test/?https://a.test", false),
        ("/ads/*.gif|", "https://a.test/ads/x/1.gif", true),
        ("/ads/*.gif|", "https://a.test/ads/x/1.gif?v=2", false),
        ("^ad_slot=", "https://a.test/p?ad_slot=3", true),
        ("^ad_slot=", "https://a.test/p?bad_slot=3", false),
        ("/track^", "https://a.test/track", true),
        ("/track^", "https://a.test/track?x", true),
        ("/track^", "https://a.test/tracker", false),
        ("/AD.JS", "https://a.test/ad.js", true),
        // Two separators before a wildcard: a separator and then a letter is not two
        // (the property test's `com^^*^` and `ad^^*^`).
        ("com^^*^", "http://ads//com?ads", false),
        ("com^^*^", "http://ads/com", true),
        ("com^^*^", "http://ads/com?", true),
        ("com^^*^", "http://ads/com?&x", true),
        ("ad^^*^", "http://cdn/ad/x", false),
        ("ad^^*^", "http://cdn/ad//x", true),
    ] {
        assert_eq!(abp_matches(pattern, url), expected, "{pattern} on {url}");
        assert_eq!(
            webkit_matches(&filter_of(pattern), url),
            expected,
            "{pattern} as {} on {url}",
            filter_of(pattern)
        );
    }
}

static PIECES: [&str; 24] = [
    "ads", "ad", "example", "com", "cdn", "track", "a", "b-c", "x_y", "img", "1", "%20", ".", "/",
    "?", "=", "&", "-", ":", "*", "^", "^", "*", ".",
];

fn pick(items: &[&'static str]) -> impl Strategy<Value = &'static str> {
    prop::sample::select(items.to_vec())
}

fn pattern_strategy() -> impl Strategy<Value = String> {
    let piece = prop_oneof![
        8 => pick(&PIECES).prop_map(str::to_owned),
        1 => pick(&["(", ")", "[", "]", "{", "}", "+", "$", "\\", "|", "~", ","])
            .prop_map(str::to_owned),
    ];
    (
        pick(&["", "", "|", "||", "||"]),
        prop::collection::vec(piece, 1..6),
        pick(&["", "", "", "|"]),
    )
        .prop_map(|(start, pieces, end)| format!("{start}{}{end}", pieces.concat()))
}

fn url_strategy() -> impl Strategy<Value = String> {
    let word = || pick(&PIECES[..12]);
    (
        pick(&["http", "https", "wss"]),
        prop::collection::vec(word(), 1..4),
        pick(&["", "", ":8080"]),
        prop::collection::vec((pick(&["/", "/", "-", ".", "_"]), word()), 0..5),
        prop::collection::vec((pick(&["?", "&", "="]), word()), 0..3),
    )
        .prop_map(|(scheme, host, port, path, query)| {
            let mut url = format!("{scheme}://{}{port}/", host.join("."));
            for (separator, word) in path.iter().chain(&query) {
                url.push_str(separator);
                url.push_str(word);
            }
            url
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(3000))]

    /// Whatever the pattern, what is written is inside WebKit's grammar, and it matches a
    /// URL only if the pattern does. It matches every URL the pattern matches too, unless
    /// the pattern ends in two separators (the first of which must then be a character).
    #[test]
    fn a_url_filter_is_in_the_grammar_and_matches_as_the_pattern_does(
        pattern in pattern_strategy(),
        urls in prop::collection::vec(url_strategy(), 1..8),
    ) {
        let Ok(filter) = url_filter(&pattern) else {
            return Ok(());
        };
        let regex = Regex::parse(&filter.regex);
        prop_assert!(regex.is_ok(), "{} became {}: {:?}", pattern, filter.regex, regex);
        let regex = regex.unwrap();
        for url in &urls {
            let ours = regex.matches(url, false);
            let theirs = abp_matches(&pattern, url);
            prop_assert!(!ours || theirs, "{} as {} blocks {}", pattern, filter.regex, url);
            if !pattern.contains("^^") && !pattern.contains("^*^") {
                prop_assert_eq!(ours, theirs, "{} as {} on {}", pattern, filter.regex, url);
            }
        }
    }

    /// Arbitrary lines never make a list WebKit would refuse.
    #[test]
    fn any_text_converts_to_lists_webkit_takes(
        lines in prop::collection::vec(line_strategy(), 0..40),
        limit in 8usize..40,
    ) {
        let text = lines.join("\n");
        let conversion = convert(&[FilterSource { name: "random", text: &text }], limit);
        for list in &conversion.lists {
            let problems = check_list(list, limit);
            prop_assert!(problems.is_empty(), "{:?}\nfrom\n{}\nin\n{}", problems, text, list.json);
        }
    }
}

fn line_strategy() -> impl Strategy<Value = String> {
    let option = pick(&[
        "script",
        "~script",
        "image",
        "third-party",
        "~third-party",
        "domain=a.test",
        "domain=a.test|~b.a.test",
        "domain=~a.test",
        "domain=B\u{fc}cher.example|a.*",
        "match-case",
        "important",
        "document",
        "elemhide",
        "generichide",
        "popup",
        "subdocument",
        "xmlhttprequest",
        "object",
        "all",
        "badfilter",
        "redirect=noop.js",
        "csp=script-src 'none'",
        "frobnicate",
        "",
    ]);
    let selector = pick(&[
        ".ad",
        "#banner",
        "div[class^=\"ad-\"]",
        "a[href*=\"track\"] > img",
        ".x:not(.y)",
        ".x:has-text(Ad)",
        ".x:unknown-thing(1)",
        "div[",
        "+js(nowoif)",
        "^script",
        ".a, .b",
        ".ad\u{e9}",
        "body > div { display: none }",
        "",
    ]);
    let domains = pick(&[
        "",
        "",
        "a.test",
        "a.test,b.test",
        "~a.test",
        "a.test,~x.a.test",
        "a.*",
        "A.Test",
    ]);
    prop_oneof![
        4 => (
            pick(&["", "", "@@"]),
            pattern_strategy(),
            prop::collection::vec(option, 0..4),
        )
            .prop_map(|(at, pattern, options)| {
                if options.is_empty() {
                    format!("{at}{pattern}")
                } else {
                    format!("{at}{pattern}${}", options.join(","))
                }
            }),
        3 => (
            domains,
            pick(&["##", "##", "#@#", "#?#", "#$#"]),
            selector,
        )
            .prop_map(|(domains, marker, selector)| format!("{domains}{marker}{selector}")),
        1 => "[ -~\u{e9}\"\\\\]{0,30}",
        1 => Just("! a comment".to_owned()),
    ]
}

// ----- reading the lists back ----------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Json {
    Bool(bool),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

struct JsonParser<'a> {
    text: &'a str,
    at: usize,
}

impl JsonParser<'_> {
    fn space(&mut self) {
        while self.text[self.at..].starts_with([' ', '\n']) {
            self.at += 1;
        }
    }

    fn eat(&mut self, token: &str) -> Result<(), String> {
        self.space();
        if self.text[self.at..].starts_with(token) {
            self.at += token.len();
            Ok(())
        } else {
            Err(format!("expected {token} at {}", self.at))
        }
    }

    fn peek(&mut self) -> Option<char> {
        self.space();
        self.text[self.at..].chars().next()
    }

    fn string(&mut self) -> Result<String, String> {
        self.eat("\"")?;
        let mut out = String::new();
        let mut chars = self.text[self.at..].char_indices();
        while let Some((offset, c)) = chars.next() {
            match c {
                '"' => {
                    self.at += offset + 1;
                    return Ok(out);
                }
                '\\' => match chars.next().map(|(_, c)| c) {
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some('u') => {
                        let hex: String = chars.by_ref().take(4).map(|(_, c)| c).collect();
                        let code = u32::from_str_radix(&hex, 16).map_err(|e| e.to_string())?;
                        out.push(char::from_u32(code).ok_or("a bad escape")?);
                    }
                    other => return Err(format!("escape {other:?}")),
                },
                c if (c as u32) < 0x20 => return Err("a control character in a string".to_owned()),
                c => out.push(c),
            }
        }
        Err("a string is not closed".to_owned())
    }

    fn value(&mut self) -> Result<Json, String> {
        match self.peek() {
            Some('"') => self.string().map(Json::Str),
            Some('t') => self.eat("true").map(|()| Json::Bool(true)),
            Some('[') => {
                self.eat("[")?;
                let mut items = Vec::new();
                if self.peek() == Some(']') {
                    self.eat("]")?;
                    return Ok(Json::Arr(items));
                }
                loop {
                    items.push(self.value()?);
                    if self.peek() == Some(',') {
                        self.eat(",")?;
                    } else {
                        self.eat("]")?;
                        return Ok(Json::Arr(items));
                    }
                }
            }
            Some('{') => {
                self.eat("{")?;
                let mut fields = Vec::new();
                loop {
                    let name = self.string()?;
                    self.eat(":")?;
                    fields.push((name, self.value()?));
                    if self.peek() == Some(',') {
                        self.eat(",")?;
                    } else {
                        self.eat("}")?;
                        return Ok(Json::Obj(fields));
                    }
                }
            }
            other => Err(format!("{other:?} at {}", self.at)),
        }
    }
}

impl Json {
    fn parse(text: &str) -> Result<Json, String> {
        let mut parser = JsonParser { text, at: 0 };
        let value = parser.value()?;
        parser.space();
        if parser.at == text.len() {
            Ok(value)
        } else {
            Err("text after the value".to_owned())
        }
    }

    fn get(&self, name: &str) -> Option<&Json> {
        match self {
            Json::Obj(fields) => fields.iter().find(|(n, _)| n == name).map(|(_, v)| v),
            _ => None,
        }
    }

    fn str(&self) -> Option<&str> {
        match self {
            Json::Str(text) => Some(text),
            _ => None,
        }
    }

    fn strs(&self) -> Vec<&str> {
        match self {
            Json::Arr(items) => items.iter().filter_map(Json::str).collect(),
            _ => Vec::new(),
        }
    }
}

/// A rule read back from a list.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Read {
    filter: String,
    case_sensitive: bool,
    types: Vec<String>,
    load: Vec<String>,
    if_domain: Vec<String>,
    unless_domain: Vec<String>,
    if_top_url: Vec<String>,
    action: String,
    selector: Option<String>,
}

fn read(list: &RuleList) -> Vec<Read> {
    let parsed = Json::parse(&list.json).unwrap_or_else(|e| panic!("{e}\n{}", list.json));
    let Json::Arr(rules) = parsed else {
        panic!("a list is an array");
    };
    rules
        .iter()
        .map(|rule| {
            let trigger = rule.get("trigger").expect("a trigger");
            let action = rule.get("action").expect("an action");
            let strs = |name: &str| -> Vec<String> {
                trigger
                    .get(name)
                    .map(|v| v.strs().into_iter().map(str::to_owned).collect())
                    .unwrap_or_default()
            };
            Read {
                filter: trigger
                    .get("url-filter")
                    .and_then(Json::str)
                    .unwrap()
                    .to_owned(),
                case_sensitive: trigger.get("url-filter-is-case-sensitive")
                    == Some(&Json::Bool(true)),
                types: strs("resource-type"),
                load: strs("load-type"),
                if_domain: strs("if-domain"),
                unless_domain: strs("unless-domain"),
                if_top_url: strs("if-top-url"),
                action: action.get("type").and_then(Json::str).unwrap().to_owned(),
                selector: action
                    .get("selector")
                    .and_then(Json::str)
                    .map(str::to_owned),
            }
        })
        .collect()
}

/// Everything about `list` that WebKit would refuse, or that the converter promises.
fn check_list(list: &RuleList, limit: usize) -> Vec<String> {
    let mut problems = Vec::new();
    let parsed = match Json::parse(&list.json) {
        Ok(Json::Arr(rules)) => rules,
        other => return vec![format!("not a JSON array: {other:?}")],
    };
    if parsed.len() != list.rules || parsed.is_empty() {
        problems.push(format!("{} rules, {} counted", parsed.len(), list.rules));
    }
    if parsed.len() > limit.min(WEBKIT_MAX_RULES) {
        problems.push(format!(
            "{} rules is over the limit of {limit}",
            parsed.len()
        ));
    }
    if !list.id.starts_with(RULE_LIST_PREFIX)
        || !list
            .id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        problems.push(format!("the id {}", list.id));
    }
    for rule in &parsed {
        let Json::Obj(fields) = rule else {
            problems.push("a rule is not an object".to_owned());
            continue;
        };
        let (Some(Json::Obj(trigger)), Some(Json::Obj(action))) =
            (rule.get("trigger"), rule.get("action"))
        else {
            problems.push("a rule needs a trigger and an action".to_owned());
            continue;
        };
        if fields.len() != 2 {
            problems.push("a rule has a trigger and an action only".to_owned());
        }
        let mut conditions = 0;
        let mut has_filter = false;
        for (name, value) in trigger {
            match name.as_str() {
                "url-filter" => {
                    has_filter = true;
                    let filter = value.str().unwrap_or("");
                    if let Err(error) = Regex::parse(filter) {
                        problems.push(format!("url-filter {filter:?}: {error}"));
                    }
                }
                "url-filter-is-case-sensitive" => {
                    if *value != Json::Bool(true) {
                        problems.push("case sensitivity is written only when on".to_owned());
                    }
                }
                "resource-type" => {
                    let types = value.strs();
                    if types.is_empty() || types.iter().any(|t| !TYPE_NAMES.contains(t)) {
                        problems.push(format!("resource-type {types:?}"));
                    }
                }
                "load-type" => {
                    let load = value.strs();
                    if load != ["third-party"] && load != ["first-party"] {
                        problems.push(format!("load-type {load:?}"));
                    }
                }
                "if-domain" | "unless-domain" => {
                    conditions += 1;
                    let domains = value.strs();
                    if domains.is_empty() {
                        problems.push(format!("{name} is empty"));
                    }
                    for domain in domains {
                        let name_ok = domain.strip_prefix('*').is_some_and(|d| {
                            !d.is_empty()
                                && d.bytes().all(|b| {
                                    b.is_ascii_lowercase()
                                        || b.is_ascii_digit()
                                        || matches!(b, b'.' | b'-' | b'_')
                                })
                        });
                        if !name_ok {
                            problems.push(format!("domain {domain:?}"));
                        }
                    }
                }
                "if-top-url" => {
                    conditions += 1;
                    let filters = value.strs();
                    if filters.len() != 1 {
                        problems.push("if-top-url has one filter".to_owned());
                    }
                    for filter in filters {
                        if filter == ".*" || Regex::parse(filter).is_err() {
                            problems.push(format!("if-top-url {filter:?}"));
                        }
                    }
                }
                other => problems.push(format!("trigger field {other}")),
            }
        }
        if !has_filter {
            problems.push("no url-filter".to_owned());
        }
        if conditions > 1 {
            problems.push("more than one condition (JSONMultipleConditions)".to_owned());
        }
        let kind = action
            .iter()
            .find(|(n, _)| n == "type")
            .and_then(|(_, v)| v.str())
            .unwrap_or("");
        let selector = action
            .iter()
            .find(|(n, _)| n == "selector")
            .and_then(|(_, v)| v.str());
        match (kind, selector) {
            ("block" | "ignore-previous-rules", None) => {}
            ("css-display-none", Some(selector)) if !selector.is_empty() => {}
            other => problems.push(format!("action {other:?}")),
        }
    }
    problems
}

fn one(text: &str) -> Conversion {
    convert(
        &[FilterSource { name: "test", text }],
        DEFAULT_RULES_PER_LIST,
    )
}

/// The rules of the only list `text` makes.
fn rules(text: &str) -> Vec<Read> {
    let conversion = one(text);
    assert_eq!(conversion.lists.len(), 1, "{:?}", conversion.lists);
    assert_eq!(
        check_list(&conversion.lists[0], WEBKIT_MAX_RULES),
        Vec::<String>::new()
    );
    read(&conversion.lists[0])
}

fn skipped(text: &str) -> Vec<(&'static str, usize)> {
    one(text).sources.remove(0).skipped
}

const NONE: &[String] = &[];

const DEFAULT_TYPE_NAMES: [&str; 12] = [
    "child-document",
    "image",
    "style-sheet",
    "script",
    "font",
    "websocket",
    "fetch",
    "other",
    "svg-document",
    "media",
    "ping",
    "csp-report",
];

// ----- blocking filters ----------------------------------------------------------------------

// spec: web/browser#R121, web/browser#R122
#[test]
fn a_plain_filter_blocks_everything_but_the_page_itself() {
    let rules = rules("||ads.example.com^");
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].action, "block");
    assert_eq!(
        rules[0].filter,
        "^[^:]+://+([^:/]+\\.)?ads\\.example\\.com[:/]"
    );
    assert_eq!(rules[0].types, DEFAULT_TYPE_NAMES);
    assert!(rules[0].load.is_empty() && rules[0].if_domain.is_empty());
    assert!(!rules[0].case_sensitive);
}

// spec: web/browser#R121, web/browser#R122
#[test]
fn options_become_trigger_fields() {
    for (options, types, load) in [
        ("script", vec!["script"], vec![]),
        ("image", vec!["image", "svg-document"], vec![]),
        ("stylesheet", vec!["style-sheet"], vec![]),
        ("css", vec!["style-sheet"], vec![]),
        ("xmlhttprequest", vec!["fetch"], vec![]),
        ("xhr", vec!["fetch"], vec![]),
        ("subdocument", vec!["child-document"], vec![]),
        ("frame", vec!["child-document"], vec![]),
        ("font", vec!["font"], vec![]),
        ("media", vec!["media"], vec![]),
        ("websocket", vec!["websocket"], vec![]),
        ("popup", vec!["popup"], vec![]),
        ("document", vec!["top-document"], vec![]),
        ("doc", vec!["top-document"], vec![]),
        ("ping", vec!["ping"], vec![]),
        ("other", vec!["other", "csp-report"], vec![]),
        (
            "script,image",
            vec!["image", "script", "svg-document"],
            vec![],
        ),
        ("script,object", vec!["script"], vec![]),
        (
            "third-party",
            DEFAULT_TYPE_NAMES.to_vec(),
            vec!["third-party"],
        ),
        ("3p", DEFAULT_TYPE_NAMES.to_vec(), vec!["third-party"]),
        (
            "~third-party",
            DEFAULT_TYPE_NAMES.to_vec(),
            vec!["first-party"],
        ),
        ("1p", DEFAULT_TYPE_NAMES.to_vec(), vec!["first-party"]),
        (
            "~first-party",
            DEFAULT_TYPE_NAMES.to_vec(),
            vec!["third-party"],
        ),
        ("script,third-party", vec!["script"], vec!["third-party"]),
        ("_,script,__", vec!["script"], vec![]),
        ("SCRIPT", vec!["script"], vec![]),
    ] {
        let rules = rules(&format!("/x/y.js${options}"));
        assert_eq!(rules.len(), 1, "{options}");
        assert_eq!(rules[0].types, types, "{options}");
        assert_eq!(rules[0].load, load, "{options}");
        assert_eq!(rules[0].action, "block");
    }
    // Negated types are taken out of the default set.
    let negated = rules("/x$~script,~image");
    assert!(!negated[0]
        .types
        .iter()
        .any(|t| t == "script" || t == "image"));
    assert!(!negated[0].types.iter().any(|t| t == "svg-document"));
    assert!(negated[0].types.iter().any(|t| t == "font"));
    assert!(!negated[0].types.iter().any(|t| t == "top-document"));
    // `$all`: every type, the page included.
    assert!(rules("||bad.example^$all")[0].types.is_empty());
    assert!(rules("/x$match-case")[0].case_sensitive);
}

// spec: web/browser#R121, web/browser#R122
#[test]
fn domains_become_conditions() {
    let on = rules("/x$domain=b.example|A.example");
    assert_eq!(on[0].if_domain, ["*a.example", "*b.example"]);
    assert!(on[0].unless_domain.is_empty());
    let off = rules("/x$domain=~a.example|~b.example");
    assert_eq!(off[0].unless_domain, ["*a.example", "*b.example"]);
    assert!(off[0].if_domain.is_empty());
    // An excluded domain outside the included ones says nothing.
    let both = rules("/x$domain=a.example|~b.example");
    assert_eq!(both[0].if_domain, ["*a.example"]);
    assert!(both[0].unless_domain.is_empty());
    // The same domain on both sides cancels; a filter left with no domain applies nowhere.
    let conversion = one("/x$domain=a.example|~a.example");
    assert!(conversion.lists.is_empty());
    assert_eq!(conversion.sources[0].network, 1);
    assert_eq!(
        rules("/x$domain=a.example|b.example|~a.example")[0].if_domain,
        ["*b.example"]
    );
    // A subdomain cut out of an included domain cannot be said.
    assert_eq!(
        skipped("/x$domain=a.example|~sub.a.example"),
        [("applies on a domain but not on its subdomain", 1)]
    );
    // Punycode, `from=` as uBlock Origin writes it.
    assert_eq!(
        rules("/x$from=B\u{fc}cher.example")[0].if_domain,
        ["*xn--bcher-kva.example"]
    );
    assert_eq!(skipped("/x$domain=a.*"), [("domain with a wildcard", 1)]);
    assert_eq!(
        skipped("||x.example^$domain=/a\\.example/|b.example"),
        [("domain given as a regular expression", 1)]
    );
    assert_eq!(skipped("/x$domain=exa mple"), [("malformed domain", 1)]);
    assert_eq!(skipped("/x$domain=a..b|bad!"), [("malformed domain", 1)]);
}

#[test]
fn filters_that_differ_only_in_their_domains_become_one_rule() {
    let rules = rules(
        "/x.js$script,domain=a.example\n\
         /x.js$script,domain=b.example|a.example\n\
         /x.js$script,domain=c.example\n\
         /x.js$image,domain=c.example\n\
         /y.js\n\
         /y.js\n",
    );
    assert_eq!(rules.len(), 3);
    assert_eq!(
        rules[0].if_domain,
        ["*a.example", "*b.example", "*c.example"]
    );
    assert_eq!(rules[0].types, ["script"]);
    assert_eq!(rules[1].if_domain, ["*c.example"]);
    assert_eq!(rules[2].filter, "/y\\.js");
    // Excluded domains are not merged: the two filters together block everywhere.
    assert_eq!(
        read(&one("/x$domain=~a.example\n/x$domain=~b.example\n").lists[0]).len(),
        2
    );
}

// spec: web/browser#R121, web/browser#R122
#[test]
fn what_cannot_be_converted_is_skipped_and_counted() {
    let conversion = one("! comment\n\
         [Adblock Plus 2.0]\n\
         \n\
         ||ok.example^\n\
         /banner[0-9]+/\n\
         /ads/\n\
         ||a.example^$redirect=noop.js\n\
         ||a.example^$redirect-rule=noop.js\n\
         ||a.example^$removeparam=utm\n\
         ||a.example^$csp=script-src 'none'\n\
         ||a.example^$denyallow=b.example\n\
         ||a.example^$inline-script\n\
         ||a.example^$object\n\
         ||a.example^$frobnicate\n\
         ||a.example^$~important\n\
         ||a.example^$genericblock\n\
         @@||a.example^$all\n\
         ||a.example^$elemhide\n\
         a b c\n\
         0.0.0.0 ads.example\n");
    let stats = &conversion.sources[0];
    assert_eq!(stats.name, "test");
    assert_eq!(stats.filters, 17);
    assert_eq!(stats.network, 1);
    assert_eq!(stats.converted(), 1);
    assert_eq!(stats.skipped_total(), 16);
    let count = |reason: &str| {
        stats
            .skipped
            .iter()
            .find(|(r, _)| *r == reason)
            .map_or(0, |(_, count)| *count)
    };
    assert_eq!(count("regular expression"), 2);
    assert_eq!(count("option redirect"), 2);
    assert_eq!(count("option removeparam"), 1);
    assert_eq!(count("option csp, permissions or header"), 1);
    assert_eq!(count("option denyallow or to"), 1);
    assert_eq!(count("option inline-script or inline-font"), 1);
    assert_eq!(count("type without a counterpart"), 1);
    assert_eq!(count("unknown option"), 2);
    assert_eq!(count("option genericblock or specifichide"), 1);
    assert_eq!(
        count("page exception with a condition WebKit cannot state"),
        1
    );
    assert_eq!(count("elemhide or generichide on a blocking filter"), 1);
    assert_eq!(count("malformed filter"), 2);
    // Most frequent first.
    assert!(stats.skipped.windows(2).all(|pair| pair[0].1 >= pair[1].1));
    assert_eq!(conversion.rules(), 1);
}

// spec: web/browser#R121, web/browser#R122
#[test]
fn a_dollar_in_a_pattern_is_not_taken_for_options() {
    assert_eq!(rules("/pay$/x")[0].filter, "/pay\\$/x");
    assert_eq!(rules("/x?a=$1")[0].filter, "/x\\?a=\\$1");
    assert_eq!(skipped("/price\\$/"), [("regular expression", 1)]);
    assert_eq!(skipped("/a$/$script"), [("regular expression", 1)]);
}

// spec: web/browser#R121, web/browser#R122
#[test]
fn badfilter_disables_the_filter_it_repeats() {
    let conversion = convert(
        &[
            FilterSource {
                name: "one",
                text: "||a.example^$script,third-party\n||b.example^\n||c.example^$image\n",
            },
            FilterSource {
                name: "two",
                text: "||a.example^$third-party,script,badfilter\n||b.example^$badfilter\n\
                       ||c.example^$script,badfilter\n",
            },
        ],
        DEFAULT_RULES_PER_LIST,
    );
    let rules = read(&conversion.lists[0]);
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].filter, "^[^:]+://+([^:/]+\\.)?c\\.example[:/]");
    assert_eq!(conversion.sources[0].skipped, [("badfilter", 2)]);
    assert_eq!(conversion.sources[1].skipped, [("badfilter", 3)]);
}

// ----- exceptions and order ------------------------------------------------------------------

// spec: web/browser#R123
#[test]
fn exceptions_come_after_what_they_exempt() {
    let rules = rules(
        "@@||cdn.example^$script\n\
         ||ads.example^$important\n\
         @@||page.example^$document\n\
         ||cdn.example^\n\
         @@/allowed/*\n\
         ||ads.example^\n",
    );
    let actions: Vec<(&str, &str)> = rules
        .iter()
        .map(|rule| (rule.action.as_str(), rule.filter.as_str()))
        .collect();
    let host = "^[^:]+://+([^:/]+\\.)?";
    assert_eq!(
        actions,
        [
            ("block", &*format!("{host}cdn\\.example[:/]")),
            ("block", &*format!("{host}ads\\.example[:/]")),
            (
                "ignore-previous-rules",
                &*format!("{host}cdn\\.example[:/]")
            ),
            ("ignore-previous-rules", "/allowed/"),
            // `$important` is not exempted: it comes after the exceptions.
            ("block", &*format!("{host}ads\\.example[:/]")),
            // A page exception cancels everything on that site.
            ("ignore-previous-rules", ".*"),
        ]
    );
    assert_eq!(rules[2].types, ["script"]);
    // An exception without a type never matches the page itself, so it cannot cancel
    // the hiding rules of a page.
    assert_eq!(rules[3].types, DEFAULT_TYPE_NAMES);
    assert_eq!(rules[5].if_domain, ["*page.example"]);
    assert!(rules[5].types.is_empty());
}

// spec: web/browser#R123
#[test]
fn page_exceptions_name_the_page_by_domain_or_address() {
    let by_address = rules("||x.example^\n@@||a.example/app/$document");
    assert_eq!(by_address[1].filter, ".*");
    assert_eq!(
        by_address[1].if_top_url,
        ["^[^:]+://+([^:/]+\\.)?a\\.example/app/"]
    );
    let by_option = rules("||x.example^\n@@*$document,domain=a.example|b.example");
    assert_eq!(by_option[1].if_domain, ["*a.example", "*b.example"]);
    let empty_pattern = rules("||x.example^\n@@$document,domain=a.example");
    assert_eq!(empty_pattern[1].if_domain, ["*a.example"]);
    for (filter, reason) in [
        ("@@*$document", "page exception for every page"),
        (
            "@@$document,domain=~a.example",
            "page exception for every page",
        ),
        (
            "@@||a.example^$document,domain=b.example",
            "page exception with a condition WebKit cannot state",
        ),
        (
            "@@||a.example^$document,third-party",
            "page exception with a condition WebKit cannot state",
        ),
    ] {
        let skipped = skipped(filter);
        if filter.contains('~') {
            // "Everywhere but on a.example" is an unless-domain condition.
            assert!(skipped.is_empty(), "{filter}");
        } else {
            assert_eq!(skipped, [(reason, 1)], "{filter}");
        }
    }
}

// spec: web/browser#R123
#[test]
fn hiding_rules_and_their_exceptions_are_a_list_of_their_own() {
    let conversion = one("||ads.example^\n\
         ##.ad-banner\n\
         ##.sponsored\n\
         news.example##.promo\n\
         @@||quiet.example^$generichide\n\
         @@||calm.example^$elemhide\n\
         @@||free.example^$document\n\
         @@||cdn.example^\n");
    assert_eq!(conversion.lists.len(), 2);
    for list in &conversion.lists {
        assert_eq!(check_list(list, WEBKIT_MAX_RULES), Vec::<String>::new());
    }
    let hiding = read(&conversion.lists[0]);
    let summary: Vec<(&str, Option<&str>, &[String])> = hiding
        .iter()
        .map(|r| (r.action.as_str(), r.selector.as_deref(), &r.if_domain[..]))
        .collect();
    let quiet = ["*quiet.example".to_owned()];
    let news = ["*news.example".to_owned()];
    let calm = ["*calm.example".to_owned()];
    let free = ["*free.example".to_owned()];
    assert_eq!(
        summary,
        [
            ("css-display-none", Some(".ad-banner, .sponsored"), NONE),
            ("ignore-previous-rules", None, &quiet[..]),
            ("css-display-none", Some(".promo"), &news[..]),
            ("ignore-previous-rules", None, &calm[..]),
            ("ignore-previous-rules", None, &free[..]),
        ]
    );
    assert!(hiding
        .iter()
        .all(|rule| rule.filter == ".*" && rule.types.is_empty()));
    let blocking = read(&conversion.lists[1]);
    let actions: Vec<&str> = blocking.iter().map(|rule| rule.action.as_str()).collect();
    assert_eq!(
        actions,
        ["block", "ignore-previous-rules", "ignore-previous-rules"]
    );
    // The exception for the whole page is in both lists; those for hiding only in the first.
    assert_eq!(blocking[2].if_domain, free);
}

// ----- hiding filters ------------------------------------------------------------------------

#[test]
fn hiding_filters_are_grouped_by_where_they_apply() {
    let rules = rules(
        "##.ad\n\
         ###banner\n\
         ##.ad\n\
         ##div[class^=\"ad-\"] > a:not(.x)\n\
         b.example,a.example##.one\n\
         a.example,b.example##.two\n\
         a.example##.three\n\
         a.example##.three\n\
         ~c.example##.four\n\
         A.Example##.five\n",
    );
    let got: Vec<(Option<&str>, &[String], &[String])> = rules
        .iter()
        .map(|r| {
            (
                r.selector.as_deref(),
                &r.if_domain[..],
                &r.unless_domain[..],
            )
        })
        .collect();
    let a = ["*a.example".to_owned()];
    let ab = ["*a.example".to_owned(), "*b.example".to_owned()];
    let c = ["*c.example".to_owned()];
    assert_eq!(
        got,
        [
            (
                Some(".ad, #banner, div[class^=\"ad-\"] > a:not(.x)"),
                NONE,
                NONE
            ),
            (Some(".four"), NONE, &c[..]),
            (Some(".three, .five"), &a[..], NONE),
            (Some(".one, .two"), &ab[..], NONE),
        ]
    );
    assert!(rules
        .iter()
        .all(|r| r.action == "css-display-none" && r.filter == ".*"));
}

// spec: web/browser#R123
#[test]
fn many_selectors_are_split_over_rules() {
    let text: String = (0..(SELECTORS_PER_RULE * 2 + 5))
        .map(|i| format!("##.ad-{i}\n"))
        .collect();
    let rules = rules(&text);
    assert_eq!(rules.len(), 3);
    let counts: Vec<usize> = rules
        .iter()
        .map(|r| r.selector.as_ref().unwrap().split(", ").count())
        .collect();
    assert_eq!(counts, [SELECTORS_PER_RULE, SELECTORS_PER_RULE, 5]);
}

#[test]
fn hiding_exceptions_are_honoured() {
    // Everywhere: the selector is gone. On one site: the generic rule excludes it, and a
    // rule for that very site is dropped.
    let rules = rules(
        "##.gone\n\
         #@#.gone\n\
         ##.kept\n\
         shop.example#@#.kept\n\
         a.example,b.example##.x\n\
         a.example#@#.x\n\
         c.example##.y\n\
         c.example#@#.y\n\
         ##.plain\n",
    );
    let got: Vec<(Option<&str>, &[String], &[String])> = rules
        .iter()
        .map(|r| {
            (
                r.selector.as_deref(),
                &r.if_domain[..],
                &r.unless_domain[..],
            )
        })
        .collect();
    let shop = ["*shop.example".to_owned()];
    let b = ["*b.example".to_owned()];
    assert_eq!(
        got,
        [
            (Some(".plain"), NONE, NONE),
            (Some(".kept"), NONE, &shop[..]),
            (Some(".x"), &b[..], NONE),
        ]
    );
    // An exception for a subdomain of the site a rule is for cannot be said.
    let conversion = one("a.example##.z\nsub.a.example#@#.z\n");
    assert!(conversion.lists.is_empty());
    assert_eq!(
        conversion.sources[0].skipped,
        [("applies on a domain but not on its subdomain", 1)]
    );
    assert_eq!(conversion.sources[0].cosmetic, 1);
}

// spec: web/browser#R121, web/browser#R122
#[test]
fn selectors_that_are_not_css_are_skipped() {
    for (filter, reason) in [
        (
            "##.x:has-text(Ad)",
            "procedural selector (:has-text, :xpath, :style and the like)",
        ),
        (
            "##.x:xpath(//div)",
            "procedural selector (:has-text, :xpath, :style and the like)",
        ),
        (
            "##.x:style(color: red)",
            "procedural selector (:has-text, :xpath, :style and the like)",
        ),
        (
            "##.x:-abp-has(.y)",
            "procedural selector (:has-text, :xpath, :style and the like)",
        ),
        (
            "##.x:upward(2)",
            "procedural selector (:has-text, :xpath, :style and the like)",
        ),
        (
            "##.x:matches-css(color: red)",
            "procedural selector (:has-text, :xpath, :style and the like)",
        ),
        ("a.example##+js(nowoif)", "scriptlet (##+js)"),
        ("a.example##^script:has-text(x)", "HTML filter (##^)"),
        (
            "a.example#?#.x:-abp-contains(Ad)",
            "extended hiding filter (#?#, #$#, #%#)",
        ),
        (
            "a.example#$#abort-on-property-read x",
            "extended hiding filter (#?#, #$#, #%#)",
        ),
        ("a.example#@?#.x", "extended hiding filter (#?#, #$#, #%#)"),
        (
            "a.example#%#window.x = 1",
            "extended hiding filter (#?#, #$#, #%#)",
        ),
        (
            "##body { overflow: auto }",
            "style or action in a hiding filter",
        ),
        ("a.*##.x", "domain with a wildcard"),
        ("##", "malformed filter"),
    ] {
        let conversion = one(filter);
        assert!(conversion.lists.is_empty(), "{filter}");
        assert_eq!(conversion.sources[0].skipped, [(reason, 1)], "{filter}");
    }
}

// spec: web/browser#R123
#[test]
fn a_selector_that_webkit_may_not_parse_gets_a_rule_of_its_own() {
    // WebKit drops a rule whose selector it cannot parse; joined with others it would
    // take them along.
    let rules = rules(
        "##.a\n\
         ##.b:some-new-pseudo(1)\n\
         ##div[\n\
         ##.c >\n\
         ##.d:nth-child(2n+1)\n\
         ##a[href^=\"http://x.example/?a=b,c\"]\n\
         ##.e::before\n",
    );
    let selectors: Vec<&str> = rules
        .iter()
        .map(|r| r.selector.as_deref().unwrap())
        .collect();
    assert_eq!(
        selectors,
        [
            ".a, .d:nth-child(2n+1), a[href^=\"http://x.example/?a=b,c\"], .e::before",
            ".b:some-new-pseudo(1)",
            "div[",
            ".c >",
        ]
    );
    assert_eq!(selector_kind(".x"), Ok(Selector::Plain));
    assert_eq!(selector_kind("[title=\"a]b\"]"), Ok(Selector::Plain));
    assert_eq!(selector_kind("[title=\"a\\\"]b\"]"), Ok(Selector::Plain));
    assert_eq!(selector_kind(".x)"), Ok(Selector::Alone));
    assert_eq!(selector_kind("[title=\"a]"), Ok(Selector::Alone));
}

// spec: web/browser#R121, web/browser#R122
#[test]
fn a_hash_in_a_blocking_filter_is_not_a_hiding_filter() {
    let rules = rules("||a.example/page#top\n/x##y/z\n|https://a.example/#!/ads\n");
    assert!(rules.iter().all(|rule| rule.action == "block"));
    assert_eq!(rules.len(), 3);
    assert_eq!(rules[1].filter, "/x##y/z");
}

// ----- lists ---------------------------------------------------------------------------------

// spec: web/browser#R123
#[test]
fn rules_over_the_limit_go_to_more_lists_each_with_the_exceptions() {
    let mut text = String::new();
    for i in 0..45 {
        text.push_str(&format!("||ads{i}.example^\n"));
    }
    text.push_str("@@||ok.example^$script\n@@||page.example^$document\n||imp.example^$important\n");
    for i in 0..30 {
        text.push_str(&format!("site{i}.example##.ad\n"));
    }
    text.push_str("@@||calm.example^$elemhide\n");
    let conversion = convert(
        &[FilterSource {
            name: "many",
            text: &text,
        }],
        20,
    );
    assert_eq!(conversion.exceptions_dropped, 0);
    let mut blocks = BTreeSet::new();
    let mut hides = BTreeSet::new();
    let mut important = 0;
    for list in &conversion.lists {
        assert_eq!(check_list(list, 20), Vec::<String>::new());
        let rules = read(list);
        let last = rules.last().unwrap();
        assert_eq!(
            last.if_domain,
            ["*page.example"],
            "the page exception ends every list"
        );
        if rules[0].action == "block" {
            let exception = rules
                .iter()
                .position(|r| r.action == "ignore-previous-rules" && r.types == ["script"])
                .expect("the exception is in every blocking list");
            for (index, rule) in rules.iter().enumerate() {
                if rule.action == "block" && rule.filter.contains("imp") {
                    important += 1;
                    assert!(index > exception);
                } else if rule.action == "block" {
                    assert!(index < exception);
                    blocks.insert(rule.filter.clone());
                }
            }
        } else {
            assert!(rules.iter().any(|r| r.if_domain == ["*calm.example"]));
            hides.extend(
                rules
                    .iter()
                    .filter(|r| r.selector.is_some())
                    .flat_map(|r| r.if_domain.clone()),
            );
        }
    }
    assert_eq!(blocks.len(), 45);
    assert_eq!(hides.len(), 30);
    assert_eq!(important, 1);
    assert!(conversion.lists.len() >= 5, "{}", conversion.lists.len());
    let ids: BTreeSet<&str> = conversion.lists.iter().map(|l| l.id.as_str()).collect();
    assert_eq!(ids.len(), conversion.lists.len());
}

// spec: web/browser#R123
#[test]
fn exceptions_that_would_fill_a_list_alone_are_cut_and_counted() {
    let mut text = String::from("||ads.example^\n");
    for i in 0..40 {
        text.push_str(&format!("@@||ok{i}.example^$script\n"));
    }
    let conversion = convert(
        &[FilterSource {
            name: "odd",
            text: &text,
        }],
        16,
    );
    assert_eq!(conversion.exceptions_dropped, 32);
    for list in &conversion.lists {
        assert_eq!(check_list(list, 16), Vec::<String>::new());
    }
}

// spec: web/browser#R124
#[test]
fn the_id_of_a_list_follows_its_content() {
    let a = one("||a.example^\n");
    let again = one("! another comment\n||a.example^\n");
    let b = one("||b.example^\n");
    assert_eq!(a.lists[0].id, again.lists[0].id);
    assert_ne!(a.lists[0].id, b.lists[0].id);
    assert!(a.lists[0].id.starts_with("edom-blocker-"));
    assert!(a.lists[0].id.ends_with("-1"));
    assert!(one("").lists.is_empty());
    assert!(one("! only a comment\n").lists.is_empty());
}

#[test]
fn sources_are_taken_together_and_counted_apart() {
    let conversion = convert(
        &[
            FilterSource {
                name: "ads",
                text: "||ads.example^\n##.ad\n/x/y$redirect=1x1.gif\n",
            },
            FilterSource {
                name: "fixes",
                text: "@@||ads.example/ok.js$script\nshop.example#@#.ad\n",
            },
        ],
        DEFAULT_RULES_PER_LIST,
    );
    assert_eq!(conversion.sources.len(), 2);
    assert_eq!(
        (
            conversion.sources[0].filters,
            conversion.sources[0].network,
            conversion.sources[0].cosmetic
        ),
        (3, 1, 1)
    );
    assert_eq!(conversion.sources[0].skipped, [("option redirect", 1)]);
    assert_eq!(
        (
            conversion.sources[1].filters,
            conversion.sources[1].network,
            conversion.sources[1].cosmetic
        ),
        (2, 1, 1)
    );
    let hiding = read(&conversion.lists[0]);
    assert_eq!(hiding[0].unless_domain, ["*shop.example"]);
    let blocking = read(&conversion.lists[1]);
    assert_eq!(blocking[1].action, "ignore-previous-rules");
}

#[test]
fn strings_are_escaped_for_json() {
    let conversion = one("##a[title=\"x\\\\y\"]\n/a\"b\\c");
    let hiding = read(&conversion.lists[0]);
    assert_eq!(hiding[0].selector.as_deref(), Some("a[title=\"x\\\\y\"]"));
    let blocking = read(&conversion.lists[1]);
    assert_eq!(blocking[0].filter, "/a\"b\\\\c");
}

// spec: web/browser#R120
#[test]
fn directives_choose_the_lines_in_force() {
    let text = "||always.example^\n\
                !#if env_mobile\n\
                ||mobile.example^\n\
                !#include mobile.txt\n\
                !#else\n\
                ||desktop.example^\n\
                !#endif\n\
                !#if !cap_html_filtering && ext_ublock\n\
                ||fallback.example^\n\
                !#if env_firefox || (env_chromium && !env_mobile)\n\
                ||nested.example^\n\
                !#endif\n\
                !#endif\n\
                !#if nonsense ((\n\
                ||broken.example^\n\
                !#endif\n\
                !#include  more.txt \n\
                ||last.example^\n";
    let filters: Vec<String> = rules(text).into_iter().map(|rule| rule.filter).collect();
    let host = |name: &str| format!("^[^:]+://+([^:/]+\\.)?{name}\\.example[:/]");
    assert_eq!(
        filters,
        [
            host("always"),
            host("desktop"),
            host("fallback"),
            host("last")
        ]
    );
    assert_eq!(includes(text), ["more.txt"]);
    assert_eq!(one(text).sources[0].filters, 4);
    for (expression, holds) in [
        ("ext_ublock", true),
        ("!ext_ublock", false),
        ("env_safari", false),
        ("!env_safari", true),
        ("ext_ublock && !env_mobile", true),
        ("env_mobile || ext_ublock", true),
        ("env_mobile || env_firefox", false),
        ("!(env_mobile || env_firefox)", true),
        ("", false),
        ("ext_ublock &&", false),
        ("ext_ublock extra", false),
    ] {
        assert_eq!(directive_holds(expression), holds, "{expression:?}");
    }
}
