//! Breadcrumbs: the named definitions around a place in the text, outermost first, for the
//! mode line (`impl Editor › fn terminal_wheel`).
//!
//! From the smallest node at the place, up to the root, each node of a kind that names a
//! definition in its language gives one crumb: a word for the kind where the language
//! writes one (`fn`, `impl`, `struct`) and the name. The walk is as long as the tree is
//! deep, and [`crate::Syntax::crumbs`] keeps the last answer until the tree or the place
//! changes, so a frame that moves nothing costs a comparison.

use ropey::Rope;
use tree_sitter::{Node, Tree};

use crate::Language;

/// At most this many characters of one crumb; a longer one ends in `…`.
pub const CRUMB_MAX: usize = 40;

/// At most this many crumbs, the innermost when there are more (R45).
pub const CRUMBS_MAX: usize = 64;

// See spec/engine/syntax#R45.
/// The nodes from the root down to the smallest one at `byte` (as
/// `descendant_for_byte_range(byte, byte)` finds it), found going down once with a tree
/// cursor: O(depth times the children passed), not the O(depth squared) of climbing with
/// `Node::parent`.
fn path_to(tree: &Tree, byte: usize) -> Vec<Node<'_>> {
    let mut cursor = tree.root_node().walk();
    let mut path = vec![cursor.node()];
    'down: while cursor.goto_first_child() {
        loop {
            let node = cursor.node();
            if node.start_byte() > byte {
                break;
            }
            if node.end_byte() > byte {
                path.push(node);
                continue 'down;
            }
            if !cursor.goto_next_sibling() {
                break;
            }
        }
        break;
    }
    path
}

/// The text of `node`, on one line with its runs of blanks made one space. Only its start
/// is read: a crumb is cut to [`CRUMB_MAX`] anyway.
fn text_of(node: Node<'_>, rope: &Rope) -> String {
    let start = node.start_byte();
    let end = node
        .end_byte()
        .min(rope.len_bytes())
        .min(start.saturating_add(8 * CRUMB_MAX));
    if start >= end {
        return String::new();
    }
    // The end may fall inside a character; then up to the one before.
    let end = rope.char_to_byte(rope.byte_to_char(end));
    if start >= end {
        return String::new();
    }
    // See spec/engine/syntax#R46.
    // Format characters go and control characters are spaces before the runs of blanks
    // are made one: a name in the file cannot reorder or hide the mode line's text.
    let raw: String = rope
        .byte_slice(start..end)
        .chars()
        .filter(|c| !crate::hides_text(*c))
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let mut out = String::new();
    for word in raw.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

/// `label` cut to [`CRUMB_MAX`] characters, the last of them `…`.
fn cut(label: String) -> String {
    if label.chars().count() <= CRUMB_MAX {
        return label;
    }
    let mut out: String = label.chars().take(CRUMB_MAX - 1).collect();
    out.push('\u{2026}');
    out
}

fn field_text(node: Node<'_>, field: &str, rope: &Rope) -> Option<String> {
    node.child_by_field_name(field)
        .map(|n| text_of(n, rope))
        .filter(|t| !t.is_empty())
}

/// The first named child of `node` of kind `kind`.
fn child_of_kind<'t>(node: Node<'t>, kind: &str) -> Option<Node<'t>> {
    let mut cursor = node.walk();
    let found = node.named_children(&mut cursor).find(|c| c.kind() == kind);
    found
}

fn child_text(node: Node<'_>, kind: &str, rope: &Rope) -> Option<String> {
    child_of_kind(node, kind)
        .map(|n| text_of(n, rope))
        .filter(|t| !t.is_empty())
}

/// `word name`.
fn labelled(word: &str, name: Option<String>) -> Option<String> {
    name.map(|name| format!("{word} {name}"))
}

