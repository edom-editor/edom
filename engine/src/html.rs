//! HTML documents as content: `view-html`.
//!
//! The HTML parser the core's browsing uses ([`edom_core::PageParser`]), and `view-html`.
//!
//! [`parse_html`] turns a page's source into a description of its element tree, which the
//! core attaches under a buffer's `document` element; the renderer shows such a buffer as a
//! styled document ([`crate::document`]). [`view_html`] shows a local file that way without
//! going through a fetch: it is `browse-url` for a file name, done at once.
//!
//! This is static HTML and CSS: no scripts and no images (docs/design/decisions/browsing.md).

use std::sync::Arc;

use edom_core::{
    is_block_element, BufferId, CommandSpec, Editor, Effect, Handler, Invocation, NodeSpec,
    PageParser, Response, SourceLoc, Value, WireError,
};
use html5ever::tendril::TendrilSink;
use markup5ever_rcdom::{Handle, NodeData, RcDom};

/// The name of the command that shows an HTML file as a rendered document.
pub const VIEW_HTML: &str = "view-html";

/// How white space in an element's text is treated while parsing.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Space {
    /// Runs of white space become one space, and none is kept at the start or end of a line.
    Collapse,
    /// Kept as written: `pre`, `textarea`, and the text of `style` and `script`.
    Keep,
}

/// How deep the nodes HTML makes may nest: the content of a deeper element is attached to
/// the element at this depth (spec/web/browser#R184, as the mirror's `MIRROR_MAX_DEPTH`).
pub const HTML_MAX_DEPTH: usize = 512;

/// Remove the space that ends the text of `children`: the last text reached through inline
/// elements. A text left empty goes. A loop, not recursion: the inline elements it goes
/// through may nest as deep as [`HTML_MAX_DEPTH`] (spec/core/tree#R55).
fn trim_trailing_space(mut children: &mut Vec<NodeSpec>) {
    loop {
        let descend = match children.last() {
            Some(NodeSpec::Text(_)) => false,
            Some(NodeSpec::Element { name, .. }) => !is_block_element(name) && name != "br",
            None => return,
        };
        if descend {
            let Some(NodeSpec::Element {
                children: inner, ..
            }) = children.last_mut()
            else {
                return;
            };
            children = inner;
            continue;
        }
        let Some(NodeSpec::Text(text)) = children.last_mut() else {
            return;
        };
        if text.ends_with(' ') {
            text.pop();
        }
        if !text.is_empty() {
            return;
        }
        children.pop();
    }
}

/// An element being copied by [`convert`]: what it was given, and what it has so far.
struct Open {
    name: String,
    attrs: Vec<(String, String)>,
    space: Space,
    block: bool,
    /// The number of the next item of an ordered list.
    number: Option<i64>,
    /// The `alt` of an `img`, if it has one.
    alt: Option<String>,
    /// Deeper than [`HTML_MAX_DEPTH`]: its children are attached to its parent instead.
    flat: bool,
    /// The parsed children not yet copied, last first.
    todo: Vec<Handle>,
    children: Vec<NodeSpec>,
}

/// Copy one parsed text. `at_space` is whether the text so far on the current line ends
/// with a space or has not begun, in which case a leading space is dropped.
fn convert_text(contents: &str, space: Space, at_space: &mut bool) -> Option<NodeSpec> {
    if space == Space::Keep {
        *at_space = false;
        return Some(NodeSpec::Text(contents.to_owned()));
    }
    let mut text = String::with_capacity(contents.len());
    for c in contents.chars() {
        // The white space CSS collapses; a no-break space is not among it.
        if matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c') {
            if !*at_space {
                text.push(' ');
                *at_space = true;
            }
        } else {
            text.push(c);
            *at_space = false;
        }
    }
    (!text.is_empty()).then_some(NodeSpec::Text(text))
}

/// Begin copying an element: its name, attributes and the children to copy. `depth` is the
/// number of elements it is inside, itself included.
fn open(
    handle: &Handle,
    name: &str,
    attrs: &[html5ever::Attribute],
    space: Space,
    depth: usize,
    at_space: &mut bool,
) -> Open {
    let space = match name {
        "pre" | "textarea" | "style" | "script" => Space::Keep,
        _ => space,
    };
    let block = is_block_element(name);
    if block || name == "br" {
        *at_space = true;
    }
    let attr = |wanted: &str| {
        attrs
            .iter()
            .find(|a| &*a.name.local == wanted)
            .map(|a| a.value.to_string())
    };
    let number = (name == "ol").then(|| {
        attr("start")
            .and_then(|start| start.trim().parse::<i64>().ok())
            .unwrap_or(1)
    });
    let mut todo: Vec<Handle> = handle.children.borrow().iter().cloned().collect();
    todo.reverse();
    Open {
        name: name.to_owned(),
        attrs: attrs
            .iter()
            .map(|attr| (attr.name.local.to_string(), attr.value.to_string()))
            .collect(),
        space,
        block,
        number,
        alt: if name == "img" { attr("alt") } else { None },
        flat: depth > HTML_MAX_DEPTH,
        todo,
        children: Vec::new(),
    }
}

