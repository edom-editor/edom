//! Highlights of small snippets in every language, and edits keeping them right.

use std::time::Duration;

use ropey::Rope;

use crate::{Face, Language, Syntax, Update};

/// Parse `text` and list each highlighted run as (its text, its face), in order.
fn runs(language: Language, text: &str) -> Vec<(String, Face)> {
    let rope = Rope::from_str(text);
    let mut syntax = Syntax::new(language);
    syntax.finish_now(&rope);
    runs_of(&syntax, &rope)
}

fn runs_of(syntax: &Syntax, rope: &Rope) -> Vec<(String, Face)> {
    let lines = syntax.highlight_lines(rope, 0..rope.len_lines());
    let mut out = Vec::new();
    for (number, spans) in lines.iter().enumerate() {
        let line = rope.line(number).to_string();
        for span in spans {
            out.push((line[span.start..span.end].to_owned(), span.face));
        }
    }
    out
}

/// Assert that `text` appears as a run of `face`.
#[track_caller]
fn has(runs: &[(String, Face)], text: &str, face: Face) {
    assert!(
        runs.iter().any(|(t, f)| t == text && *f == face),
        "no run {text:?} as {face:?} in {runs:?}"
    );
}

/// Assert that some run containing `text` has `face`.
#[track_caller]
fn has_within(runs: &[(String, Face)], text: &str, face: Face) {
    assert!(
        runs.iter().any(|(t, f)| t.contains(text) && *f == face),
        "no run containing {text:?} as {face:?} in {runs:?}"
    );
}

// spec: engine/syntax#R4
#[test]
fn rust() {
    let r = runs(
        Language::Rust,
        "// note\nfn main() {\n    let x: u32 = 42;\n    println!(\"hi\");\n    self.go();\n}\n",
    );
    has(&r, "// note", Face::Comment);
    has(&r, "fn", Face::Keyword);
    has(&r, "let", Face::Keyword);
    has(&r, "main", Face::Function);
    has(&r, "u32", Face::Type);
    has(&r, "42", Face::Constant);
    has_within(&r, "\"hi\"", Face::String);
    has(&r, "self", Face::VariableBuiltin);
    has(&r, "go", Face::Function);
}

// spec: engine/syntax#R4
#[test]
fn nix() {
    let r = runs(
        Language::Nix,
        "# pkgs\n{ pkgs, ... }:\nlet x = 1; in { name = \"edom\"; inherit x; }\n",
    );
    has(&r, "# pkgs", Face::Comment);
    has(&r, "let", Face::Keyword);
    has(&r, "inherit", Face::Keyword);
    has(&r, "1", Face::Number);
    has_within(&r, "edom", Face::String);
}

// spec: engine/syntax#R4
#[test]
fn agda() {
    let r = runs(
        Language::Agda,
        "module M where\n\n-- naturals\ndata ℕ : Set where\n  zero : ℕ\n",
    );
    has(&r, "module", Face::Keyword);
    has(&r, "data", Face::Keyword);
    has(&r, "-- naturals", Face::Comment);
}

// spec: engine/syntax#R4
#[test]
fn lean() {
    let r = runs(
        Language::Lean,
        "-- comment\ntheorem foo (n : Nat) : n = n := by\n  rfl\n\ndef s := \"x\"\n",
    );
    has(&r, "-- comment", Face::Comment);
    has(&r, "theorem", Face::Keyword);
    has(&r, "foo", Face::Function);
    has(&r, "by", Face::Keyword);
    has(&r, "def", Face::Keyword);
    has_within(&r, "\"x\"", Face::String);
}

// spec: engine/syntax#R4
#[test]
fn typst() {
    let r = runs(
        Language::Typst,
        "= Heading\n// note\n#let x = 1\n#text(\"a\")[*bold*]\nsome _slanted_ text\n",
    );
    has_within(&r, "bold", Face::Strong);
    has_within(&r, "slanted", Face::Emphasis);
    has_within(&r, "Heading", Face::Heading);
    has(&r, "// note", Face::Comment);
    has(&r, "#let", Face::Keyword);
    has(&r, "text", Face::Function);
    has(&r, "1", Face::Number);
    has_within(&r, "\"a\"", Face::String);
}

