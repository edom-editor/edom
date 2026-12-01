//! HTML as faced text for a read-only buffer: edom's `shr` (what Emacs's
//! `shr-insert-document` does for a reader). Blocks go on lines of their own, paragraphs
//! with a blank line around them, list items with bullets or numbers, headings and code in
//! faces, whitespace collapsed outside `pre`. Scripts, styles, comments, SVG and templates
//! are left out; images show their `alt` text. What can be followed is recorded as targets
//! on runs of the text: a link to the web or to mail by itself, anything else by the
//! caller's [`Tags`] (edom's `shr-external-rendering-functions`), which marks the elements
//! it knows. This is a small reader of well-formed HTML, not an HTML5 parser
//! (spec/packages/model.md R77, R78).

/// The faces the text is drawn in: the syntax faces every theme has.
pub mod face {
    /// `h1` to `h6`.
    pub const HEADING: &str = "heading";
    /// `code` and `pre`.
    pub const CODE: &str = "string";
    /// A link.
    pub const LINK: &str = "function";
}

/// Rendered text: the text, faces and targets on runs of it (character offsets).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rendered<T> {
    pub text: String,
    pub faces: Vec<(usize, usize, &'static str)>,
    pub targets: Vec<(usize, usize, T)>,
}

impl<T> Default for Rendered<T> {
    fn default() -> Self {
        Self {
            text: String::new(),
            faces: Vec::new(),
            targets: Vec::new(),
        }
    }
}

impl<T> Rendered<T> {
    /// The target at character `pos`.
    pub fn target_at(&self, pos: usize) -> Option<&T> {
        self.targets
            .iter()
            .find(|(s, e, _)| *s <= pos && pos < *e)
            .map(|(_, _, t)| t)
    }

    /// The run of the target at `pos`.
    pub fn target_run(&self, pos: usize) -> Option<(usize, usize)> {
        self.targets
            .iter()
            .find(|(s, e, _)| *s <= pos && pos < *e)
            .map(|(s, e, _)| (*s, *e))
    }
}

/// How a caller's target meets the targets of what is inside its element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Inner {
    /// Both stay: the first found at a position is the one there.
    Keep,
    /// The element's target replaces those inside it.
    Replace,
    /// The element's target covers only what nothing inside covers already.
    Fill,
}

/// What the caller makes of an element: its target, the face of its text (under a
/// heading's or code's), and how it meets the targets inside.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mark<T> {
    pub target: T,
    pub face: Option<&'static str>,
    pub inner: Inner,
}

impl<T> Mark<T> {
    /// `target` in `face`, keeping what is inside.
    pub fn new(target: T, face: Option<&'static str>) -> Self {
        Self {
            target,
            face,
            inner: Inner::Keep,
        }
    }

    /// The same, meeting what is inside as `inner` says.
    pub fn inner(mut self, inner: Inner) -> Self {
        self.inner = inner;
        self
    }
}

/// An element as [`Tags::tag`] sees it: its name, its attributes, and what is inside.
pub struct Element<'a> {
    name: &'a str,
    attrs: &'a [(String, String)],
    content: &'a [Token],
}

impl<'a> Element<'a> {
    /// The tag's name, in lower case.
    pub fn name(&self) -> &'a str {
        self.name
    }

    /// The value of the attribute `name` (in lower case), decoded.
    pub fn attr(&self, name: &str) -> Option<&'a str> {
        attr(self.attrs, name)
    }

    /// Whether `class` is one of the element's classes.
    pub fn has_class(&self, class: &str) -> bool {
        self.attr("class")
            .is_some_and(|c| c.split_whitespace().any(|c| c == class))
    }

    /// The element's text, with its whitespace collapsed and trimmed.
    pub fn text(&self) -> String {
        inner_text(self.content)
    }

    /// The value of the attribute `attr` of the first element named `name` inside this
    /// one that has it.
    pub fn find(&self, name: &str, attr_name: &str) -> Option<&'a str> {
        let mut depth = 0usize;
        for token in self.content {
            match token {
                Token::Open {
                    name: n,
                    attrs,
                    closed,
                } => {
                    if n == name {
                        if let Some(v) = attr(attrs, attr_name) {
                            return Some(v);
                        }
                    }
                    if !closed && !is_void(n) {
                        depth += 1;
                    }
                }
                Token::Close(_) => {
                    if depth == 0 {
                        return None;
                    }
                    depth -= 1;
                }
                Token::Text(_) => {}
            }
        }
        None
    }
}

