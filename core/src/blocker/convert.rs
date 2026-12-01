//! Filter lists in Adblock Plus syntax to WebKit content-rule-list JSON
//! (`docs/design/decisions/blocker.md`, BL-0002 to BL-0005).
//!
//! [`convert`] takes the text of filter lists (EasyList, EasyPrivacy, Peter Lowe's list in
//! ABP format, uBlock Origin's lists) and returns rule lists a host hands to
//! `WKContentRuleListStore`. It covers the part of the syntax that WebKit's content blocker
//! can express exactly and skips the rest, counting what it skipped by reason. A filter is
//! never converted to something that blocks or hides more than the filter says.
//!
//! **What WebKit accepts.** One invalid rule fails the whole list, so everything written
//! here stays inside what `Source/WebCore/contentextensions` parses:
//!
//! - `url-filter` is ASCII and uses only: literal characters, `.`, classes `[...]` and
//!   `[^...]`, the quantifiers `?` `+` `*`, groups, `^` as the first character and `$` as
//!   the last. No alternation, no `{n,m}`, no `\d`-style classes, no backreferences.
//! - `if-domain` and `unless-domain` are lower-case ASCII (punycode), never both in one
//!   rule, never empty. A leading `*` makes an entry match its subdomains too.
//! - A rule list has at most [`WEBKIT_MAX_RULES`] rules.
//! - A `css-display-none` rule whose selector WebKit cannot parse is dropped by WebKit
//!   without failing the list. Selectors are still checked here before several are joined
//!   into one rule, because one bad selector would take the others with it.
//!
//! **Order.** `ignore-previous-rules` cancels every earlier rule of the same list for a
//! request, and lists do not see one another. Every list is therefore complete in itself:
//! hiding rules, then the exceptions to hiding, then blocking rules, then the exceptions to
//! blocking, then `$important` blocking rules, then the exceptions for whole pages.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;

/// The most rules WebKit takes in one list (`maxRuleCount` in `ContentExtensionParser.cpp`).
pub const WEBKIT_MAX_RULES: usize = 150_000;

/// The most rules written to one list unless the caller says otherwise.
pub const DEFAULT_RULES_PER_LIST: usize = 50_000;

/// Part of every list's identifier: a change here makes hosts compile again.
pub const CONVERTER_VERSION: u32 = 1;

/// What the identifier of every rule list starts with.
pub const RULE_LIST_PREFIX: &str = "edom-blocker-";

/// How many selectors are joined into one hiding rule.
const SELECTORS_PER_RULE: usize = 250;

/// The resource types of WebKit, in the order they are written.
const TYPE_NAMES: [&str; 14] = [
    "top-document",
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
    "popup",
    "ping",
    "csp-report",
];
const TOP_DOCUMENT: u16 = 1;
const CHILD_DOCUMENT: u16 = 1 << 1;
const IMAGE: u16 = 1 << 2;
const STYLE_SHEET: u16 = 1 << 3;
const SCRIPT: u16 = 1 << 4;
const FONT: u16 = 1 << 5;
const WEBSOCKET: u16 = 1 << 6;
const FETCH: u16 = 1 << 7;
const OTHER: u16 = 1 << 8;
const SVG_DOCUMENT: u16 = 1 << 9;
const MEDIA: u16 = 1 << 10;
const POPUP: u16 = 1 << 11;
const PING: u16 = 1 << 12;
const CSP_REPORT: u16 = 1 << 13;
/// What a filter with no type option applies to: everything but the page itself and
/// windows it opens, as in Adblock Plus.
const DEFAULT_TYPES: u16 = ((1 << 14) - 1) & !TOP_DOCUMENT & !POPUP;

/// A character that separates parts of a URL, for `^` in a filter.
const SEPARATOR: &str = "[^a-zA-Z0-9_.%-]";
/// `||`: the start of the host or of one of its parent domains.
const HOST_ANCHOR: &str = "^[^:]+://+([^:/]+\\.)?";
/// `||*`: anywhere after the scheme.
const SCHEME_ANCHOR: &str = "^[^:]+://+.*";

/// The text of one filter list.
#[derive(Debug, Clone, Copy)]
pub struct FilterSource<'a> {
    pub name: &'a str,
    pub text: &'a str,
}

/// What became of the filters of one list.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SourceStats {
    pub name: String,
    /// Lines that are filters: not blank, not comments, not the header.
    pub filters: usize,
    /// Blocking filters and their exceptions that were converted.
    pub network: usize,
    /// Hiding filters and their exceptions that were converted.
    pub cosmetic: usize,
    /// Filters that were not converted, by reason, most frequent first.
    pub skipped: Vec<(&'static str, usize)>,
}

impl SourceStats {
    pub fn converted(&self) -> usize {
        self.network + self.cosmetic
    }

    pub fn skipped_total(&self) -> usize {
        self.skipped.iter().map(|(_, count)| count).sum()
    }
}

/// One list for the host to compile.
#[derive(Clone, PartialEq, Eq)]
pub struct RuleList {
    /// Names the list in the host's store. It contains a hash of [`RuleList::json`], so a
    /// list that has not changed is not compiled again.
    pub id: String,
    pub json: String,
    pub rules: usize,
}