fn rust(node: Node<'_>, rope: &Rope) -> Option<String> {
    let name = || field_text(node, "name", rope);
    match node.kind() {
        "function_item" | "function_signature_item" => labelled("fn", name()),
        "impl_item" => {
            let ty = field_text(node, "type", rope)?;
            Some(match field_text(node, "trait", rope) {
                Some(tr) => format!("impl {tr} for {ty}"),
                None => format!("impl {ty}"),
            })
        }
        "struct_item" => labelled("struct", name()),
        "enum_item" => labelled("enum", name()),
        "union_item" => labelled("union", name()),
        "trait_item" => labelled("trait", name()),
        "mod_item" => labelled("mod", name()),
        "macro_definition" => labelled("macro", name()),
        _ => None,
    }
}

fn python(node: Node<'_>, rope: &Rope) -> Option<String> {
    match node.kind() {
        "function_definition" => labelled("def", field_text(node, "name", rope)),
        "class_definition" => labelled("class", field_text(node, "name", rope)),
        _ => None,
    }
}

fn agda(node: Node<'_>, rope: &Rope) -> Option<String> {
    match node.kind() {
        "module" => labelled("module", child_text(node, "module_name", rope)),
        "record" => labelled("record", child_text(node, "record_name", rope)),
        "data" => labelled("data", child_text(node, "data_name", rope)),
        // A definition by clauses: the name its left-hand side starts with.
        "function" => {
            let lhs = child_of_kind(node, "lhs")?;
            let mut cursor = lhs.walk();
            let first = lhs.named_children(&mut cursor).next();
            first.map(|n| text_of(n, rope)).filter(|t| !t.is_empty())
        }
        _ => None,
    }
}

/// A heading's text without its marks (`= Intro` is `Intro`).
fn heading(text: &str) -> Option<String> {
    let text = text.trim_start_matches(['=', '#']).trim();
    (!text.is_empty()).then(|| text.to_owned())
}

fn typst(node: Node<'_>, rope: &Rope) -> Option<String> {
    match node.kind() {
        "section" => child_text(node, "heading", rope).and_then(|h| heading(&h)),
        _ => None,
    }
}

fn markdown(node: Node<'_>, rope: &Rope) -> Option<String> {
    match node.kind() {
        "section" => {
            // The first ATX heading, else the first setext one, in one pass over the
            // children: the section before the first heading holds all the blocks of a
            // file without ATX headings, thousands of them (EN-0014).
            let mut cursor = node.walk();
            let mut setext = None;
            let mut atx = None;
            for child in node.named_children(&mut cursor) {
                match child.kind() {
                    "atx_heading" => {
                        atx = Some(child);
                        break;
                    }
                    "setext_heading" if setext.is_none() => setext = Some(child),
                    _ => {}
                }
            }
            let heading = atx.or(setext)?;
            field_text(heading, "heading_content", rope).and_then(|h| self::heading(&h))
        }
        _ => None,
    }
}

fn nix(node: Node<'_>, rope: &Rope) -> Option<String> {
    match node.kind() {
        "binding" => field_text(node, "attrpath", rope),
        _ => None,
    }
}

fn elisp(node: Node<'_>, rope: &Rope) -> Option<String> {
    match node.kind() {
        "function_definition" | "macro_definition" => field_text(node, "name", rope),
        _ => None,
    }
}

fn bash(node: Node<'_>, rope: &Rope) -> Option<String> {
    match node.kind() {
        "function_definition" => field_text(node, "name", rope),
        _ => None,
    }
}

/// The crumb `node` gives in `language`, if it names a definition.
fn crumb(language: Language, node: Node<'_>, rope: &Rope) -> Option<String> {
    match language {
        Language::Rust => rust(node, rope),
        Language::Python => python(node, rope),
        Language::Agda => agda(node, rope),
        Language::Typst => typst(node, rope),
        Language::Markdown => markdown(node, rope),
        Language::Nix => nix(node, rope),
        Language::Elisp => elisp(node, rope),
        Language::Bash => bash(node, rope),
        _ => None,
    }
}

/// Whether breadcrumbs are found for `language`: whether its grammar has nodes that name
/// definitions.
pub fn has_crumbs(language: Language) -> bool {
    matches!(
        language,
        Language::Rust
            | Language::Python
            | Language::Agda
            | Language::Typst
            | Language::Markdown
            | Language::Nix
            | Language::Elisp
            | Language::Bash
    )
}