// spec: engine/syntax#R4
#[test]
fn latex() {
    let r = runs(
        Language::Latex,
        "% note\n\\documentclass{article}\n\\section{Intro}\n\\begin{proof}\n$x$ \\emph{y}\n\\end{proof}\n",
    );
    has(&r, "% note", Face::Comment);
    has(&r, "\\section", Face::Keyword);
    has_within(&r, "Intro", Face::Heading);
    has(&r, "proof", Face::Type);
    has(&r, "\\emph", Face::Function);
    has_within(&r, "y", Face::Emphasis);
    let b = runs(
        Language::Latex,
        "a \\textbf{strong} and \\texttt{code} but \\foo{plain}\n",
    );
    has(&b, "strong", Face::Strong);
    has(&b, "code", Face::Raw);
    has(&b, "\\textbf", Face::Function);
    assert!(b.iter().all(|(t, _)| !t.contains("plain")), "{b:?}");
}

// spec: engine/syntax#R4
#[test]
fn elisp() {
    let r = runs(
        Language::Elisp,
        ";; note\n(defun f (x) \"doc\" (if x 1 nil))\n",
    );
    has(&r, ";; note", Face::Comment);
    has(&r, "defun", Face::Keyword);
    has(&r, "\"doc\"", Face::String);
}

// spec: engine/syntax#R4
#[test]
fn markdown() {
    let r = runs(
        Language::Markdown,
        "# Title\n\nSome text.\n\n```rust\nfn x() {}\n```\n",
    );
    has_within(&r, "Title", Face::Heading);
    has_within(&r, "fn x() {}", Face::Raw);
}

/// What the text will be shows while it is written: bold, italic, code, links, struck out.
// spec: engine/syntax#R59
#[test]
fn markdown_text_shows_its_emphasis() {
    let r = runs(
        Language::Markdown,
        "# A *new* title\n\nSome *italic* and _slanted_, **bold** and __strong__ text, `code`,\n\
         [a link](https://example.org), ~~gone~~ and a \\* star.\n",
    );
    has_within(&r, "title", Face::Heading);
    has(&r, "new", Face::Emphasis);
    has(&r, "italic", Face::Emphasis);
    has(&r, "slanted", Face::Emphasis);
    has(&r, "bold", Face::Strong);
    has(&r, "strong", Face::Strong);
    has(&r, "**", Face::Punctuation);
    has(&r, "code", Face::Raw);
    has(&r, "a link", Face::Link);
    has(&r, "https://example.org", Face::Link);
    has_within(&r, "gone", Face::Comment);
    has(&r, "\\*", Face::Escape);
    assert!(
        r.iter().all(|(text, _)| !text.contains("Some")),
        "plain text has no face: {r:?}"
    );
}

/// Text in lists, quotes and tables is text too; emphasis goes over a line's end inside
/// them, and the quote's mark at the start of the next line stays the quote's.
// spec: engine/syntax#R59
#[test]
fn markdown_text_in_lists_quotes_and_tables() {
    let r = runs(
        Language::Markdown,
        "- one **two**\n  - *deep*\n\n> quoted **over\n> lines** here\n\n| a | b |\n|---|---|\n| **c** | `d` |\n",
    );
    has(&r, "two", Face::Strong);
    has(&r, "deep", Face::Emphasis);
    has(&r, "over", Face::Strong);
    has(&r, "lines", Face::Strong);
    has_within(&r, ">", Face::Punctuation);
    has(&r, "c", Face::Strong);
    has(&r, "d", Face::Raw);
    // Code is not text: nothing in a block is emphasised.
    let code = runs(Language::Markdown, "```\na **b** c\n```\n");
    assert!(code.iter().all(|(_, f)| *f != Face::Strong), "{code:?}");
}

/// The marks typed one at a time: bold as soon as it is closed, in the tree edited in step.
// spec: engine/syntax#R59
#[test]
fn markdown_emphasis_follows_typing() {
    let mut rope = Rope::from_str("Some text\n");
    let mut syntax = Syntax::new(Language::Markdown);
    syntax.finish_now(&rope);
    for (pos, typed) in [(5, "*"), (6, "*"), (11, "*"), (12, "*")] {
        assert!(runs_of(&syntax, &rope)
            .iter()
            .all(|(_, f)| *f != Face::Strong));
        rope.insert(pos, typed);
        syntax.inserted(&rope, pos, 1);
        syntax.finish_now(&rope);
    }
    assert_eq!(rope.to_string(), "Some **text**\n");
    has(&runs_of(&syntax, &rope), "text", Face::Strong);
}