impl std::fmt::Debug for RuleList {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RuleList")
            .field("id", &self.id)
            .field("rules", &self.rules)
            .field("json_bytes", &self.json.len())
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Conversion {
    pub lists: Vec<RuleList>,
    pub sources: Vec<SourceStats>,
    /// Exceptions left out because they alone would have filled a list. Zero unless the
    /// limit is set very low.
    pub exceptions_dropped: usize,
}

impl Conversion {
    /// Rules in all lists together. Exceptions are in every list and count each time.
    pub fn rules(&self) -> usize {
        self.lists.iter().map(|list| list.rules).sum()
    }
}

// ----- rules as they are written -------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Condition {
    None,
    IfDomain(Vec<String>),
    UnlessDomain(Vec<String>),
    IfTopUrl(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Action {
    Block,
    IgnorePrevious,
    Hide(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Match {
    filter: String,
    case_sensitive: bool,
    /// `None`: every type.
    types: Option<u16>,
    /// `Some(true)`: third-party loads only.
    third_party: Option<bool>,
}

impl Match {
    fn everything() -> Match {
        Match {
            filter: ".*".to_owned(),
            case_sensitive: false,
            types: None,
            third_party: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Rule {
    matches: Match,
    condition: Condition,
    action: Action,
}

fn json_string(out: &mut String, text: &str) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 || c == '\u{7f}' => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn json_strings<'a>(out: &mut String, items: impl IntoIterator<Item = &'a str>) {
    out.push('[');
    for (index, item) in items.into_iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        json_string(out, item);
    }
    out.push(']');
}

impl Rule {
    fn write(&self, out: &mut String) {
        out.push_str("{\"trigger\":{\"url-filter\":");
        json_string(out, &self.matches.filter);
        if self.matches.case_sensitive {
            out.push_str(",\"url-filter-is-case-sensitive\":true");
        }
        if let Some(types) = self.matches.types {
            out.push_str(",\"resource-type\":");
            json_strings(
                out,
                TYPE_NAMES
                    .iter()
                    .enumerate()
                    .filter(|(bit, _)| types & (1 << bit) != 0)
                    .map(|(_, name)| *name),
            );
        }
        match self.matches.third_party {
            Some(true) => out.push_str(",\"load-type\":[\"third-party\"]"),
            Some(false) => out.push_str(",\"load-type\":[\"first-party\"]"),
            None => {}
        }
        match &self.condition {
            Condition::None => {}
            Condition::IfDomain(domains) => {
                out.push_str(",\"if-domain\":");
                json_strings(out, domains.iter().map(String::as_str));
            }
            Condition::UnlessDomain(domains) => {
                out.push_str(",\"unless-domain\":");
                json_strings(out, domains.iter().map(String::as_str));
            }
            Condition::IfTopUrl(filter) => {
                out.push_str(",\"if-top-url\":");
                json_strings(out, [filter.as_str()]);
            }
        }
        out.push_str("},\"action\":{\"type\":");
        match &self.action {
            Action::Block => out.push_str("\"block\""),
            Action::IgnorePrevious => out.push_str("\"ignore-previous-rules\""),
            Action::Hide(selector) => {
                out.push_str("\"css-display-none\",\"selector\":");
                json_string(out, selector);
            }
        }
        out.push_str("}}");
    }
}

// ----- domains -------------------------------------------------------------------------------

/// A domain of a filter as WebKit wants it: lower case, ASCII (punycode).
fn domain(text: &str) -> Result<String, &'static str> {
    let text = text.trim();
    if text.contains('*') {
        // `example.*`: every top-level domain. WebKit has no such condition.
        return Err("domain with a wildcard");
    }
    if text.starts_with('/') {
        return Err("domain given as a regular expression");
    }
    let lower = text.to_lowercase();
    let ascii = if lower.is_ascii() {
        lower
    } else {
        match url::Host::parse(&lower) {
            Ok(url::Host::Domain(name)) => name,
            _ => return Err("malformed domain"),
        }
    };
    let ok = !ascii.is_empty()
        && !ascii.starts_with(['.', '-'])
        && !ascii.ends_with('.')
        && !ascii.contains("..")
        && ascii.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'_')
        });
    if ok {
        Ok(ascii)
    } else {
        Err("malformed domain")
    }
}

/// Whether `inner` is `outer` or one of its subdomains.
fn within(inner: &str, outer: &str) -> bool {
    inner == outer
        || (inner.len() > outer.len()
            && inner.ends_with(outer)
            && inner.as_bytes()[inner.len() - outer.len() - 1] == b'.')
}

/// The domains a filter applies on and those it does not, from `a.com|~b.com` (separated
/// by `separator`).
fn domains(text: &str, separator: char) -> Result<(Vec<String>, Vec<String>), &'static str> {
    let (mut include, mut exclude) = (Vec::new(), Vec::new());
    for part in text.split(separator) {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        match part.strip_prefix('~') {
            Some(negated) => exclude.push(domain(negated)?),
            None => include.push(domain(part)?),
        }
    }
    Ok((include, exclude))
}

/// The condition that says "on `include`, but not on `exclude`", or why WebKit has none.
/// `Ok(None)` means the filter applies nowhere.
fn domain_condition(
    mut include: Vec<String>,
    exclude: Vec<String>,
) -> Result<Option<Condition>, &'static str> {
    let star = |domains: Vec<String>| -> Vec<String> {
        let mut domains: Vec<String> = domains.into_iter().map(|d| format!("*{d}")).collect();
        domains.sort();
        domains.dedup();
        domains
    };
    if include.is_empty() {
        return Ok(Some(if exclude.is_empty() {
            Condition::None
        } else {
            Condition::UnlessDomain(star(exclude))
        }));
    }
    // An excluded domain matters only inside an included one. The same domain on both
    // sides cancels; a subdomain cut out of an included domain cannot be said in one rule.
    for excluded in &exclude {
        include.retain(|included| !within(included, excluded));
        if include.iter().any(|included| within(excluded, included)) {
            return Err("applies on a domain but not on its subdomain");
        }
    }
    if include.is_empty() {
        return Ok(None);
    }
    Ok(Some(Condition::IfDomain(star(include))))
}

// ----- blocking filters ----------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum Tok {
    Lit(u8),
    Star,
    Sep,
}

/// A filter's pattern as a WebKit `url-filter`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct UrlFilter {
    regex: String,
    /// The pattern is `||host^`: the host, lower case.
    host: Option<String>,
    /// The pattern matches every URL.
    everything: bool,
}

