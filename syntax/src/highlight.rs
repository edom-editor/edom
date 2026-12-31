//! Faces, and turning a highlight query's captures into faces on the lines of a range.

use std::ops::Range;
use std::sync::OnceLock;

use ropey::Rope;
use streaming_iterator::StreamingIterator;
use tree_sitter::{Node, Query, QueryCursor, TextProvider, Tree};

use crate::inline::Reading;
use crate::Language;

/// What a range of text is drawn as. The renderer gives each a colour of its theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Face {
    Keyword,
    String,
    Comment,
    Type,
    Function,
    Constant,
    Number,
    Operator,
    Punctuation,
    VariableBuiltin,
    Attribute,
    /// Headings of markup: Markdown, Typst, LaTeX sections.
    Heading,
    /// Built-in functions and macros (`println!`).
    Builtin,
    /// Escapes in strings (`\n`).
    Escape,
    /// Links and URLs in markup.
    Link,
    /// Code in markup: Markdown's and Typst's raw spans and blocks.
    Raw,
    /// Emphasised text in markup.
    Emphasis,
    /// Strong text in markup.
    Strong,
    /// Documentation comments and docstrings.
    Docstring,
    /// Fields and properties.
    Property,
}

impl Face {
    pub const ALL: [Face; 20] = [
        Face::Keyword,
        Face::String,
        Face::Comment,
        Face::Type,
        Face::Function,
        Face::Constant,
        Face::Number,
        Face::Operator,
        Face::Punctuation,
        Face::VariableBuiltin,
        Face::Attribute,
        Face::Heading,
        Face::Builtin,
        Face::Escape,
        Face::Link,
        Face::Raw,
        Face::Emphasis,
        Face::Strong,
        Face::Docstring,
        Face::Property,
    ];

    /// Index into [`Face::ALL`].
    pub fn index(self) -> usize {
        self as usize
    }

    pub fn name(self) -> &'static str {
        match self {
            Face::Keyword => "keyword",
            Face::String => "string",
            Face::Comment => "comment",
            Face::Type => "type",
            Face::Function => "function",
            Face::Constant => "constant",
            Face::Number => "number",
            Face::Operator => "operator",
            Face::Punctuation => "punctuation",
            Face::VariableBuiltin => "variable.builtin",
            Face::Attribute => "attribute",
            Face::Heading => "heading",
            Face::Builtin => "builtin",
            Face::Escape => "escape",
            Face::Link => "link",
            Face::Raw => "raw",
            Face::Emphasis => "emphasis",
            Face::Strong => "strong",
            Face::Docstring => "docstring",
            Face::Property => "property",
        }
    }
}

/// The face a capture name of a highlight query stands for. Queries name captures in
/// dotted families (`keyword.control`, `string.special`); a family is matched by its
/// longest prefix that has a face. `None` is the default face: a capture such as
/// `@variable` that is drawn as plain text and paints over what an outer node or an
/// earlier pattern gave it.
pub fn face_for_capture(name: &str) -> Option<Face> {
    let mut prefix = name;
    loop {
        if let Some(face) = exact(prefix) {
            return face;
        }
        let dot = prefix.rfind('.')?;
        prefix = &prefix[..dot];
    }
}