/// A paragraph longer than what is read round the lines asked for, and text made to be slow
/// to read: every line still gets an answer, soon, and characters of several bytes at the
/// edges of what is read are not cut.
// spec: engine/syntax#R60, engine/syntax#R56
#[test]
fn markdown_text_is_read_only_near_the_lines_asked_for() {
    let long = "Zażółć *gęślą* jaźń — ünïcode\n".repeat(2000);
    let rope = Rope::from_str(&long);
    let mut syntax = Syntax::new(Language::Markdown);
    syntax.finish_now(&rope);
    for first in [0, 997, 1960] {
        let spans = syntax.highlight_lines(&rope, first..first + 40);
        for (i, line) in spans.iter().enumerate() {
            assert!(
                line.iter().any(|s| s.face == Face::Emphasis),
                "line {} of {line:?}",
                first + i
            );
        }
    }
}

/// Text made to be slow to read (nested emphasis that never closes) goes to a thread: the
/// lines are answered within the frame's time, and once the thread is done, it is asked for
/// no more and everything else on the screen has its faces.
// spec: engine/syntax#R60
#[test]
fn text_slow_to_read_never_holds_the_frame() {
    let mut text = String::from("Fine *before*.\n\n");
    for hostile in ["*a _b ", "[", "**a *b ", "`", "<a ", "![["] {
        text += &format!("{}\n\n", format!("{}\n", hostile.repeat(40)).repeat(20));
    }
    text += "Fine **after**.\n";
    let rope = Rope::from_str(&text);
    let lines = rope.len_lines();
    let mut syntax = Syntax::new(Language::Markdown);
    syntax.finish_now(&rope);
    let (send, woken) = std::sync::mpsc::channel();
    let waker: crate::Waker = std::sync::Arc::new(move || {
        let _ = send.send(());
    });
    syntax.update(&rope, Duration::from_millis(2), Some(&waker));
    let started = std::time::Instant::now();
    let mut spans = syntax.highlight_lines(&rope, 0..lines);
    let took = started.elapsed();
    eprintln!("the first call took {took:?}");
    if std::env::var_os("EDOM_TIMING").is_some() {
        assert!(took < Duration::from_millis(20), "{took:?}");
    }
    while syntax.is_parsing() {
        woken
            .recv_timeout(Duration::from_secs(60))
            .expect("the thread says when it is done");
        assert!(syntax.poll(), "what it read is news");
        spans = syntax.highlight_lines(&rope, 0..lines);
    }
    assert!(spans[0].iter().any(|s| s.face == Face::Emphasis));
    assert!(spans[lines - 2].iter().any(|s| s.face == Face::Strong));
}

// spec: engine/syntax#R4
#[test]
fn racket_and_scheme() {
    let r = runs(
        Language::Racket,
        "#lang racket\n; note\n(define (f x) (+ x 1))\n",
    );
    has(&r, "; note", Face::Comment);
    has(&r, "define", Face::Keyword);
    has(&r, "1", Face::Number);
    let s = runs(Language::Scheme, "; note\n(define (f x) \"s\")\n");
    has(&s, "; note", Face::Comment);
    has_within(&s, "\"s\"", Face::String);
}

// spec: engine/syntax#R4
#[test]
fn toml_json_bash_python_yaml() {
    let t = runs(Language::Toml, "# c\n[package]\nname = \"edom\"\nn = 3\n");
    has(&t, "# c", Face::Comment);
    has_within(&t, "edom", Face::String);
    has(&t, "3", Face::Number);
    let j = runs(Language::Json, "{\"a\": [1, true, null]}\n");
    has(&j, "1", Face::Number);
    has(&j, "true", Face::Constant);
    let b = runs(Language::Bash, "# c\nif [ -x f ]; then echo \"hi\"; fi\n");
    has(&b, "# c", Face::Comment);
    has(&b, "if", Face::Keyword);
    has_within(&b, "hi", Face::String);
    let p = runs(Language::Python, "# c\ndef f(x):\n    return \"s\"\n");
    has(&p, "# c", Face::Comment);
    has(&p, "def", Face::Keyword);
    has(&p, "f", Face::Function);
    has_within(&p, "\"s\"", Face::String);
    let y = runs(Language::Yaml, "# c\nname: edom\nn: 3\n");
    has(&y, "# c", Face::Comment);
    has(&y, "3", Face::Number);
}