fn is_host_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_')
}

fn push_literal(out: &mut String, b: u8) {
    if matches!(
        b,
        b'\\'
            | b'.'
            | b'+'
            | b'?'
            | b'$'
            | b'{'
            | b'}'
            | b'('
            | b')'
            | b'['
            | b']'
            | b'|'
            | b'^'
            | b'*'
    ) {
        out.push('\\');
    }
    out.push(char::from(b));
}

/// Non-ASCII characters are allowed only in the host of a `||host` pattern, where they are
/// written as punycode.
fn ascii_pattern(pattern: &str) -> Result<std::borrow::Cow<'_, str>, &'static str> {
    if pattern.is_ascii() {
        return Ok(pattern.into());
    }
    let Some(rest) = pattern.strip_prefix("||") else {
        return Err("pattern is not ASCII");
    };
    let end = rest
        .find(['/', '^', '*', '|', ':', '?'])
        .unwrap_or(rest.len());
    let (host, tail) = rest.split_at(end);
    if !tail.is_ascii() {
        return Err("pattern is not ASCII");
    }
    match url::Host::parse(&host.to_lowercase()) {
        Ok(url::Host::Domain(name)) if name.is_ascii() => Ok(format!("||{name}{tail}").into()),
        _ => Err("pattern is not ASCII"),
    }
}