/// The caller's part of a rendering: what its targets are and which elements lead to one.
pub trait Tags {
    type Target: Clone;

    /// The mark of `element`, asked for each element that can hold text. An `a` this
    /// leaves unmarked is a link when its `href` opens anywhere ([`Tags::url`]).
    fn tag(&mut self, element: &Element<'_>) -> Option<Mark<Self::Target>> {
        let _ = element;
        None
    }

    /// The target of a link to the web or to mail.
    fn url(&mut self, href: &str) -> Self::Target;
}

/// Only links to the web and to mail, as their `href`s.
pub struct Links;

impl Tags for Links {
    type Target = String;

    fn url(&mut self, href: &str) -> String {
        href.to_owned()
    }
}

/// Whether a link to `href` opens anywhere: `http`, `https` and `mailto` do; `file:`,
/// `javascript:` and apps' schemes stay plain text.
pub fn opens(href: &str) -> bool {
    let lower = href.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:")
}

/// A piece of the HTML: a start tag, an end tag or text (decoded).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Open {
        name: String,
        attrs: Vec<(String, String)>,
        closed: bool,
    },
    Close(String),
    Text(String),
}

/// Decode the character references of `s`.
pub fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let end = rest[1..].find(|c: char| c == ';' || c == '&' || c.is_whitespace());
        let decoded = end
            .filter(|e| rest.as_bytes()[1 + e] == b';')
            .and_then(|e| {
                let name = &rest[1..=e];
                let c = match name {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    "nbsp" => Some('\u{a0}'),
                    _ => name.strip_prefix('#').and_then(|n| {
                        let code = match n.strip_prefix(['x', 'X']) {
                            Some(hex) => u32::from_str_radix(hex, 16).ok(),
                            None => n.parse().ok(),
                        };
                        code.and_then(char::from_u32)
                    }),
                }?;
                Some((c, e + 2))
            });
        match decoded {
            Some((c, len)) => {
                out.push(c);
                rest = &rest[len..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn tokenize(html: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut rest = html;
    while !rest.is_empty() {
        let Some(lt) = rest.find('<') else {
            tokens.push(Token::Text(unescape(rest)));
            break;
        };
        if lt > 0 {
            tokens.push(Token::Text(unescape(&rest[..lt])));
        }
        rest = &rest[lt..];
        if let Some(comment) = rest.strip_prefix("<!--") {
            rest = comment.find("-->").map_or("", |e| &comment[e + 3..]);
            continue;
        }
        if rest.starts_with("<!") || rest.starts_with("<?") {
            rest = rest.find('>').map_or("", |e| &rest[e + 1..]);
            continue;
        }
        let Some(gt) = tag_end(rest) else {
            tokens.push(Token::Text(unescape(rest)));
            break;
        };
        let inner = &rest[1..gt];
        rest = &rest[gt + 1..];
        if let Some(name) = inner.strip_prefix('/') {
            tokens.push(Token::Close(name.trim().to_ascii_lowercase()));
            continue;
        }
        let closed = inner.ends_with('/');
        let inner = inner.trim_end_matches('/');
        let name_end = inner
            .find(|c: char| c.is_whitespace())
            .unwrap_or(inner.len());
        let name = inner[..name_end].to_ascii_lowercase();
        let attrs = attributes(&inner[name_end..]);
        // The text of these is not markup: skip to their end tag.
        if matches!(name.as_str(), "script" | "style") && !closed {
            let end = format!("</{name}");
            let at = rest.to_ascii_lowercase().find(&end);
            rest = at.map_or("", |at| {
                let after = &rest[at..];
                after.find('>').map_or("", |e| &after[e + 1..])
            });
            continue;
        }
        tokens.push(Token::Open {
            name,
            attrs,
            closed,
        });
    }
    tokens
}

/// Where the tag at the start of `s` ends (its `>`), past quoted attribute values.
fn tag_end(s: &str) -> Option<usize> {
    let mut quote = None;
    for (i, c) in s.char_indices().skip(1) {
        match (quote, c) {
            (None, '"' | '\'') => quote = Some(c),
            (Some(q), c) if c == q => quote = None,
            (None, '>') => return Some(i),
            _ => {}
        }
    }
    None
}

fn attributes(s: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = s.trim_start();
    while !rest.is_empty() {
        let end = rest
            .find(|c: char| c == '=' || c.is_whitespace())
            .unwrap_or(rest.len());
        let name = rest[..end].to_ascii_lowercase();
        rest = rest[end..].trim_start();
        let value = if let Some(after) = rest.strip_prefix('=') {
            let after = after.trim_start();
            match after.chars().next() {
                Some(q @ ('"' | '\'')) => {
                    let body = &after[1..];
                    let close = body.find(q).unwrap_or(body.len());
                    rest = body.get(close + 1..).unwrap_or("");
                    unescape(&body[..close])
                }
                _ => {
                    let close = after.find(char::is_whitespace).unwrap_or(after.len());
                    rest = &after[close..];
                    unescape(&after[..close])
                }
            }
        } else {
            String::new()
        };
        if !name.is_empty() {
            out.push((name, value));
        }
        rest = rest.trim_start();
    }
    out
}

fn is_block(name: &str) -> bool {
    matches!(
        name,
        "p" | "div"
            | "section"
            | "article"
            | "header"
            | "footer"
            | "main"
            | "nav"
            | "aside"
            | "ul"
            | "ol"
            | "li"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "pre"
            | "blockquote"
            | "details"
            | "summary"
            | "table"
            | "tr"
            | "figure"
            | "figcaption"
            | "dl"
            | "dt"
            | "dd"
            | "hr"
    )
}

/// Blocks with a blank line around them.
fn is_paragraph(name: &str) -> bool {
    matches!(
        name,
        "p" | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "pre"
            | "blockquote"
            | "ul"
            | "ol"
            | "table"
    )
}

fn is_void(name: &str) -> bool {
    matches!(
        name,
        "br" | "hr"
            | "img"
            | "input"
            | "meta"
            | "link"
            | "col"
            | "area"
            | "base"
            | "source"
            | "wbr"
    )
}

struct Open<T> {
    name: String,
    start: usize,
    mark: Option<(T, Inner)>,
    face: Option<&'static str>,
    /// For `ol`, the next number.
    counter: usize,
}

struct Writer<T> {
    out: Rendered<T>,
    chars: usize,
    /// Newlines owed before the next text.
    breaks: usize,
    /// A space owed before the next text.
    space: bool,
    /// Something to write before the next text: a list item's bullet.
    prefix: String,
    pre: usize,
    at_start: bool,
}

impl<T> Writer<T> {
    fn trailing_newlines(&self) -> usize {
        self.out
            .text
            .chars()
            .rev()
            .take_while(|c| *c == '\n')
            .count()
    }

    fn push_raw(&mut self, s: &str) {
        self.out.text.push_str(s);
        self.chars += s.chars().count();
    }

    fn block(&mut self, lines: usize) {
        if !self.at_start {
            self.breaks = self.breaks.max(lines);
        }
        self.space = false;
    }

    fn text(&mut self, text: &str) {
        if self.pre > 0 {
            self.flush();
            self.push_raw(text);
            return;
        }
        let words = text.split([' ', '\t', '\n', '\r']);
        let leading = text.starts_with([' ', '\t', '\n', '\r']);
        let trailing = text.ends_with([' ', '\t', '\n', '\r']);
        if leading {
            self.space = true;
        }
        let mut first = true;
        for word in words {
            if word.is_empty() {
                continue;
            }
            if !first {
                self.space = true;
            }
            first = false;
            self.flush();
            self.push_raw(word);
        }
        if trailing && !first {
            self.space = true;
        }
    }

    /// Write what is owed before text.
    fn flush(&mut self) {
        if self.breaks > 0 {
            let have = self.trailing_newlines();
            for _ in have..self.breaks {
                self.push_raw("\n");
            }
            self.breaks = 0;
            self.space = false;
        }
        if !self.prefix.is_empty() {
            let prefix = std::mem::take(&mut self.prefix);
            self.push_raw(&prefix);
            self.space = false;
        }
        if self.space && !self.at_start && !self.out.text.ends_with(['\n', ' ']) {
            self.push_raw(" ");
        }
        self.space = false;
        self.at_start = false;
    }
}

fn attr<'a>(attrs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, v)| v.as_str())
}

/// Render `html`, its targets as `tags` makes them.
pub fn render<S: Tags>(html: &str, tags: &mut S) -> Rendered<S::Target> {
    let tokens = tokenize(html);
    let mut w = Writer {
        out: Rendered::default(),
        chars: 0,
        breaks: 0,
        space: false,
        prefix: String::new(),
        pre: 0,
        at_start: true,
    };
    let mut stack: Vec<Open<S::Target>> = Vec::new();
    // Depth inside an element that is left out (`svg`, `template`).
    let mut skip = 0usize;
    for (i, token) in tokens.iter().enumerate() {
        match token {
            Token::Text(text) => {
                if skip == 0 {
                    w.text(text);
                }
            }
            Token::Open {
                name,
                attrs,
                closed,
            } => {
                if skip > 0 {
                    if !closed && !is_void(name) {
                        skip += 1;
                    }
                    continue;
                }
                if name == "svg" || name == "template" {
                    if !closed {
                        skip = 1;
                    }
                    continue;
                }
                if name == "br" {
                    w.flush();
                    w.push_raw("\n");
                    continue;
                }
                if name == "img" {
                    if let Some(alt) = attr(attrs, "alt").filter(|a| !a.is_empty()) {
                        w.text(&format!("[{alt}]"));
                    }
                    continue;
                }
                if name == "hr" {
                    w.block(1);
                    w.flush();
                    w.push_raw("—————");
                    w.block(1);
                    continue;
                }
                if is_block(name) {
                    w.block(if is_paragraph(name) { 2 } else { 1 });
                }
                if name == "li" {
                    let depth = stack
                        .iter()
                        .filter(|o| o.name == "ul" || o.name == "ol")
                        .count();
                    let indent = "  ".repeat(depth.saturating_sub(1));
                    let bullet = match stack
                        .iter_mut()
                        .rev()
                        .find(|o| o.name == "ul" || o.name == "ol")
                    {
                        Some(list) if list.name == "ol" => {
                            list.counter += 1;
                            format!("{}. ", list.counter)
                        }
                        _ => "• ".to_owned(),
                    };
                    w.prefix = format!("{indent}{bullet}");
                }
                if name == "pre" {
                    w.pre += 1;
                }
                if *closed || is_void(name) {
                    continue;
                }
                let element = Element {
                    name,
                    attrs,
                    content: &tokens[i + 1..],
                };
                let mark = tags.tag(&element).or_else(|| {
                    (name == "a")
                        .then(|| element.attr("href").filter(|h| opens(h)))
                        .flatten()
                        .map(|h| Mark::new(tags.url(h), Some(face::LINK)))
                });
                let face = match name.as_str() {
                    "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => Some(face::HEADING),
                    "code" | "pre" => Some(face::CODE),
                    _ => mark.as_ref().and_then(|m| m.face),
                };
                // Text starts after what is owed, so a run starts where its text does.
                if mark.is_some() || face.is_some() {
                    w.flush();
                }
                stack.push(Open {
                    name: name.clone(),
                    start: w.chars,
                    mark: mark.map(|m| (m.target, m.inner)),
                    face,
                    counter: 0,
                });
            }
            Token::Close(name) => {
                if skip > 0 {
                    skip -= 1;
                    continue;
                }
                let Some(at) = stack.iter().rposition(|o| o.name == *name) else {
                    continue;
                };
                // Close what was left open inside, too.
                while stack.len() > at {
                    let open = stack.pop().expect("in range");
                    close(&mut w, open);
                }
            }
        }
    }
    while let Some(open) = stack.pop() {
        close(&mut w, open);
    }
    let mut out = w.out;
    while out.text.ends_with('\n') {
        out.text.pop();
    }
    let len = out.text.chars().count();
    out.faces.retain(|(s, e, _)| s < e);
    for (_, e, _) in &mut out.faces {
        *e = (*e).min(len);
    }
    for (_, e, _) in &mut out.targets {
        *e = (*e).min(len);
    }
    out.targets.retain(|(s, e, _)| s < e);
    out
}

fn close<T: Clone>(w: &mut Writer<T>, open: Open<T>) {
    let end = w.chars;
    if open.name == "pre" {
        w.pre = w.pre.saturating_sub(1);
    }
    if let Some(face) = open.face {
        if open.start < end {
            w.out.faces.push((open.start, end, face));
        }
    }
    match open.mark {
        Some((target, Inner::Keep)) if open.start < end => {
            w.out.targets.push((open.start, end, target));
        }
        Some((target, Inner::Replace)) if open.start < end => {
            w.out
                .targets
                .retain(|(s, e, _)| !(*s >= open.start && *e <= end));
            w.out.targets.push((open.start, end, target));
        }
        Some((target, Inner::Fill)) => {
            let mut covered: Vec<(usize, usize)> = w
                .out
                .targets
                .iter()
                .filter(|(s, e, _)| *e > open.start && *s < end)
                .map(|(s, e, _)| (*s, *e))
                .collect();
            covered.sort_unstable();
            let mut pos = open.start;
            for (s, e) in covered {
                if s > pos {
                    w.out.targets.push((pos, s, target.clone()));
                }
                pos = pos.max(e);
            }
            if pos < end {
                w.out.targets.push((pos, end, target));
            }
        }
        _ => {}
    }
    if is_block(&open.name) {
        w.block(if is_paragraph(&open.name) { 2 } else { 1 });
    }
}

/// The text up to the end of the element whose content `tokens` starts with, trimmed.
fn inner_text(tokens: &[Token]) -> String {
    let mut depth = 0usize;
    let mut out = String::new();
    for token in tokens {
        match token {
            Token::Text(t) => out.push_str(t),
            Token::Open { name, closed, .. } if !closed && !is_void(name) => depth += 1,
            Token::Close(_) => {
                if depth == 0 {
                    break;
                }
                depth -= 1;
            }
            Token::Open { .. } => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The text of each target, with the target.
    fn targets<T: Clone>(r: &Rendered<T>) -> Vec<(String, T)> {
        r.targets
            .iter()
            .map(|(s, e, t)| (r.text.chars().skip(*s).take(e - s).collect(), t.clone()))
            .collect()
    }

    fn face_text(r: &Rendered<String>, face: &str) -> Vec<String> {
        r.faces
            .iter()
            .filter(|f| f.2 == face)
            .map(|(s, e, _)| r.text.chars().skip(*s).take(e - s).collect())
            .collect()
    }

    // spec: packages/model#R77
    #[test]
    fn blocks_lists_and_pre_are_laid_out_and_markup_is_decoded() {
        let r = render(
            "<h1>Title</h1><p>one\n   two <b>three</b></p><!-- gone --><p>&amp; &lt;b&gt; \
             &#955;&#x3bb; &bogus; a&b<script>x < y</script><style>p{}</style>\
             <svg><g>no</g></svg><template><p>no</p></template></p>\
             <pre>a\n  <code>b</code></pre><ol><li>x</li><li>y<ul><li>z</li></ul></li></ol>\
             <p>line<br>break <img src=\"i.png\" alt=\"pic\"> <img src=\"j.png\"></p><hr><p>end</p>\n\n",
            &mut Links,
        );
        assert_eq!(
            r.text,
            "Title\n\n\
             one two three\n\n\
             & <b> λλ &bogus; a&b\n\n\
             a\n  b\n\n\
             1. x\n2. y\n\n  • z\n\n\
             line\nbreak [pic]\n\n\
             —————\n\n\
             end"
        );
        assert_eq!(face_text(&r, face::HEADING), ["Title"]);
        assert_eq!(face_text(&r, face::CODE), ["b", "a\n  b"]);
        assert!(r.targets.is_empty());
    }

    // spec: packages/model#R78
    #[test]
    fn only_web_and_mail_links_are_targets_by_themselves() {
        let html = "<p><a href=\"https://a.test/\">web</a> <a href='HTTP://b.test/'>caps</a> \
                    <a href=\"mailto:x@y.test\">mail</a> <a href=\"file:///etc/passwd\">file</a> \
                    <a href=\"javascript://x%0aalert(1)\">js</a> <a href=\"zoommtg://j\">app</a> \
                    <a>none</a></p>";
        let r = render(html, &mut Links);
        assert_eq!(
            targets(&r),
            [
                ("web".to_owned(), "https://a.test/".to_owned()),
                ("caps".to_owned(), "HTTP://b.test/".to_owned()),
                ("mail".to_owned(), "mailto:x@y.test".to_owned()),
            ]
        );
        assert_eq!(face_text(&r, face::LINK), ["web", "caps", "mail"]);
        assert_eq!(r.target_at(1), Some(&"https://a.test/".to_owned()));
        assert_eq!(r.target_run(2), Some((0, 3)));
        assert_eq!(r.target_at(3), None);
    }

    /// Marks by `class`: `keep` and the link's own target, `replace` over what is inside,
    /// `fill` around it.
    struct Classes;

    impl Tags for Classes {
        type Target = String;

        fn tag(&mut self, e: &Element<'_>) -> Option<Mark<String>> {
            if e.name() == "a" && e.attr("data-id").is_some() {
                return Some(Mark::new(format!("id:{}", e.attr("data-id")?), None));
            }
            if e.has_class("keep") {
                return Some(Mark::new(format!("keep:{}", e.text()), Some("bold")));
            }
            if e.has_class("replace") {
                let id = e.find("a", "data-id").unwrap_or("-");
                return Some(Mark::new(format!("replace:{id}"), None).inner(Inner::Replace));
            }
            if e.has_class("fill") {
                return Some(Mark::new("fill".to_owned(), None).inner(Inner::Fill));
            }
            None
        }

        fn url(&mut self, href: &str) -> String {
            format!("url:{href}")
        }
    }

    // spec: packages/model#R78
    #[test]
    fn a_callers_marks_come_first_and_meet_the_targets_inside() {
        let r = render(
            "<p><a data-id=\"x\" href=\"https://a.test/\">mine</a> \
             <span class=\"x keep\">  kept   text </span></p>\
             <p><span class=\"replace\">by <a data-id=\"ada\">Ada</a></span></p>\
             <div class=\"fill\">before <a href=\"https://b.test/\">link</a> after</div>",
            &mut Classes,
        );
        assert_eq!(
            targets(&r),
            [
                ("mine".to_owned(), "id:x".to_owned()),
                ("kept text".to_owned(), "keep:kept text".to_owned()),
                ("by Ada".to_owned(), "replace:ada".to_owned()),
                ("link".to_owned(), "url:https://b.test/".to_owned()),
                ("before ".to_owned(), "fill".to_owned()),
                (" after".to_owned(), "fill".to_owned()),
            ]
        );
        let faces: Vec<&str> = r.faces.iter().map(|f| f.2).collect();
        assert_eq!(faces, ["bold", face::LINK]);
    }
}