// spec: engine/syntax#R4
#[test]
fn javascript_and_jsx() {
    let r = runs(
        Language::JavaScript,
        "// c\nconst f = (x) => x + 1;\nfunction g() { return this.h(\"s\"); }\nconst e = <div className=\"a\">t</div>;\n",
    );
    has(&r, "// c", Face::Comment);
    has(&r, "const", Face::Keyword);
    has(&r, "function", Face::Keyword);
    has(&r, "return", Face::Keyword);
    has(&r, "g", Face::Function);
    has(&r, "h", Face::Function);
    has(&r, "1", Face::Number);
    has(&r, "this", Face::VariableBuiltin);
    has_within(&r, "\"s\"", Face::String);
    has(&r, "div", Face::Keyword);
    has(&r, "className", Face::Attribute);
}

// spec: engine/syntax#R4
#[test]
fn typescript_and_tsx() {
    let r = runs(
        Language::TypeScript,
        "// c\ninterface P { name: string }\nfunction f(p: P): number { return 1; }\n",
    );
    has(&r, "// c", Face::Comment);
    has(&r, "interface", Face::Keyword);
    has(&r, "function", Face::Keyword);
    has(&r, "f", Face::Function);
    has(&r, "P", Face::Type);
    has(&r, "number", Face::Type);
    has(&r, "1", Face::Number);
    let t = runs(
        Language::Tsx,
        "type T = { a: string };\nconst x = <Box size={2}>hi</Box>;\n",
    );
    has(&t, "type", Face::Keyword);
    has(&t, "string", Face::Type);
    has(&t, "Box", Face::Type);
    has(&t, "size", Face::Attribute);
    has(&t, "2", Face::Number);
}

// spec: engine/syntax#R4
#[test]
fn go() {
    let r = runs(
        Language::Go,
        "// c\npackage main\n\nimport \"fmt\"\n\nfunc main() {\n\tvar n int = 3\n\tfmt.Println(\"hi\", n, len(\"x\"))\n}\n",
    );
    has(&r, "// c", Face::Comment);
    has(&r, "package", Face::Keyword);
    has(&r, "func", Face::Keyword);
    has(&r, "var", Face::Keyword);
    has(&r, "main", Face::Function);
    has(&r, "Println", Face::Function);
    has(&r, "len", Face::Builtin);
    has(&r, "int", Face::Type);
    has(&r, "3", Face::Number);
    has_within(&r, "\"hi\"", Face::String);
}

// spec: engine/syntax#R4
#[test]
fn c_and_cpp() {
    let r = runs(
        Language::C,
        "/* c */\n#include <stdio.h>\nstruct s { int n; };\nint main(void) { return printf(\"hi\"); }\n",
    );
    has(&r, "/* c */", Face::Comment);
    has(&r, "#include", Face::Keyword);
    has(&r, "struct", Face::Keyword);
    has(&r, "return", Face::Keyword);
    has(&r, "int", Face::Type);
    has(&r, "main", Face::Function);
    has(&r, "printf", Face::Function);
    has_within(&r, "\"hi\"", Face::String);
    let p = runs(
        Language::Cpp,
        "// c\nnamespace a {\nclass B { public: auto f() -> int { return this->g(); } };\n}\n",
    );
    has(&p, "// c", Face::Comment);
    has(&p, "namespace", Face::Keyword);
    has(&p, "class", Face::Keyword);
    has(&p, "public", Face::Keyword);
    has(&p, "return", Face::Keyword);
    has(&p, "B", Face::Type);
    has(&p, "int", Face::Type);
    has(&p, "f", Face::Function);
    has(&p, "this", Face::VariableBuiltin);
}