/// Finish copying an element whose children are all copied: its image text, the space
/// that ends a block. Returns the element, or (for one too deep) the children that stand in
/// its place.
fn close(mut open: Open, at_space: &mut bool) -> Result<NodeSpec, Vec<NodeSpec>> {
    // An image is its alternative text: images are not fetched.
    if open.name == "img" && open.children.is_empty() {
        let text = match open.alt.as_deref().map(str::trim) {
            Some("") => None,
            Some(alt) => Some(format!("[{alt}]")),
            None => Some("[image]".to_owned()),
        };
        if let Some(text) = text {
            open.children.push(NodeSpec::Text(text));
            *at_space = false;
        }
    }
    if open.block {
        if open.space == Space::Collapse {
            trim_trailing_space(&mut open.children);
        }
        *at_space = true;
    }
    if open.flat {
        return Err(open.children);
    }
    Ok(NodeSpec::Element {
        name: open.name,
        attrs: open.attrs,
        children: open.children,
    })
}

/// Add a copied child to its parent. A list item starts with its marker, as text: there are
/// no generated boxes, and this way the marker is in the page's text projection too.
fn adopt(parent: &mut Open, mut converted: NodeSpec) {
    if let NodeSpec::Element {
        name: child_name,
        children: item,
        ..
    } = &mut converted
    {
        if child_name == "li" && matches!(parent.name.as_str(), "ul" | "ol" | "menu") {
            let marker = match &mut parent.number {
                Some(n) => {
                    *n = n.saturating_add(1);
                    format!("{}. ", *n - 1)
                }
                None => "\u{2022} ".to_owned(),
            };
            item.insert(
                0,
                NodeSpec::Element {
                    name: "marker".to_owned(),
                    attrs: Vec::new(),
                    children: vec![NodeSpec::Text(marker)],
                },
            );
        }
    }
    parent.children.push(converted);
}

/// Copy one parsed node. `at_space` is whether the text so far on the current line ends
/// with a space or has not begun, in which case a leading space is dropped.
///
/// The walk keeps its own stack of open elements instead of recursing per level, and nests
/// the copy at most [`HTML_MAX_DEPTH`] elements deep, so that a document of any depth never
/// overflows the editor thread's stack (spec/web/browser#R184, spec/core/tree#R55).
// See spec/web/browser#R184.
fn convert(handle: &Handle, space: Space, at_space: &mut bool) -> Option<NodeSpec> {
    let mut stack: Vec<Open> = match &handle.data {
        NodeData::Element { name, attrs, .. } => {
            vec![open(
                handle,
                &name.local,
                &attrs.borrow(),
                space,
                1,
                at_space,
            )]
        }
        NodeData::Text { contents } => return convert_text(&contents.borrow(), space, at_space),
        // Comments, the doctype and processing instructions are not content.
        _ => return None,
    };
    loop {
        let depth = stack.len();
        let top = stack.last_mut()?;
        let Some(child) = top.todo.pop() else {
            let done = stack.pop()?;
            let closed = close(done, at_space);
            let Some(parent) = stack.last_mut() else {
                return closed.ok();
            };
            match closed {
                Ok(element) => adopt(parent, element),
                Err(children) => parent.children.extend(children),
            }
            continue;
        };
        match &child.data {
            NodeData::Element { name, attrs, .. } => {
                let starts_line = is_block_element(&name.local) || &*name.local == "br";
                if starts_line && top.space == Space::Collapse {
                    trim_trailing_space(&mut top.children);
                }
                let space = top.space;
                let opened = open(
                    &child,
                    &name.local,
                    &attrs.borrow(),
                    space,
                    depth + 1,
                    at_space,
                );
                stack.push(opened);
            }
            NodeData::Text { contents } => {
                if let Some(text) = convert_text(&contents.borrow(), top.space, at_space) {
                    top.children.push(text);
                }
            }
            // Comments and processing instructions are not content.
            _ => {}
        }
    }
}