/// The face of one capture name exactly: `Some(None)` for a name that is known to be
/// plain text, `None` for a name that is not known.
fn exact(name: &str) -> Option<Option<Face>> {
    let face = match name {
        "keyword" | "conditional" | "repeat" | "include" | "exception" | "storageclass" | "tag"
        | "markup.list" => Face::Keyword,
        "string" | "character" => Face::String,
        "comment" => Face::Comment,
        "comment.documentation" | "string.documentation" => Face::Docstring,
        "type" | "constructor" | "module" | "namespace" | "type.builtin" => Face::Type,
        "function" | "method" | "function.method" => Face::Function,
        "function.builtin" | "function.macro" | "macro" => Face::Builtin,
        "constant"
        | "boolean"
        | "string.special.symbol"
        | "string.special"
        | "symbol"
        | "label" => Face::Constant,
        "escape" | "string.escape" | "constant.character.escape" => Face::Escape,
        "number" | "float" | "constant.numeric" | "number.float" => Face::Number,
        "operator" | "keyword.operator" => Face::Operator,
        "punctuation" => Face::Punctuation,
        "variable.builtin" | "variable.parameter.builtin" => Face::VariableBuiltin,
        "attribute" | "property.definition" | "decorator" | "annotation" => Face::Attribute,
        "markup.heading" | "text.title" | "title" => Face::Heading,
        "markup.link" | "markup.link.url" | "markup.link.label" | "text.uri" | "text.reference"
        | "string.special.url" => Face::Link,
        "markup.raw" | "text.literal" => Face::Raw,
        "markup.italic" | "text.emphasis" => Face::Emphasis,
        "markup.bold" | "text.strong" => Face::Strong,
        "property" | "field" | "variable.member" => Face::Property,
        "variable" | "parameter" | "variable.parameter" | "none" | "embedded" | "spell"
        | "nospell" | "markup" | "text" => return Some(None),
        _ => return None,
    };
    Some(Some(face))
}

/// A language's compiled highlight query, with the face of each of its captures.
pub(crate) struct Highlights {
    pub query: Query,
    faces: Vec<Option<Face>>,
    /// The language's second grammar, for the text inside some of its nodes (R59).
    inline: Option<Inline>,
}

/// A language's second grammar ([`Language::inline`]), its queries compiled.
pub(crate) struct Inline {
    pub grammar: tree_sitter::Language,
    /// Finds the nodes of the first grammar's tree whose text is this one's.
    nodes: Query,
    pub gaps: &'static str,
    pub query: Query,
    pub faces: Vec<Option<Face>>,
}

/// The face of each capture of `query`.
fn capture_faces(query: &Query) -> Vec<Option<Face>> {
    let names = query.capture_names().iter();
    names.map(|name| face_for_capture(name)).collect()
}

static HIGHLIGHTS: [OnceLock<Result<Highlights, String>>; Language::ALL.len()] =
    [const { OnceLock::new() }; Language::ALL.len()];

/// The compiled query of `language`, compiling it on first use. Compiling takes some
/// milliseconds, so the first parse of a language (on a background thread) does it.
pub(crate) fn highlights(language: Language) -> Result<&'static Highlights, &'static str> {
    HIGHLIGHTS[language.index()]
        .get_or_init(|| {
            let query = Query::new(&language.grammar(), &language.highlight_query())
                .map_err(|e| format!("{language}: {e}"))?;
            let faces = capture_faces(&query);
            let inline = match language.inline() {
                Some(inline) => {
                    let failed = |e| format!("{language}, inline: {e}");
                    let nodes = Query::new(&language.grammar(), inline.nodes).map_err(failed)?;
                    let query = Query::new(&inline.grammar, &inline.query).map_err(failed)?;
                    Some(Inline {
                        grammar: inline.grammar,
                        nodes,
                        gaps: inline.gaps,
                        faces: capture_faces(&query),
                        query,
                    })
                }
                None => None,
            };
            Ok(Highlights {
                query,
                faces,
                inline,
            })
        })
        .as_ref()
        .map_err(String::as_str)
}

/// The compiled query of `language` if it has been compiled; never compiles.
pub(crate) fn highlights_ready(language: Language) -> Option<&'static Highlights> {
    HIGHLIGHTS[language.index()].get()?.as_ref().ok()
}

/// A run of one face on one line: bytes `start..end` of the line, without its line break.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub face: Face,
}

/// No face (the default) in the per-byte map below.
const PLAIN: u8 = u8::MAX;

/// The spans of each line of `lines`, one list per line (empty past the end of the rope),
/// sorted and disjoint, from the captures of `highlights` over `tree`. Only the captures of
/// nodes that touch the lines are visited.
///
/// Where captures overlap, the innermost node wins; for one node, the last pattern of the
/// query that captures it wins, which is how tree-sitter's own highlighter (0.25) reads a
/// query.
/// A line of more characters than this is never queried for highlights (engine/syntax
/// R43) and is drawn without them (R44): `edom_core::wrap::LONG_ROWS` is this constant.
pub const LONG_LINE: usize = 4096;