// spec: engine/syntax#R4
#[test]
fn html_css_lua() {
    let h = runs(Language::Html, "<!-- c -->\n<a href=\"x.html\">link</a>\n");
    has(&h, "<!-- c -->", Face::Comment);
    has(&h, "a", Face::Keyword);
    has(&h, "href", Face::Attribute);
    has_within(&h, "x.html", Face::String);
    let c = runs(
        Language::Css,
        "/* c */\n.box > a:hover { color: #fff; margin: 2px; }\n@media print { a { color: red } }\n",
    );
    has(&c, "/* c */", Face::Comment);
    has(&c, "color", Face::Property);
    has(&c, "2", Face::Number);
    has(&c, "@media", Face::Keyword);
    let l = runs(
        Language::Lua,
        "-- c\nlocal function f(x)\n  if x then return \"s\" end\n  return 1\nend\n",
    );
    has(&l, "-- c", Face::Comment);
    has(&l, "local", Face::Keyword);
    has(&l, "function", Face::Keyword);
    has(&l, "if", Face::Keyword);
    has(&l, "f", Face::Function);
    has(&l, "1", Face::Number);
    has_within(&l, "\"s\"", Face::String);
}

// spec: engine/syntax#R4
#[test]
fn lamd() {
    let l = runs(
        Language::Lamd,
        "-- Figure 5\ndata Trace : (s : Fin 3) → L where\n  stop : ↑(Trace 2)\n\
         f : ↑('a' ⊗ 'b' ⊸ Trace 0)\nf (a , b) = inl (a , b)\n",
    );
    has(&l, "-- Figure 5", Face::Comment);
    has(&l, "data", Face::Keyword);
    has(&l, "where", Face::Keyword);
    has(&l, "Trace", Face::Type);
    has(&l, "stop", Face::Type);
    has(&l, "3", Face::Number);
    has(&l, "'a'", Face::String);
    has(&l, "⊗", Face::Operator);
    has(&l, "f", Face::Function);
    has(&l, "inl", Face::Type);
}

// spec: engine/syntax#R4
#[test]
fn antt() {
    let l = runs(
        Language::Antt,
        "-- addition\ndata ℕ : Type 0 where\n  zero : ℕ\n  suc : ℕ → ℕ\n\n\
         plus : ℕ → ℕ → ℕ\nplus zero m = m\nplus (suc n) m = suc (plus n m)\n",
    );
    has(&l, "-- addition", Face::Comment);
    has(&l, "data", Face::Keyword);
    has(&l, "Type", Face::Keyword);
    has(&l, "where", Face::Keyword);
    has(&l, "ℕ", Face::Type);
    has(&l, "0", Face::Number);
    has(&l, "zero", Face::Function);
    has(&l, "plus", Face::Function);
    has(&l, "→", Face::Operator);
}

// spec: engine/syntax#R24
#[test]
fn spans_are_in_bytes_of_their_line() {
    let rope = Rope::from_str("let s = \"é\";\nfn f() {}\n");
    let mut syntax = Syntax::new(Language::Rust);
    syntax.finish_now(&rope);
    let lines = syntax.highlight_lines(&rope, 0..6);
    assert_eq!(
        lines.len(),
        6,
        "a list per line asked for, even past the end"
    );
    assert!(lines[2..].iter().all(Vec::is_empty));
    assert!(syntax
        .highlight_lines(&rope, 9..12)
        .iter()
        .all(Vec::is_empty));
    let string = lines[0]
        .iter()
        .find(|s| s.face == Face::String)
        .expect("a string");
    assert_eq!((string.start, string.end), (8, 12), "\"é\" is four bytes");
    assert_eq!(lines[1][0].face, Face::Keyword);
    assert_eq!((lines[1][0].start, lines[1][0].end), (0, 2));
}

/// A rope and its syntax, edited the way a buffer edits them.
struct Doc {
    rope: Rope,
    syntax: Syntax,
}

impl Doc {
    fn new(language: Language, text: &str) -> Doc {
        let rope = Rope::from_str(text);
        let mut syntax = Syntax::new(language);
        syntax.finish_now(&rope);
        Doc { rope, syntax }
    }

    fn insert(&mut self, pos: usize, text: &str) {
        self.rope.insert(pos, text);
        self.syntax.inserted(&self.rope, pos, text.chars().count());
    }

    fn delete(&mut self, start: usize, end: usize) {
        self.syntax.will_delete(&self.rope, start, end);
        self.rope.remove(start..end);
    }

    fn update(&mut self) -> Update {
        self.syntax.update(&self.rope, Duration::from_secs(1), None)
    }