fn url_filter(pattern: &str) -> Result<UrlFilter, &'static str> {
    let pattern = ascii_pattern(pattern)?;
    if pattern.bytes().any(|b| b <= b' ' || b == 0x7f) {
        return Err("malformed filter");
    }
    #[derive(PartialEq, Clone, Copy)]
    enum Anchor {
        None,
        Start,
        Host,
    }
    let (mut anchor, rest) = if let Some(rest) = pattern.strip_prefix("||") {
        (Anchor::Host, rest)
    } else if let Some(rest) = pattern.strip_prefix('|') {
        (Anchor::Start, rest)
    } else {
        (Anchor::None, &*pattern)
    };
    let (mut end, rest) = match rest.strip_suffix('|') {
        Some(rest) => (true, rest),
        None => (false, rest),
    };
    let mut tokens: Vec<Tok> = Vec::with_capacity(rest.len());
    for b in rest.bytes() {
        match b {
            b'*' => {
                if tokens.last() != Some(&Tok::Star) {
                    tokens.push(Tok::Star);
                }
            }
            b'^' => tokens.push(Tok::Sep),
            b => tokens.push(Tok::Lit(b)),
        }
    }
    // A wildcard after `|` undoes the anchor. After `||` it leaves the scheme anchored.
    let mut any_host = false;
    if tokens.first() == Some(&Tok::Star) {
        tokens.remove(0);
        any_host = anchor == Anchor::Host;
        anchor = Anchor::None;
    }
    if tokens.last() == Some(&Tok::Star) {
        tokens.pop();
        end = false;
    }
    if tokens.is_empty() {
        if anchor != Anchor::None || end || any_host {
            return Err("malformed filter");
        }
        return Ok(UrlFilter {
            regex: ".*".to_owned(),
            host: None,
            everything: true,
        });
    }
    // Something of the URL has to be named: a filter of separators and wildcards alone
    // would come out as an expression that matches the empty string, which WebKit takes
    // to mean every URL.
    if !tokens.iter().any(|token| matches!(token, Tok::Lit(_))) {
        return Err("malformed filter");
    }

    let last = tokens.len() - 1;
    let host_only = anchor == Anchor::Host
        && tokens[..last]
            .iter()
            .all(|token| matches!(token, Tok::Lit(b) if is_host_byte(*b)));
    let mut regex = String::with_capacity(rest.len() + 32);
    match anchor {
        Anchor::Host => regex.push_str(HOST_ANCHOR),
        Anchor::Start => regex.push('^'),
        Anchor::None if any_host => regex.push_str(SCHEME_ANCHOR),
        Anchor::None => {}
    }
    let mut host = None;
    let mut closed = false;
    for (index, token) in tokens.iter().enumerate() {
        // A separator followed only by wildcards and separators may be the end of the URL,
        // as the last one may: `ads^**^` matches `…/ads`. All of that tail is then "a
        // separator and anything, or nothing".
        let tail_free = tokens[index + 1..]
            .iter()
            .all(|token| matches!(token, Tok::Star | Tok::Sep));
        match token {
            Tok::Lit(b) => push_literal(&mut regex, *b),
            Tok::Star => regex.push_str(".*"),
            Tok::Sep if index < last && tail_free => {
                let rest = &tokens[index..];
                if rest.iter().any(|token| matches!(token, Tok::Star)) {
                    // A wildcard lets the rest reach the end, but only once the separators
                    // before it are matched: each of those is a separator or the end, and
                    // after the last of them comes anything. `^*^` is `(S.*)?$`, `^^*^` is
                    // `(S(S.*)?)?$`: one separator and then a letter is not `^^`.
                    let before = rest
                        .iter()
                        .take_while(|token| matches!(token, Tok::Sep))
                        .count();
                    let mut inner = format!("{SEPARATOR}.*");
                    for _ in 1..before {
                        inner = format!("{SEPARATOR}({inner})?");
                    }
                    regex.push('(');
                    regex.push_str(&inner);
                    regex.push_str(")?$");
                } else {
                    // Only separators: each is one, or the end, after which the rest are
                    // the end too. Nested optional groups, since content rules have no `|`:
                    // `^^` is `(S(S.*)?)?$`, and `(S(S)?)?$` before a closing `|`.
                    let mut inner = String::from(SEPARATOR);
                    if !end {
                        inner.push_str(".*");
                    }
                    for _ in 1..rest.len() {
                        inner = format!("{SEPARATOR}({inner})?");
                    }
                    regex.push('(');
                    regex.push_str(&inner);
                    regex.push_str(")?$");
                }
                closed = true;
                break;
            }
            Tok::Sep if index < last => regex.push_str(SEPARATOR),
            // The last thing in the filter: a separator or the end of the URL.
            Tok::Sep if end => {
                regex.push_str(SEPARATOR);
                regex.push('?');
            }
            Tok::Sep if host_only && last > 0 => {
                // After the host of a URL comes `:` or `/`, always.
                regex.push_str("[:/]");
                host = Some(
                    tokens[..last]
                        .iter()
                        .map(|token| match token {
                            Tok::Lit(b) => char::from(b.to_ascii_lowercase()),
                            _ => unreachable!("host bytes only"),
                        })
                        .collect(),
                );
            }
            Tok::Sep => {
                regex.push('(');
                regex.push_str(SEPARATOR);
                regex.push_str(".*)?$");
            }
        }
    }
    if end && !closed {
        regex.push('$');
    }
    Ok(UrlFilter {
        regex,
        host,
        everything: false,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Level {
    /// Requests.
    Request,
    /// `$generichide`: no hiding rules without a domain on the page.
    GenericHide,
    /// `$elemhide`: no hiding rules on the page.
    ElemHide,
    /// `$document` in an exception: nothing is blocked or hidden on the page.
    Document,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct NetFilter {
    exception: bool,
    important: bool,
    level: Level,
    rule: Rule,
}

/// The pattern and the options of a blocking filter (without `@@`).
fn split_options(line: &str) -> (&str, Option<&str>) {
    let Some(at) = line.rfind('$') else {
        return (line, None);
    };
    let options = &line[at + 1..];
    let looks_like_options = options
        .bytes()
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || matches!(b, b'~' | b'_'))
        || options.starts_with("3p")
        || options.starts_with("1p");
    if looks_like_options {
        (&line[..at], Some(options))
    } else {
        (line, None)
    }
}

/// Why a filter with option `name` is not converted.
fn unsupported_option(name: &str) -> &'static str {
    match name {
        "redirect" | "redirect-rule" | "rewrite" | "empty" | "mp4" => "option redirect",
        "removeparam" | "queryprune" => "option removeparam",
        "csp" | "permissions" | "header" => "option csp, permissions or header",
        "denyallow" | "to" => "option denyallow or to",
        "inline-script" | "inline-font" => "option inline-script or inline-font",
        "genericblock" | "specifichide" | "shide" => "option genericblock or specifichide",
        "replace" | "uritransform" | "urlskip" => "option replace, uritransform or urlskip",
        "popunder" | "webrtc" | "method" | "strict1p" | "strict3p" | "cname" | "ipaddress"
        | "cookie" | "stealth" | "jsinject" | "urlblock" | "content" | "extension" | "network"
        | "app" | "sitekey" | "webbundle" | "object-subrequest" => "option without a counterpart",
        _ => "unknown option",
    }
}

fn type_option(name: &str) -> Option<u16> {
    Some(match name {
        "script" => SCRIPT,
        "image" => IMAGE | SVG_DOCUMENT,
        "stylesheet" | "css" => STYLE_SHEET,
        "xmlhttprequest" | "xhr" => FETCH,
        "subdocument" | "frame" => CHILD_DOCUMENT,
        "font" => FONT,
        "media" => MEDIA,
        "websocket" => WEBSOCKET,
        "popup" => POPUP,
        "document" | "doc" => TOP_DOCUMENT,
        "ping" | "beacon" => PING,
        "other" => OTHER | CSP_REPORT,
        // Plugins: WebKit has no such type.
        "object" => 0,
        _ => return None,
    })
}

fn net_filter(line: &str) -> Result<Option<NetFilter>, &'static str> {
    let (exception, line) = match line.strip_prefix("@@") {
        Some(rest) => (true, rest),
        None => (false, line),
    };
    let (pattern, options) = split_options(line);
    if pattern.len() > 1 && pattern.starts_with('/') && pattern.ends_with('/') {
        return Err("regular expression");
    }

    let (mut wanted, mut unwanted, mut any_type) = (0u16, 0u16, false);
    let mut plugin_only = false;
    let mut third_party = None;
    let mut case_sensitive = false;
    let mut important = false;
    let mut all = false;
    let mut level = Level::Request;
    let mut on: Option<(Vec<String>, Vec<String>)> = None;
    for option in options.unwrap_or("").split(',') {
        let option = option.trim();
        if option.is_empty() || option.bytes().all(|b| b == b'_') {
            continue;
        }
        let (name, value) = match option.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (option, None),
        };
        let (negated, name) = match name.strip_prefix('~') {
            Some(name) => (true, name),
            None => (false, name),
        };
        let name = name.to_ascii_lowercase();
        match (name.as_str(), value) {
            ("third-party" | "3p", None) => third_party = Some(!negated),
            ("first-party" | "1p", None) => third_party = Some(negated),
            ("match-case", None) => case_sensitive = !negated,
            ("important", None) if !negated => important = true,
            ("badfilter", None) => return Err("badfilter"),
            ("all", None) if !negated => all = true,
            ("domain" | "from", Some(value)) if !negated => {
                let (include, exclude) = domains(value, '|')?;
                let on = on.get_or_insert_with(Default::default);
                on.0.extend(include);
                on.1.extend(exclude);
            }
            ("elemhide" | "ehide", None) if !negated => level = level.max_with(Level::ElemHide),
            ("generichide" | "ghide", None) if !negated => {
                level = level.max_with(Level::GenericHide);
            }
            ("document" | "doc", None) if exception && !negated => {
                level = level.max_with(Level::Document);
            }
            (name, None) => match type_option(name) {
                Some(bits) if negated => unwanted |= bits,
                Some(bits) => {
                    any_type = true;
                    plugin_only |= bits == 0;
                    wanted |= bits;
                }
                None => return Err(unsupported_option(name)),
            },
            (name, Some(_)) => return Err(unsupported_option(name)),
        }
    }

    let filter = url_filter(pattern)?;
    let action = if exception {
        Action::IgnorePrevious
    } else {
        Action::Block
    };

    if level != Level::Request {
        if !exception {
            return Err("elemhide or generichide on a blocking filter");
        }
        // What is exempt is a page, named by its address or by `domain=`.
        if third_party.is_some() || all {
            return Err("page exception with a condition WebKit cannot state");
        }
        let condition = match (on, filter.host, filter.everything) {
            (None, Some(host), _) => Condition::IfDomain(vec![format!("*{}", domain(&host)?)]),
            (None, None, false) => Condition::IfTopUrl(filter.regex),
            (Some((include, exclude)), _, true) => match domain_condition(include, exclude)? {
                Some(Condition::None) | None => {
                    return Err("page exception for every page");
                }
                Some(condition) => condition,
            },
            (None, None, true) => return Err("page exception for every page"),
            (Some(_), _, false) => {
                return Err("page exception with a condition WebKit cannot state");
            }
        };
        return Ok(Some(NetFilter {
            exception,
            important: false,
            level,
            rule: Rule {
                matches: Match::everything(),
                condition,
                action,
            },
        }));
    }

    let types = if all {
        if exception {
            return Err("page exception with a condition WebKit cannot state");
        }
        None
    } else if any_type {
        let types = wanted & !unwanted;
        if types == 0 {
            return Err(if plugin_only {
                "type without a counterpart"
            } else {
                "malformed filter"
            });
        }
        Some(types)
    } else {
        let types = DEFAULT_TYPES & !unwanted;
        if types == 0 {
            return Err("malformed filter");
        }
        Some(types)
    };
    let condition = match on {
        None => Condition::None,
        Some((include, exclude)) => match domain_condition(include, exclude)? {
            Some(condition) => condition,
            // It applies nowhere.
            None => return Ok(None),
        },
    };
    Ok(Some(NetFilter {
        exception,
        important: important && !exception,
        level,
        rule: Rule {
            matches: Match {
                filter: filter.regex,
                case_sensitive,
                types,
                third_party,
            },
            condition,
            action,
        },
    }))
}