/// Parse an HTML document into a description of its element tree, rooted at `html`.
/// html5ever does what a browser does with malformed markup, so this does not fail.
///
/// White space is normalised here the way CSS `white-space: normal` would collapse it when
/// laying the text out: a run becomes one space, and there is none at the start or the end
/// of a block or around a `br`. `pre` and `textarea` keep theirs. So the text in the tree is
/// the text on screen, and an offset in a leaf is an offset in what the reader sees. The
/// decision is by element name: a stylesheet that sets `white-space` on some other element
/// is not honoured.
pub fn parse_html(source: &str) -> NodeSpec {
    let dom = html5ever::parse_document(RcDom::default(), Default::default()).one(source);
    let mut at_space = true;
    let root = dom
        .document
        .children
        .borrow()
        .iter()
        .filter_map(|child| convert(child, Space::Collapse, &mut at_space))
        .find(|node| matches!(node, NodeSpec::Element { .. }));
    root.unwrap_or(NodeSpec::Element {
        name: "html".to_owned(),
        attrs: Vec::new(),
        children: Vec::new(),
    })
}

/// [`parse_html`] as the parser the core's browsing uses.
#[derive(Debug, Clone, Copy, Default)]
pub struct HtmlParser;

impl PageParser for HtmlParser {
    fn parse_html(&self, source: &str) -> NodeSpec {
        parse_html(source)
    }
}

/// Show the HTML file at `path` rendered, at once: read it through the editor's file
/// access and show it as a page in a read-only buffer, made current. A buffer that already
/// shows the file is reused and the file is read and parsed again. Returns the buffer.
///
/// This is `browse-url` with a file name, without the background fetch: the file is read on
/// the calling thread, as `find-file` reads one. Stylesheets the page links to are still
/// fetched in the background.
pub fn view_html(editor: &mut Editor, path: &str) -> Result<BufferId, WireError> {
    editor.set_page_parser(Arc::new(HtmlParser));
    let source = editor.read_file(path)?;
    let url = editor.parse_location(path, editor.main_buffer())?;
    let buffer = editor.find_page_buffer(url.as_str());
    let buffer = editor.show_page(
        buffer,
        Response {
            url,
            content_type: Some("text/html; charset=utf-8".to_owned()),
            body: source.into_bytes(),
        },
    )?;
    editor.switch_to_buffer(buffer)?;
    Ok(buffer)
}