    fn runs(&self) -> Vec<(String, Face)> {
        runs_of(&self.syntax, &self.rope)
    }

    /// What a fresh parse of the same text highlights.
    fn fresh(&self) -> Vec<(String, Face)> {
        runs(self.syntax.language(), &self.rope.to_string())
    }
}

// spec: engine/syntax#R9, engine/syntax#R11
#[test]
fn incremental_edits_keep_spans_right() {
    let mut doc = Doc::new(Language::Rust, "fn main() {\n    let x = 1;\n}\n");
    // Typing a string, one character at a time, as a user would.
    let at = doc.rope.line_to_char(2);
    for (i, c) in "    let s = \"héllo\";\n".chars().enumerate() {
        doc.insert(at + i, &c.to_string());
        assert_eq!(doc.update(), Update::Parsed);
        assert!(!doc.syntax.is_stale());
        assert_eq!(doc.runs(), doc.fresh(), "after typing {c:?}");
    }
    has_within(&doc.runs(), "\"héllo\"", Face::String);
    // Deleting the opening quote makes the rest of the line something else.
    let quote = doc.rope.to_string().find('"').unwrap();
    let quote = doc.rope.byte_to_char(quote);
    doc.delete(quote, quote + 1);
    doc.update();
    assert_eq!(doc.runs(), doc.fresh());
    // An edit spanning lines.
    let start = doc.rope.line_to_char(1);
    let end = doc.rope.line_to_char(3);
    doc.delete(start, end);
    doc.insert(start, "    // gone\n");
    doc.update();
    assert_eq!(doc.runs(), doc.fresh());
    has(&doc.runs(), "// gone", Face::Comment);
}

// spec: engine/syntax#R9, engine/syntax#R26
#[test]
fn a_comment_opened_above_changes_lines_below() {
    let mut doc = Doc::new(Language::Rust, "fn a() {}\nfn b() {}\nfn c() {}\n");
    doc.insert(0, "/* ");
    doc.update();
    let lines = doc.syntax.highlight_lines(&doc.rope, 0..3);
    assert!(
        lines[2].iter().all(|s| s.face == Face::Comment),
        "{lines:?}"
    );
    assert_eq!(doc.runs(), doc.fresh());
}

// spec: engine/syntax#R11, engine/syntax#R14, engine/syntax#R16, engine/syntax#R25
#[test]
fn a_parse_on_a_thread_is_picked_up_by_poll() {
    let rope = Rope::from_str(&"fn main() {}\n".repeat(2000));
    let mut syntax = Syntax::new(Language::Rust);
    // With no budget, as for a file too large to parse within one.
    assert_eq!(
        syntax.update(&rope, Duration::ZERO, None),
        Update::Background
    );
    assert!(syntax.is_parsing());
    assert!(
        syntax.highlight_lines(&rope, 0..1)[0].is_empty(),
        "nothing yet"
    );
    // Waiting for it, as the host's poll would after the waker.
    let waited = std::time::Instant::now();
    while !syntax.poll() {
        assert!(waited.elapsed() < Duration::from_secs(10));
        std::thread::yield_now();
    }
    assert!(!syntax.is_parsing());
    assert!(!syntax.is_stale());
    assert_eq!(
        syntax.highlight_lines(&rope, 0..1)[0][0].face,
        Face::Keyword
    );
}

// spec: engine/syntax#R16, engine/syntax#R18
#[test]
fn edits_while_a_thread_parses_are_applied_to_its_tree() {
    let mut doc = Doc {
        rope: Rope::from_str("fn main() {}\n"),
        syntax: Syntax::new(Language::Rust),
    };
    // With no budget, so that it goes to a thread even when another test compiled Rust's
    // query first.
    assert_eq!(
        doc.syntax.update(&doc.rope, Duration::ZERO, None),
        Update::Background
    );
    // Typed before the thread's tree arrives.
    doc.insert(0, "// x\n");
    doc.syntax.finish_now(&doc.rope);
    assert!(!doc.syntax.is_stale());
    assert_eq!(doc.runs(), doc.fresh());
    has(&doc.runs(), "// x", Face::Comment);
}