impl Level {
    fn max_with(self, other: Level) -> Level {
        let rank = |level| match level {
            Level::Request => 0,
            Level::GenericHide => 1,
            Level::ElemHide => 2,
            Level::Document => 3,
        };
        if rank(other) > rank(self) {
            other
        } else {
            self
        }
    }
}

/// What makes two blocking filters the same filter, for `$badfilter`: the pattern and the
/// options in any order.
fn canonical(line: &str) -> String {
    let (pattern, options) = split_options(line);
    let mut options: Vec<String> = options
        .unwrap_or("")
        .split(',')
        .map(|option| option.trim().to_ascii_lowercase())
        .filter(|option| !option.is_empty() && option != "badfilter")
        .collect();
    options.sort();
    format!("{pattern}${}", options.join(","))
}

// ----- hiding filters ------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
struct CosmeticFilter {
    exception: bool,
    include: Vec<String>,
    exclude: Vec<String>,
    selector: String,
}

/// Split `domains##selector`. `None` if the line is not a hiding filter of any kind;
/// `Some(Err)` if it is one of the kinds that are not plain CSS.
fn cosmetic_parts(line: &str) -> Option<Result<(&str, bool, &str), &'static str>> {
    let mut from = 0;
    while let Some(found) = line[from..].find('#') {
        let at = from + found;
        // Before the marker come only domains.
        if line[..at].bytes().any(|b| {
            matches!(
                b,
                b'/' | b'|' | b'@' | b'"' | b'!' | b'$' | b'=' | b'^' | b' '
            )
        }) {
            return None;
        }
        let rest = &line[at + 1..];
        let marker_len = rest.find('#').filter(|len| {
            rest[..*len]
                .bytes()
                .all(|b| matches!(b, b'@' | b'?' | b'$' | b'%'))
        });
        if let Some(len) = marker_len {
            let marker = &rest[..len];
            let body = &rest[len + 1..];
            return Some(match marker {
                "" => Ok((&line[..at], false, body)),
                "@" => Ok((&line[..at], true, body)),
                _ => Err("extended hiding filter (#?#, #$#, #%#)"),
            });
        }
        from = at + 1;
    }
    None
}

/// Names of uBlock Origin's and Adblock Plus's own selector extensions, which are not CSS.
const PROCEDURAL: [&str; 22] = [
    ":has-text(",
    ":contains(",
    ":xpath(",
    ":matches-css",
    ":matches-path(",
    ":matches-attr(",
    ":matches-media(",
    ":matches-prop(",
    ":min-text-length(",
    ":upward(",
    ":remove(",
    ":remove-attr(",
    ":remove-class(",
    ":style(",
    ":watch-attr(",
    ":others(",
    ":if(",
    ":if-not(",
    ":nth-ancestor(",
    ":-abp-",
    ":shadow(",
    ":spath(",
];