/// The crumbs around byte `byte` of `rope` in `tree`, outermost first.
pub(crate) fn crumbs(language: Language, tree: &Tree, rope: &Rope, byte: usize) -> Vec<String> {
    crumb_places(language, tree, rope, byte)
        .into_iter()
        .map(|(label, _)| label)
        .collect()
}

/// [`crumbs`] with the byte each definition starts at, for a jump to it.
pub(crate) fn crumb_places(
    language: Language,
    tree: &Tree,
    rope: &Rope,
    byte: usize,
) -> Vec<(String, usize)> {
    if !has_crumbs(language) {
        return Vec::new();
    }
    let byte = byte.min(rope.len_bytes());
    let mut found = Vec::new();
    // Innermost first, at most CRUMBS_MAX of them.
    for node in path_to(tree, byte).into_iter().rev() {
        if found.len() == CRUMBS_MAX {
            break;
        }
        if let Some(label) = crumb(language, node, rope) {
            found.push((cut(label), node.start_byte()));
        }
    }
    // An Agda file's top-level module is a header, not around what follows it.
    if language == Language::Agda {
        let root = tree.root_node();
        let mut cursor = root.walk();
        let header = root
            .named_children(&mut cursor)
            .filter(|n| n.kind() == "module" && n.start_byte() <= byte)
            .last();
        if let Some(module) = header {
            if let Some(label) = agda(module, rope) {
                if found.last().map(|(last, _)| last) != Some(&label) {
                    found.push((cut(label), module.start_byte()));
                }
            }
        }
    }
    found.reverse();
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tree of `text`, parsed directly: through `Syntax` the first parse of a language
    /// compiles its highlight query, which the tests in `tests.rs` expect to happen on a
    /// thread of their own.
    fn tree(language: Language, text: &str) -> Tree {
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&language.grammar()).unwrap();
        parser.parse(text, None).unwrap()
    }

    /// The crumbs at the first occurrence of `marker` in `text`.
    fn at(language: Language, text: &str, marker: &str) -> Vec<String> {
        let rope = Rope::from_str(text);
        let byte = text.find(marker).expect(marker);
        crumbs(language, &tree(language, text), &rope, byte)
    }

    #[test]
    #[ignore = "prints trees, for writing the rules"]
    fn print_trees() {
        for (language, text) in [
            (Language::Agda, AGDA),
            (Language::Typst, TYPST),
            (Language::Markdown, MARKDOWN),
        ] {
            eprintln!("{}", tree(language, text).root_node().to_sexp());
        }
    }

    const RUST: &str = "mod editor {\n    struct Editor;\n    impl Editor {\n        \
        fn terminal_wheel(&self) {\n            let x = 1;\n        }\n    }\n    \
        impl Clone for Editor {\n        fn clone(&self) -> Self { todo!() }\n    }\n}\n";

    const AGDA: &str = "module Everything where\n\nrecord R : Set where\n  field\n    \
        x : Nat\n\nf : Nat -> Nat\nf zero = zero\nf (suc n) = n\n";

    const TYPST: &str = "= Intro\n\nSome text.\n\n== Details\n\nMore text here.\n";

    const MARKDOWN: &str = "# One\n\n## Two\n\ntext\n";

    // spec: engine/syntax#R30
    #[test]
    fn rust_crumbs_name_the_items_around_a_place() {
        assert_eq!(
            at(Language::Rust, RUST, "let x"),
            ["mod editor", "impl Editor", "fn terminal_wheel"]
        );
        assert_eq!(
            at(Language::Rust, RUST, "todo"),
            ["mod editor", "impl Clone for Editor", "fn clone"]
        );
        assert_eq!(
            at(Language::Rust, RUST, "struct"),
            ["mod editor", "struct Editor"]
        );
        assert!(at(Language::Rust, "let a = 1;\n", "a").is_empty());
    }

    // spec: engine/syntax#R31
    #[test]
    fn each_crumb_starts_where_its_definition_does() {
        let rope = Rope::from_str(RUST);
        let byte = RUST.find("let x").unwrap();
        let places = crumb_places(Language::Rust, &tree(Language::Rust, RUST), &rope, byte);
        let starts: Vec<usize> = places.iter().map(|(_, start)| *start).collect();
        assert_eq!(
            starts,
            [
                0,
                RUST.find("impl Editor").unwrap(),
                RUST.find("fn terminal_wheel").unwrap()
            ]
        );
    }

    // spec: engine/syntax#R30
    #[test]
    fn agda_typst_and_markdown_crumbs() {
        assert_eq!(
            at(Language::Agda, AGDA, "x : Nat"),
            ["module Everything", "record R"]
        );
        assert_eq!(
            at(Language::Agda, AGDA, "(suc n)"),
            ["module Everything", "f"]
        );
        assert_eq!(at(Language::Typst, TYPST, "More"), ["Intro", "Details"]);
        assert_eq!(at(Language::Typst, TYPST, "Some"), ["Intro"]);
        assert_eq!(at(Language::Markdown, MARKDOWN, "text"), ["One", "Two"]);
    }

    /// Before the first ATX heading the blocks are one section whose crumb is its first
    /// setext heading, if it has one (EN-0014: found in one pass, as the two scans did).
    // spec: engine/syntax#R30
    #[test]
    fn markdown_before_the_first_atx_heading() {
        let text = "intro\n\nTitle\n=====\n\nbody\n\nOther\n-----\n\nmore\n\n# One\n\ntext two\n";
        assert_eq!(at(Language::Markdown, text, "intro"), ["Title"]);
        assert_eq!(at(Language::Markdown, text, "more"), ["Title"]);
        assert_eq!(at(Language::Markdown, text, "text two"), ["One"]);
        let plain = "one\n\ntwo\n\nthree\n".repeat(50);
        assert!(at(Language::Markdown, &plain, "three").is_empty());
    }

    // spec: engine/syntax#R30
    #[test]
    fn a_long_crumb_is_cut() {
        let long = format!("fn {}() {{ 1 }}\n", "a".repeat(80));
        let crumbs = at(Language::Rust, &long, "1");
        assert_eq!(crumbs[0].chars().count(), CRUMB_MAX);
        assert!(crumbs[0].ends_with('\u{2026}'));
    }

    // spec: engine/syntax#R45
    #[test]
    fn crumbs_are_found_going_down_once_and_at_most_sixty_four() {
        let depth = 300;
        let mut text = String::new();
        for i in 0..depth {
            text.push_str(&format!("mod m{i} {{\n"));
        }
        text.push_str("fn here() { 1 }\n");
        text.push_str(&"}\n".repeat(depth));
        let crumbs = at(Language::Rust, &text, "1 }");
        assert_eq!(crumbs.len(), CRUMBS_MAX);
        // The innermost ones: the function and the modules just outside it.
        assert_eq!(crumbs.last().map(String::as_str), Some("fn here"));
        assert_eq!(crumbs[0], format!("mod m{}", depth - CRUMBS_MAX + 1));
        // The path down ends at the node tree-sitter's own search finds.
        let tree = tree(Language::Rust, &text);
        let byte = text.find("1 }").unwrap();
        let path = path_to(&tree, byte);
        let smallest = tree
            .root_node()
            .descendant_for_byte_range(byte, byte)
            .unwrap();
        assert_eq!(path.last().map(|n| n.id()), Some(smallest.id()));
    }

    // spec: engine/syntax#R46
    #[test]
    fn a_crumb_has_no_format_characters_and_no_controls() {
        let text = "# Ti\u{202E}tle\u{200B}\n\nbody\n";
        let crumbs = at(Language::Markdown, text, "body");
        assert_eq!(crumbs, ["Title"]);
        let text = "# Title\u{0007}with\u{0008}bell\n\nbody\n";
        let crumbs = at(Language::Markdown, text, "body");
        assert!(
            crumbs.iter().all(|c| !c.chars().any(char::is_control)),
            "{crumbs:?}"
        );
    }
}