// spec: engine/syntax#R11, engine/syntax#R18
#[test]
fn a_parse_over_budget_goes_to_a_thread() {
    // Enough text that a full parse takes far longer than no time at all.
    let text = "fn f() { let x = [1, 2, 3]; }\n".repeat(20_000);
    let mut doc = Doc::new(Language::Rust, &text);
    doc.syntax.reset();
    let update = doc.syntax.update(&doc.rope, Duration::ZERO, None);
    assert_eq!(
        update,
        Update::Background,
        "a full parse does not fit in no time"
    );
    // Typed while the thread parses.
    doc.insert(doc.rope.line_to_char(1000), "// x\n");
    doc.syntax.finish_now(&doc.rope);
    assert!(!doc.syntax.is_stale());
    let lines = doc.syntax.highlight_lines(&doc.rope, 1000..1002);
    assert_eq!(lines[0][0].face, Face::Comment, "{lines:?}");
    assert_eq!(lines[1][0].face, Face::Keyword, "{lines:?}");
}

// spec: engine/syntax#R10, engine/syntax#R25
#[test]
fn reset_drops_the_tree() {
    let mut doc = Doc::new(Language::Rust, "fn a() {}\n");
    doc.syntax.reset();
    assert!(doc.syntax.tree().is_none());
    assert!(doc.syntax.highlight_lines(&doc.rope, 0..1)[0].is_empty());
    doc.syntax.finish_now(&doc.rope);
    assert!(!doc.syntax.highlight_lines(&doc.rope, 0..1)[0].is_empty());
}

/// What the highlight cache rests on (EN-0011): the spans of a line are the same whatever
/// range of lines is asked for, in a large Rust file and in Markdown.
// spec: engine/syntax#R27
#[test]
fn a_lines_spans_do_not_depend_on_the_range_asked_for() {
    let cases = [
        (Language::Rust, include_str!("../../core/src/editor.rs")),
        (Language::Markdown, include_str!("../../docs/engine.md")),
    ];
    for (language, text) in cases {
        let rope = Rope::from_str(text);
        let mut syntax = Syntax::new(language);
        syntax.finish_now(&rope);
        let tree = syntax.tree().expect("parsed").clone();
        let highlights = crate::highlight::highlights(language).expect("the query");
        let lines = rope.len_lines();
        let paragraphs = crate::inline::Paragraphs::default();
        let reading = crate::inline::Reading::waiting(&paragraphs);
        let all = crate::highlight::highlight_lines(highlights, &tree, &rope, 0..lines, &reading);
        let mut start = 0;
        while start < lines {
            for len in [1, 7, 52, 61] {
                let range = start..(start + len).min(lines);
                let part = crate::highlight::highlight_lines(
                    highlights,
                    &tree,
                    &rope,
                    range.clone(),
                    &reading,
                );
                assert_eq!(
                    part,
                    all[range.clone()].to_vec(),
                    "{language}: lines {range:?} highlighted alone"
                );
            }
            start += 37;
        }
    }
}

/// Scrolling a line at a time, up and down, jumping, and two askers a row apart: each
/// answer of the cache, which queries only the lines it lacks, is what a query over the
/// whole file gives for those lines.
// spec: engine/syntax#R28
#[test]
fn the_highlight_cache_spliced_while_scrolling_matches_a_full_query() {
    let text = include_str!("../../core/src/editor.rs");
    let doc = Doc::new(Language::Rust, text);
    let lines = doc.rope.len_lines();
    // Not through the cache, which would then hold every line.
    let tree = doc.syntax.tree().expect("parsed");
    let highlights = crate::highlight::highlights(Language::Rust).expect("the query");
    let paragraphs = crate::inline::Paragraphs::default();
    let reading = crate::inline::Reading::waiting(&paragraphs);
    let all = crate::highlight::highlight_lines(highlights, tree, &doc.rope, 0..lines, &reading);
    let mut ranges = Vec::new();
    for top in (200..320).chain((150..260).rev()) {
        ranges.push(top..top + 52);
        ranges.push(top..top + 53);
    }
    for top in [0, 1000, 1030, 990, 2500, 2449, lines - 10, lines - 52, 5] {
        ranges.push(top..(top + 52).min(lines));
    }
    ranges.push(lines - 5..lines + 10);
    for range in ranges {
        let got = doc.syntax.highlight_lines(&doc.rope, range.clone());
        assert_eq!(got.len(), range.len(), "lines {range:?}");
        let end = range.end.min(lines);
        assert_eq!(
            got[..end - range.start],
            all[range.start..end],
            "lines {range:?}"
        );
        assert!(got[end - range.start..].iter().all(Vec::is_empty));
    }
}