/// Pseudo-classes and pseudo-elements WebKit is known to parse.
const KNOWN_PSEUDO: [&str; 34] = [
    "not",
    "is",
    "where",
    "has",
    "first-child",
    "last-child",
    "only-child",
    "nth-child",
    "nth-last-child",
    "first-of-type",
    "last-of-type",
    "only-of-type",
    "nth-of-type",
    "nth-last-of-type",
    "empty",
    "root",
    "hover",
    "focus",
    "active",
    "checked",
    "disabled",
    "enabled",
    "link",
    "visited",
    "any-link",
    "target",
    "lang",
    "before",
    "after",
    "first-line",
    "first-letter",
    "placeholder",
    "selection",
    "focus-within",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Selector {
    /// Checked here: it can share a rule with others.
    Plain,
    /// Possibly more than WebKit parses: it gets a rule of its own, which WebKit drops if
    /// it cannot parse the selector.
    Alone,
}

fn selector_kind(selector: &str) -> Result<Selector, &'static str> {
    if selector.is_empty() {
        return Err("malformed filter");
    }
    if selector.starts_with("+js(") {
        return Err("scriptlet (##+js)");
    }
    if selector.starts_with('^') {
        return Err("HTML filter (##^)");
    }
    let lower = selector.to_ascii_lowercase();
    if PROCEDURAL.iter().any(|name| lower.contains(name)) {
        return Err("procedural selector (:has-text, :xpath, :style and the like)");
    }
    let bytes = selector.as_bytes();
    let (mut quote, mut brackets, mut parens) = (None::<u8>, 0i32, 0i32);
    let mut plain = true;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        i += 1;
        if b < b' ' || b == 0x7f {
            return Err("malformed filter");
        }
        if let Some(open) = quote {
            if b == b'\\' {
                i += 1;
            } else if b == open {
                quote = None;
            }
            continue;
        }
        match b {
            b'\\' => i += 1,
            b'"' | b'\'' => quote = Some(b),
            b'[' => brackets += 1,
            b']' => brackets -= 1,
            b'(' => parens += 1,
            b')' => parens -= 1,
            b'{' | b'}' if brackets == 0 => return Err("style or action in a hiding filter"),
            b':' if brackets == 0 => {
                if bytes.get(i) == Some(&b':') {
                    i += 1;
                }
                let start = i;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-') {
                    i += 1;
                }
                if !KNOWN_PSEUDO.contains(&&lower[start..i]) {
                    plain = false;
                }
            }
            _ => {}
        }
        if brackets < 0 || parens < 0 {
            plain = false;
            break;
        }
    }
    if quote.is_some() || brackets != 0 || parens != 0 {
        plain = false;
    }
    let trimmed = selector.trim();
    if trimmed.starts_with([',', '>', '+', '~']) || trimmed.ends_with([',', '>', '+', '~']) {
        plain = false;
    }
    Ok(if plain {
        Selector::Plain
    } else {
        Selector::Alone
    })
}

fn cosmetic_filter(
    domain_list: &str,
    exception: bool,
    selector: &str,
) -> Result<(CosmeticFilter, Selector), &'static str> {
    let selector = selector.trim();
    let kind = selector_kind(selector)?;
    let (include, exclude) = domains(domain_list, ',')?;
    Ok((
        CosmeticFilter {
            exception,
            include,
            exclude,
            selector: selector.to_owned(),
        },
        kind,
    ))
}

// ----- directives -----------------------------------------------------------------------------

/// Whether a name in an `!#if` of uBlock Origin's lists holds here. The lists are read as
/// uBlock Origin reads them, on a desktop browser that is none of those it knows, without
/// the capabilities the directives ask about (HTML filtering, filtering by IP address).
fn directive_token(name: &str) -> bool {
    matches!(name, "ext_ublock" | "true")
}

/// The value of the expression of an `!#if`: names, `!`, `&&`, `||` and parentheses.
/// Anything else is false.
fn directive_holds(expression: &str) -> bool {
    fn primary(bytes: &[u8], at: &mut usize) -> Option<bool> {
        while bytes.get(*at) == Some(&b' ') {
            *at += 1;
        }
        match bytes.get(*at)? {
            b'!' => {
                *at += 1;
                primary(bytes, at).map(|value| !value)
            }
            b'(' => {
                *at += 1;
                let value = either(bytes, at)?;
                while bytes.get(*at) == Some(&b' ') {
                    *at += 1;
                }
                (bytes.get(*at) == Some(&b')')).then(|| {
                    *at += 1;
                    value
                })
            }
            _ => {
                let start = *at;
                while bytes
                    .get(*at)
                    .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
                {
                    *at += 1;
                }
                let name = std::str::from_utf8(&bytes[start..*at]).ok()?;
                (!name.is_empty()).then(|| directive_token(name))
            }
        }
    }
    fn operator(bytes: &[u8], at: &mut usize, operator: &[u8]) -> bool {
        let mut look = *at;
        while bytes.get(look) == Some(&b' ') {
            look += 1;
        }
        if bytes[look..].starts_with(operator) {
            *at = look + operator.len();
            true
        } else {
            false
        }
    }
    fn both(bytes: &[u8], at: &mut usize) -> Option<bool> {
        let mut value = primary(bytes, at)?;
        while operator(bytes, at, b"&&") {
            value &= primary(bytes, at)?;
        }
        Some(value)
    }
    fn either(bytes: &[u8], at: &mut usize) -> Option<bool> {
        let mut value = both(bytes, at)?;
        while operator(bytes, at, b"||") {
            value |= both(bytes, at)?;
        }
        Some(value)
    }
    let bytes = expression.trim().as_bytes();
    let mut at = 0;
    either(bytes, &mut at).is_some_and(|value| value && at == bytes.len())
}

/// The lines of a list that are in force: those not inside an `!#if` that does not hold.
/// The directives themselves are not among them, except `!#include`.
fn active_lines(text: &str) -> impl Iterator<Item = &str> {
    // For each open `!#if`: whether its branch in force is being read.
    let mut open: Vec<bool> = Vec::new();
    text.lines().map(str::trim).filter(move |line| {
        if let Some(expression) = line.strip_prefix("!#if ") {
            open.push(directive_holds(expression));
            false
        } else if *line == "!#else" {
            if let Some(last) = open.last_mut() {
                *last = !*last;
            }
            false
        } else if *line == "!#endif" {
            open.pop();
            false
        } else {
            open.iter().all(|holds| *holds)
        }
    })
}