// See spec/engine/syntax#R43.
/// [`highlight_lines_in`] over the runs of `lines` that are at most [`LONG_LINE`]
/// characters; a longer line is not queried and has no spans. So a call costs the bytes of
/// short lines and the captures over them, whatever the file.
pub(crate) fn highlight_lines(
    highlights: &'static Highlights,
    tree: &Tree,
    rope: &Rope,
    lines: Range<usize>,
    reading: &Reading<'_>,
) -> Vec<Vec<Span>> {
    let mut out = vec![Vec::new(); lines.len()];
    let last = rope.len_lines();
    let clamped = lines.start.min(last)..lines.end.min(last);
    let long = |line: usize| {
        let (from, to) = (rope.line_to_char(line), rope.line_to_char(line + 1));
        let ends_line = to > from && rope.char(to - 1) == '\n';
        to - from - usize::from(ends_line) > LONG_LINE
    };
    let mut run_start = clamped.start;
    for line in clamped.clone() {
        if long(line) {
            if run_start < line {
                let spans = highlight_lines_in(highlights, tree, rope, run_start..line, reading);
                for (i, s) in spans.into_iter().enumerate() {
                    out[run_start - lines.start + i] = s;
                }
            }
            run_start = line + 1;
        }
    }
    if run_start < clamped.end {
        let spans = highlight_lines_in(highlights, tree, rope, run_start..clamped.end, reading);
        for (i, s) in spans.into_iter().enumerate() {
            out[run_start - lines.start + i] = s;
        }
    }
    out
}

/// A face over bytes `start..end`, [`PLAIN`] for the default one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Mark {
    pub start: usize,
    pub end: usize,
    pub face: u8,
}

/// The captures of `query` over `tree` that reach into `range`, in the order they are
/// painted: outer nodes first and inner ones over them; for one node, later patterns over
/// earlier.
pub(crate) fn captures_in<I: AsRef<[u8]>>(
    query: &Query,
    faces: &[Option<Face>],
    tree: &Tree,
    text: impl TextProvider<I>,
    range: Range<usize>,
) -> Vec<Mark> {
    let mut found: Vec<(usize, Mark)> = Vec::new();
    let mut cursor = QueryCursor::new();
    cursor.set_byte_range(range.clone());
    let mut captures = cursor.captures(query, tree.root_node(), text);
    while let Some((m, index)) = captures.next() {
        let capture = m.captures[*index];
        let (start, end) = (capture.node.start_byte(), capture.node.end_byte());
        if start.max(range.start) < end.min(range.end) {
            let face = faces[capture.index as usize].map_or(PLAIN, |f| f as u8);
            found.push((m.pattern_index, Mark { start, end, face }));
        }
    }
    found.sort_by(|(p, x), (q, y)| {
        let place = x.start.cmp(&y.start).then(y.end.cmp(&x.end));
        place.then(p.cmp(q))
    });
    found.into_iter().map(|(_, mark)| mark).collect()
}