/// Give an editor what the engine adds to it: the HTML parser for pages and the command
/// `view-html`. [`crate::Engine`] calls this for its session's editor; a host that uses a
/// [`crate::Renderer`] with an editor of its own calls it itself. Calling it twice does no
/// harm.
pub fn install_commands(editor: &mut Editor) {
    editor.set_page_parser(Arc::new(HtmlParser));
    editor.define_command_with(
        CommandSpec {
            name: VIEW_HTML.to_owned(),
            effect: Effect::External,
            doc: "Read the name of an HTML file in the minibuffer and show the page rendered, \
                  as browse-url does for a file: its elements styled by its own stylesheets, \
                  in a read-only buffer. Given a file name as an argument, shows it without \
                  asking. No scripts run and no images load."
                .to_owned(),
            source: SourceLoc {
                file: file!().to_owned(),
                line: line!(),
            },
        },
        Handler::Native(Arc::new(|editor: &mut Editor, inv: &Invocation| {
            match inv.args.first() {
                Some(Value::Str(path)) => view_html(editor, path).map(|_| ()),
                Some(other) => Err(WireError::new(
                    edom_core::BAD_INPUT,
                    format!("{VIEW_HTML} takes a file name, not {other:?}"),
                )),
                None => editor.prompt_for_path("View HTML file: ", inv.buffer, VIEW_HTML),
            }
            .map(|()| Value::nil())
        })),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn element(spec: &NodeSpec) -> (&str, &[(String, String)], &[NodeSpec]) {
        match spec {
            NodeSpec::Element {
                name,
                attrs,
                children,
            } => (name, attrs, children),
            NodeSpec::Text(text) => panic!("text {text:?}"),
        }
    }

    #[test]
    fn html_parses_into_elements_attributes_and_text() {
        let page = parse_html(
            "<!doctype html><!-- c --><title>T</title><style>p { color: red }</style>\
             <p id=a class='x y'>one <b>two</b><br>three",
        );
        let (name, _, children) = element(&page);
        assert_eq!(name, "html");
        let (head, _, in_head) = element(&children[0]);
        let (body, _, in_body) = element(&children[1]);
        assert_eq!((head, body), ("head", "body"));
        assert_eq!(element(&in_head[0]).0, "title");
        let (style, _, css) = element(&in_head[1]);
        assert_eq!(style, "style");
        assert_eq!(css, [NodeSpec::Text("p { color: red }".to_owned())]);
        let (p, attrs, in_p) = element(&in_body[0]);
        assert_eq!(p, "p");
        assert_eq!(
            attrs,
            [
                ("id".to_owned(), "a".to_owned()),
                ("class".to_owned(), "x y".to_owned())
            ]
        );
        assert_eq!(in_p[0], NodeSpec::Text("one ".to_owned()));
        assert_eq!(element(&in_p[1]).0, "b");
        assert_eq!(element(&in_p[2]).0, "br");
        assert_eq!(in_p[3], NodeSpec::Text("three".to_owned()));
        // Nothing at all is still a document.
        assert_eq!(element(&parse_html("")).0, "html");
    }

    #[test]
    fn the_mode_line_shows_a_pages_host_title_and_that_it_is_loading() {
        use edom_core::{MemNet, PageSecurity};
        let net = Arc::new(MemNet::new());
        net.serve(
            "http://site.test/",
            "text/html",
            "<title>Home</title><p>hi</p>",
        );
        net.serve("http://site.test/next", "text/html", "<p>next</p>");
        net.hold("http://site.test/");
        net.hold("http://site.test/next");
        let mut editor = Editor::new();
        install_commands(&mut editor);
        editor.set_fetcher(net.clone());
        let bar = |editor: &Editor| {
            let text = crate::view::mode_line_text(editor);
            assert_eq!(text.left(), "");
            let bar = text.bar.expect("a page has a bar");
            (bar.domain, bar.path, bar.title, bar.progress, bar.security)
        };
        let wait = |editor: &mut Editor| {
            while editor.pending_loads() > 0 {
                editor.poll_background();
                std::thread::yield_now();
            }
        };

        editor.browse("http://site.test/").unwrap();
        // The editor's own fetch has no estimate: a third of the line.
        let insecure = PageSecurity::NotSecure;
        let home = || "site.test".to_owned();
        assert_eq!(
            bar(&editor),
            (home(), String::new(), String::new(), Some(333), insecure)
        );
        net.release("http://site.test/");
        wait(&mut editor);
        assert_eq!(
            bar(&editor),
            (home(), String::new(), "Home".to_owned(), None, insecure)
        );
        editor.browse("http://site.test/next").unwrap();
        assert_eq!(
            bar(&editor),
            (
                home(),
                String::new(),
                "Home".to_owned(),
                Some(333),
                insecure
            )
        );
        net.release("http://site.test/next");
        wait(&mut editor);
        assert_eq!(
            bar(&editor),
            (home(), "/next".to_owned(), String::new(), None, insecure)
        );
        // It went somewhere: it can go back.
        assert!(crate::view::mode_line_text(&editor)
            .right_text()
            .starts_with('\u{2039}'));
    }

    // spec: web/browser#R184
    #[test]
    fn a_document_of_any_depth_nests_at_most_512_elements_and_keeps_its_text() {
        // 100,000 nested elements overflowed the stack when each level was a call.
        let depth = 100_000;
        let source = format!("<p>top</p>{}deep<b>er</b>", "<span>".repeat(depth));
        let page = parse_html(&source);
        let mut deepest = 0;
        let mut text = String::new();
        let mut stack = vec![(&page, 1usize)];
        while let Some((spec, level)) = stack.pop() {
            match spec {
                NodeSpec::Text(t) => text.push_str(t),
                NodeSpec::Element { children, .. } => {
                    deepest = deepest.max(level);
                    stack.extend(children.iter().rev().map(|child| (child, level + 1)));
                }
            }
        }
        assert_eq!(deepest, HTML_MAX_DEPTH);
        assert_eq!(text, "topdeeper");
    }

    #[test]
    fn white_space_is_collapsed_as_css_would_lay_it_out() {
        let page = parse_html(
            "<body>\n  <h1>  A   title\n</h1>\n  <p>one\n  <b> two </b> three <br> four </p>\n\
             <pre>  kept\n  as is </pre> tail <div> in </div></body>",
        );
        let (_, _, children) = element(&page);
        let (_, _, body) = element(&children[1]);
        let texts = |spec: &NodeSpec| {
            fn walk(spec: &NodeSpec, out: &mut Vec<String>) {
                match spec {
                    NodeSpec::Text(text) => out.push(text.clone()),
                    NodeSpec::Element { children, .. } => {
                        children.iter().for_each(|child| walk(child, out));
                    }
                }
            }
            let mut out = Vec::new();
            walk(spec, &mut out);
            out
        };
        assert_eq!(body.len(), 5, "no white-space-only text between blocks");
        assert_eq!(texts(&body[0]), ["A title"]);
        assert_eq!(texts(&body[1]), ["one ", "two ", "three", "four"]);
        assert_eq!(texts(&body[2]), ["  kept\n  as is "]);
        assert_eq!(texts(&body[3]), ["tail"]);
        assert_eq!(texts(&body[4]), ["in"]);
    }
}