/// The lists a list includes (`!#include name`), as written. uBlock Origin's lists are
/// split this way; the names are relative to the list's own address.
pub fn includes(text: &str) -> Vec<&str> {
    active_lines(text)
        .filter_map(|line| line.strip_prefix("!#include "))
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .collect()
}

// ----- lists ---------------------------------------------------------------------------------

/// FNV-1a, 64 bits.
fn fnv(parts: &[&[u8]]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for part in parts {
        for byte in *part {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    hash
}

/// Rules with one action whose order among themselves does not matter. The same rule is
/// kept once, and rules that differ only in the domains they apply on become one rule.
#[derive(Default)]
struct Zone {
    rules: Vec<Rule>,
    seen: HashSet<Rule>,
    by_match: HashMap<(Match, Action), usize>,
}

impl Zone {
    fn add(&mut self, rule: Rule) {
        if let Condition::IfDomain(domains) = &rule.condition {
            let key = (rule.matches.clone(), rule.action.clone());
            if let Some(index) = self.by_match.get(&key) {
                if let Condition::IfDomain(known) = &mut self.rules[*index].condition {
                    known.extend(domains.iter().cloned());
                }
                return;
            }
            self.by_match.insert(key, self.rules.len());
            self.rules.push(rule);
        } else if self.seen.insert(rule.clone()) {
            self.rules.push(rule);
        }
    }

    fn finish(mut self) -> Vec<Rule> {
        for index in self.by_match.into_values() {
            if let Condition::IfDomain(domains) = &mut self.rules[index].condition {
                domains.sort();
                domains.dedup();
            }
        }
        self.rules
    }
}

fn hide_everywhere(selector: String, condition: Condition) -> Rule {
    Rule {
        matches: Match::everything(),
        condition,
        action: Action::Hide(selector),
    }
}

/// Join `selectors` into rules of at most [`SELECTORS_PER_RULE`] selectors each.
fn joined(selectors: &[String], condition: &Condition, out: &mut Vec<Rule>) {
    for chunk in selectors.chunks(SELECTORS_PER_RULE) {
        out.push(hide_everywhere(chunk.join(", "), condition.clone()));
    }
}

struct Skips(BTreeMap<&'static str, usize>);

impl Skips {
    fn add(&mut self, reason: &'static str) {
        *self.0.entry(reason).or_default() += 1;
    }
}

/// Convert filter lists to rule lists of at most `rules_per_list` rules each (itself at
/// most [`WEBKIT_MAX_RULES`]). The filters of all sources are taken together, as a blocker
/// that loads several lists does: an exception in one list exempts from a filter in another.
pub fn convert(sources: &[FilterSource<'_>], rules_per_list: usize) -> Conversion {
    let limit = rules_per_list.clamp(8, WEBKIT_MAX_RULES);

    // `$badfilter` disables the filter it repeats, in whichever list that is.
    let bad: HashSet<String> = sources
        .iter()
        .flat_map(|source| active_lines(source.text))
        .filter(|line| line.contains("badfilter") && !line.starts_with('!'))
        .map(canonical)
        .collect();

    let mut stats: Vec<SourceStats> = Vec::with_capacity(sources.len());
    let mut skips: Vec<Skips> = Vec::with_capacity(sources.len());
    let (mut blocks, mut exceptions, mut important) =
        (Zone::default(), Zone::default(), Zone::default());
    let (mut generic_hide, mut elem_hide, mut page) =
        (Zone::default(), Zone::default(), Zone::default());
    let mut cosmetics: Vec<(usize, CosmeticFilter, Selector)> = Vec::new();
    // Selectors that are not hidden: everywhere, or on some domains.
    let mut shown_everywhere: HashSet<String> = HashSet::new();
    let mut shown_on: HashMap<String, Vec<String>> = HashMap::new();

    for (index, source) in sources.iter().enumerate() {
        let mut stat = SourceStats {
            name: source.name.to_owned(),
            ..SourceStats::default()
        };
        let mut skip = Skips(BTreeMap::new());
        for line in active_lines(source.text) {
            if line.is_empty() || line.starts_with('!') || line.starts_with("[Adblock") {
                continue;
            }
            stat.filters += 1;
            if let Some(parts) = cosmetic_parts(line) {
                let parsed = parts.and_then(|(domain_list, exception, selector)| {
                    cosmetic_filter(domain_list, exception, selector)
                });
                match parsed {
                    Ok((filter, kind)) => {
                        stat.cosmetic += 1;
                        if filter.exception {
                            if filter.include.is_empty() {
                                shown_everywhere.insert(filter.selector);
                            } else {
                                shown_on
                                    .entry(filter.selector)
                                    .or_default()
                                    .extend(filter.include);
                            }
                        } else {
                            cosmetics.push((index, filter, kind));
                        }
                    }
                    Err(reason) => skip.add(reason),
                }
                continue;
            }
            if !bad.is_empty() && bad.contains(&canonical(line)) {
                // Either the `$badfilter` line itself or the filter it disables.
                skip.add("badfilter");
                continue;
            }
            match net_filter(line) {
                Ok(Some(filter)) => {
                    stat.network += 1;
                    let zone = match (filter.level, filter.exception, filter.important) {
                        (Level::GenericHide, ..) => &mut generic_hide,
                        (Level::ElemHide, ..) => &mut elem_hide,
                        (Level::Document, ..) => &mut page,
                        (Level::Request, true, _) => &mut exceptions,
                        (Level::Request, false, true) => &mut important,
                        (Level::Request, false, false) => &mut blocks,
                    };
                    zone.add(filter.rule);
                }
                // Honoured by leaving it out: it applies nowhere.
                Ok(None) => stat.network += 1,
                Err(reason) => skip.add(reason),
            }
        }
        stats.push(stat);
        skips.push(skip);
    }

    // Hiding rules. Without a domain: one rule for many selectors. With domains: one rule
    // for the selectors of each set of domains.
    let mut generic: Vec<String> = Vec::new();
    let mut generic_seen: HashSet<String> = HashSet::new();
    let mut generic_alone: Vec<Rule> = Vec::new();
    let mut specific: BTreeMap<Vec<String>, (Vec<String>, Vec<String>)> = BTreeMap::new();
    let mut specific_seen: HashSet<(Vec<String>, String)> = HashSet::new();
    for (index, filter, kind) in cosmetics {
        if shown_everywhere.contains(&filter.selector) {
            continue;
        }
        let mut exclude = filter.exclude;
        if let Some(shown) = shown_on.get(&filter.selector) {
            exclude.extend(shown.iter().cloned());
        }
        let condition = match domain_condition(filter.include, exclude) {
            Ok(Some(condition)) => condition,
            Ok(None) => continue,
            Err(reason) => {
                stats[index].cosmetic -= 1;
                skips[index].add(reason);
                continue;
            }
        };
        match condition {
            Condition::None if kind == Selector::Plain => {
                if generic_seen.insert(filter.selector.clone()) {
                    generic.push(filter.selector);
                }
            }
            Condition::IfDomain(domains) => {
                if specific_seen.insert((domains.clone(), filter.selector.clone())) {
                    let entry = specific.entry(domains).or_default();
                    if kind == Selector::Plain {
                        entry.0.push(filter.selector);
                    } else {
                        entry.1.push(filter.selector);
                    }
                }
            }
            condition => {
                if generic_seen.insert(filter.selector.clone()) {
                    generic_alone.push(hide_everywhere(filter.selector, condition));
                }
            }
        }
    }
    let mut hide_generic: Vec<Rule> = Vec::new();
    joined(&generic, &Condition::None, &mut hide_generic);
    hide_generic.extend(generic_alone);
    let mut hide_specific: Vec<Rule> = Vec::new();
    for (domains, (plain, alone)) in specific {
        let condition = Condition::IfDomain(domains);
        joined(&plain, &condition, &mut hide_specific);
        for selector in alone {
            hide_specific.push(hide_everywhere(selector, condition.clone()));
        }
    }

    for (stat, skip) in stats.iter_mut().zip(skips) {
        let mut skipped: Vec<(&'static str, usize)> = skip.0.into_iter().collect();
        skipped.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        stat.skipped = skipped;
    }

    let blocks = blocks.finish();
    let mut exceptions = exceptions.finish();
    let important = important.finish();
    let mut generic_hide = generic_hide.finish();
    let mut elem_hide = elem_hide.finish();
    let mut page = page.finish();

    // Every list ends with the exceptions, so they must leave room for what they exempt.
    let mut dropped = 0;
    let room = limit / 2;
    let mut fit = |rules: &mut Vec<Rule>, share: usize| {
        if rules.len() > share {
            dropped += rules.len() - share;
            rules.truncate(share);
        }
    };
    fit(&mut page, room / 4);
    fit(&mut exceptions, room - page.len());
    fit(&mut generic_hide, room / 4);
    fit(&mut elem_hide, room / 4);

    let mut lists: Vec<Vec<&Rule>> = Vec::new();
    // Hiding: [generic] [generichide exceptions] [specific] [elemhide exceptions] [pages].
    if !hide_generic.is_empty() || !hide_specific.is_empty() {
        let tail = generic_hide.len() + elem_hide.len() + page.len();
        let body = limit - tail;
        let hides: Vec<(&Rule, bool)> = hide_generic
            .iter()
            .map(|rule| (rule, true))
            .chain(hide_specific.iter().map(|rule| (rule, false)))
            .collect();
        for chunk in hides.chunks(body) {
            let mut list: Vec<&Rule> = Vec::with_capacity(chunk.len() + tail);
            list.extend(chunk.iter().filter(|(_, g)| *g).map(|(rule, _)| *rule));
            list.extend(generic_hide.iter());
            list.extend(chunk.iter().filter(|(_, g)| !*g).map(|(rule, _)| *rule));
            list.extend(elem_hide.iter());
            list.extend(page.iter());
            lists.push(list);
        }
    }
    // Blocking: [blocks] [exceptions] [important blocks] [pages].
    if !blocks.is_empty() || !important.is_empty() {
        let tail = exceptions.len() + page.len();
        let body = limit - tail;
        let all: Vec<(&Rule, bool)> = blocks
            .iter()
            .map(|rule| (rule, false))
            .chain(important.iter().map(|rule| (rule, true)))
            .collect();
        for chunk in all.chunks(body) {
            let mut list: Vec<&Rule> = Vec::with_capacity(chunk.len() + tail);
            list.extend(chunk.iter().filter(|(_, i)| !*i).map(|(rule, _)| *rule));
            list.extend(exceptions.iter());
            list.extend(chunk.iter().filter(|(_, i)| *i).map(|(rule, _)| *rule));
            list.extend(page.iter());
            lists.push(list);
        }
    }

    let version = CONVERTER_VERSION.to_string();
    let lists = lists
        .into_iter()
        .map(|rules| {
            let mut json = String::with_capacity(rules.len() * 160 + 2);
            json.push('[');
            for (index, rule) in rules.iter().enumerate() {
                if index > 0 {
                    json.push_str(",\n");
                }
                rule.write(&mut json);
            }
            json.push(']');
            let hash = fnv(&[version.as_bytes(), b"\n", json.as_bytes()]);
            RuleList {
                id: format!("{RULE_LIST_PREFIX}{hash:016x}-{}", rules.len()),
                json,
                rules: rules.len(),
            }
        })
        .collect();

    Conversion {
        lists,
        sources: stats,
        exceptions_dropped: dropped,
    }
}

#[cfg(test)]
mod tests;