/// The spans of `lines`, every one of them queried.
fn highlight_lines_in(
    highlights: &'static Highlights,
    tree: &Tree,
    rope: &Rope,
    lines: Range<usize>,
    reading: &Reading<'_>,
) -> Vec<Vec<Span>> {
    let mut out = vec![Vec::new(); lines.len()];
    let last = rope.len_lines();
    let lines = lines.start.min(last)..lines.end.min(last);
    if lines.is_empty() {
        return out;
    }
    let start = rope.line_to_byte(lines.start);
    let end = rope.line_to_byte(lines.end);
    // One face per byte of the range.
    let mut faces = vec![PLAIN; end - start];
    let len = rope.len_bytes();
    let text = |node: Node<'_>| {
        let range = node.byte_range();
        let (a, b) = (range.start.min(len), range.end.min(len));
        rope.byte_slice(a..b.max(a)).chunks().map(str::as_bytes)
    };
    for mark in captures_in(&highlights.query, &highlights.faces, tree, text, start..end) {
        let (a, b) = (mark.start.max(start), mark.end.min(end));
        faces[a - start..b - start].fill(mark.face);
    }
    // See spec/engine/syntax#R59.
    if let Some(inline) = &highlights.inline {
        let mut cursor = QueryCursor::new();
        cursor.set_byte_range(start..end);
        let mut found = cursor.captures(&inline.nodes, tree.root_node(), text);
        while let Some((m, index)) = found.next() {
            let node = m.captures[*index].node;
            reading.paint(inline, node, rope, start, &mut faces);
        }
    }
    for (row, spans) in out.iter_mut().take(lines.len()).enumerate() {
        let line = lines.start + row;
        let line_start = rope.line_to_byte(line) - start;
        let mut line_end = rope.line_to_byte(line + 1) - start;
        // Without its line break.
        if line_end > line_start && rope.byte(start + line_end - 1) == b'\n' {
            line_end -= 1;
        }
        let bytes = &faces[line_start..line_end];
        let mut at = 0;
        while at < bytes.len() {
            let code = bytes[at];
            let run = bytes[at..].iter().take_while(|&&c| c == code).count();
            if code != PLAIN {
                spans.push(Span {
                    start: at,
                    end: at + run,
                    face: Face::ALL[code as usize],
                });
            }
            at += run;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: engine/syntax#R5
    #[test]
    fn the_faces_are_the_twenty_named_in_order() {
        let names: Vec<&str> = Face::ALL.iter().map(|f| f.name()).collect();
        assert_eq!(
            names,
            [
                "keyword",
                "string",
                "comment",
                "type",
                "function",
                "constant",
                "number",
                "operator",
                "punctuation",
                "variable.builtin",
                "attribute",
                "heading",
                "builtin",
                "escape",
                "link",
                "raw",
                "emphasis",
                "strong",
                "docstring",
                "property",
            ]
        );
        for (i, face) in Face::ALL.iter().enumerate() {
            assert_eq!(face.index(), i, "{face:?}");
        }
    }

    // spec: engine/syntax#R6
    #[test]
    fn capture_names_fall_back_to_their_family() {
        assert_eq!(face_for_capture("keyword"), Some(Face::Keyword));
        assert_eq!(
            face_for_capture("keyword.control.repeat"),
            Some(Face::Keyword)
        );
        assert_eq!(face_for_capture("keyword.operator"), Some(Face::Operator));
        assert_eq!(face_for_capture("string.special.url"), Some(Face::Link));
        assert_eq!(face_for_capture("string.escape"), Some(Face::Escape));
        assert_eq!(face_for_capture("markup.italic"), Some(Face::Emphasis));
        assert_eq!(
            face_for_capture("comment.documentation"),
            Some(Face::Docstring)
        );
        assert_eq!(face_for_capture("function.macro"), Some(Face::Builtin));
        assert_eq!(face_for_capture("property"), Some(Face::Property));
        assert_eq!(
            face_for_capture("constant.numeric.integer"),
            Some(Face::Number)
        );
        assert_eq!(face_for_capture("constant.builtin"), Some(Face::Constant));
        assert_eq!(
            face_for_capture("variable.builtin"),
            Some(Face::VariableBuiltin)
        );
        assert_eq!(face_for_capture("variable.parameter"), None);
        assert_eq!(
            face_for_capture("punctuation.bracket"),
            Some(Face::Punctuation)
        );
        assert_eq!(face_for_capture("markup.heading.1"), Some(Face::Heading));
        assert_eq!(face_for_capture("text.title"), Some(Face::Heading));
        assert_eq!(face_for_capture("something.unheard.of"), None);
    }

    // spec: engine/syntax#R4, engine/syntax#R7
    #[test]
    fn every_query_compiles() {
        for language in Language::ALL {
            if let Err(e) = highlights(language) {
                panic!("{e}");
            }
            assert!(highlights_ready(language).is_some());
        }
    }
}