/// The cache answers ranges inside the one it holds and joins one asked for next to it,
/// with the spans a fresh parse and query give; an edit makes it ask again.
// spec: engine/syntax#R28
#[test]
fn the_highlight_cache_serves_nearby_ranges_and_forgets_on_an_edit() {
    let text = include_str!("../../core/src/editor.rs");
    let mut doc = Doc::new(Language::Rust, text);
    let fresh = |doc: &Doc, range: std::ops::Range<usize>| {
        let mut syntax = Syntax::new(Language::Rust);
        syntax.finish_now(&doc.rope);
        syntax.highlight_lines(&doc.rope, range)
    };
    let ranges = [
        100..160,
        101..159,
        100..161,
        98..158,
        158..170,
        3000..3100,
        0..1,
        5..5,
    ];
    for range in ranges {
        let got = doc.syntax.highlight_lines(&doc.rope, range.clone());
        assert_eq!(got.len(), range.len());
        assert_eq!(got, fresh(&doc, range.clone()), "lines {range:?}");
    }
    // A comment opened at the start of line 120 changes the lines after it.
    doc.syntax.highlight_lines(&doc.rope, 100..160);
    let at = doc.rope.line_to_char(120);
    doc.insert(at, "/* ");
    doc.update();
    for range in [100..160, 110..150] {
        let got = doc.syntax.highlight_lines(&doc.rope, range.clone());
        assert_eq!(
            got,
            fresh(&doc, range.clone()),
            "after the edit, lines {range:?}"
        );
    }
}

/// A reparse that took more than half its budget sends the next one to a thread, whatever
/// its budget, and a thread's fast reparse brings them back to the editor's thread (decision
/// 0117). Not timed: a budget of a nanosecond is always overrun, one of a minute never is.
// spec: engine/syntax#R13
#[test]
fn a_slow_reparse_sends_the_next_to_a_thread() {
    let mut doc = Doc::new(Language::Rust, &"fn main() {}\n".repeat(200));
    assert!(!doc.syntax.is_slow(), "a first parse says nothing");
    doc.insert(0, "// ");
    assert_eq!(
        doc.syntax.update(&doc.rope, Duration::from_nanos(1), None),
        Update::Background
    );
    assert!(doc.syntax.is_slow());
    doc.syntax.finish_now(&doc.rope);
    assert!(doc.syntax.is_slow(), "over half of 1 ns on the thread too");
    doc.insert(0, "x");
    assert_eq!(
        doc.syntax.update(&doc.rope, Duration::from_secs(60), None),
        Update::Background,
        "a slow buffer reparses on a thread"
    );
    doc.syntax.finish_now(&doc.rope);
    assert!(!doc.syntax.is_slow(), "the thread's reparse was fast");
    doc.insert(0, "y");
    assert_eq!(doc.update(), Update::Parsed, "back on the editor's thread");
    assert_eq!(doc.runs(), doc.fresh());
}

// spec: engine/syntax#R43
#[test]
fn a_line_over_long_line_characters_is_not_queried_and_has_no_spans() {
    let long = format!("let s = \"{}\";", "x".repeat(crate::LONG_LINE * 4));
    let text = format!("fn a() {{}}\n{long}\nfn b() {{}}\n");
    let rope = Rope::from_str(&text);
    let mut syntax = Syntax::new(Language::Rust);
    syntax.finish_now(&rope);
    let lines = syntax.highlight_lines(&rope, 0..3);
    assert!(!lines[0].is_empty() && !lines[2].is_empty(), "{lines:?}");
    assert!(lines[1].is_empty(), "the long line has no spans");
    // Exactly LONG_LINE characters is not long.
    let edge = format!("// {}\n", "c".repeat(crate::LONG_LINE - 3));
    let rope = Rope::from_str(&edge);
    let mut syntax = Syntax::new(Language::Rust);
    syntax.finish_now(&rope);
    assert!(!syntax.highlight_lines(&rope, 0..1)[0].is_empty());
}
