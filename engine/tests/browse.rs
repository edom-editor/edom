//! Browsing end to end at the level of the editor and the engine: pages fetched in the
//! background from an in-memory network, keyboard navigation, links, history, stylesheets.
//! Nothing here touches the real network.

use std::sync::Arc;
use std::time::{Duration, Instant};

use petra::edom_core::{
    take_work, Authority, Effect, MemFs, MemNet, NetError, NetErrorKind, NodeId, Role, Work,
    PAGE_ERROR,
};
use petra::{install_commands, Editor, Engine, Frame, KeyOutcome, Renderer, Session};

const INDEX: &str = r##"<!doctype html>
<html><head><title>Index page</title>
<link rel="stylesheet" href="/site.css">
<style>p { margin: 0 0 10px 0; }</style>
</head><body>
<h1 id="top">Welcome</h1>
<p>First paragraph with a <a id="about" href="about.html">link to about</a> and
a <a id="deep" href="/deep/page.html#part">deep link</a>.</p>
<ul><li>one</li><li>two <a id="self" href="#end">jump</a></li></ul>
<ol start="3"><li>three</li></ol>
<p>An image: <img src="x.png" alt="a cat"> and a break<br>after it.</p>
<pre>  kept
    as is</pre>
<p id="end">The end.</p>
</body></html>"##;

/// A page of `paragraphs` paragraphs with a link in each: at 5,000, 720 KB of source, 25,011
/// nodes and 538,889 characters of text.
fn large_page(paragraphs: usize) -> String {
    let mut source = String::from("<html><head><title>Large</title></head><body>");
    for i in 0..paragraphs {
        source.push_str(&format!(
            "<p id=p{i}>Paragraph {i} has <a href=\"/p/{i}\">a link</a> and some more text \
             to make it a line or two long when it is laid out in a window.</p>"
        ));
    }
    source.push_str("</body></html>");
    source
}

const LARGE: &str = "http://site.test/large";

/// An editor with a 5,000-paragraph page served at [`LARGE`].
fn editor_with_large_page() -> (Editor, Arc<MemNet>) {
    let net = Arc::new(MemNet::new());
    net.serve(LARGE, "text/html", large_page(5000));
    let editor = editor_on(&net);
    (editor, net)
}

/// Poll until something is applied, typing a character into `scratch` before each poll.
/// Returns how long the poll that applied it held the thread.
fn apply_while_typing(editor: &mut Editor, scratch: u64, typed: &mut usize) -> Duration {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        assert_eq!(editor.current_buffer(), scratch);
        type_text(editor, "x");
        *typed += 1;
        assert_eq!(editor.text().len(), *typed, "the key was served");
        let poll = Instant::now();
        if editor.poll_background() {
            return poll.elapsed();
        }
        assert!(Instant::now() < deadline, "the page never arrived");
        std::thread::sleep(Duration::from_micros(200));
    }
}

/// Invariant 5 for a large page, by counting: everything whose cost grows with the page
/// (building 25,000 nodes, projecting them, walking them, freeing the page that is
/// replaced) happens on other threads. The counters are per thread, so what the fetch
/// thread does is not in them, and they do not depend on how loaded the machine is.
// spec: core/tree#P3, core/tree#R31
#[test]
fn applying_a_large_page_is_no_work_for_the_editors_thread() {
    let (mut editor, net) = editor_with_large_page();
    let scratch = editor.current_buffer();
    net.hold(LARGE);
    let buffer = editor.browse(LARGE).unwrap();
    editor.switch_to_buffer(scratch).unwrap();
    let mut typed = 0;
    take_work();

    // Keys are served while the page is on its way and while it is applied.
    let mut applies = Vec::new();
    for _ in 0..50 {
        type_text(&mut editor, "x");
        typed += 1;
        assert!(!editor.poll_background());
    }
    net.release(LARGE);
    applies.push(apply_while_typing(&mut editor, scratch, &mut typed));
    let work = take_work();
    assert_eq!(
        work,
        Work::default(),
        "the editor's thread built, projected, walked and freed nothing"
    );
    assert!(editor.is_rendered(buffer));
    assert_eq!(editor.tree().len(), 25_011, "the page is in the tree");
    let page = editor.buffer(buffer).unwrap();
    assert_eq!(page.len_chars(), 538_889);
    assert!(page.text().starts_with("Paragraph 0 has a link and some"));
    assert_eq!(editor.buffer_name(buffer), Some("Large"));
    let last = by_id(&editor, buffer, "p4999");
    assert_eq!(
        editor.tree().node(last).unwrap().authority(),
        Authority::Mirrored
    );
    // What was built elsewhere is what building it here gives.
    let projected =
        petra::edom_core::Projection::of(editor.tree(), editor.buffer_document(buffer).unwrap());
    let kept = editor.page_projection(buffer).unwrap();
    assert_eq!(kept.text(), projected.text());
    assert_eq!(kept.segments(), projected.segments());
    assert_eq!(kept.links(), projected.links());
    assert_eq!(kept.links().len(), 5000);
    assert!(kept.is_current(editor.tree()));
    assert_eq!(editor.buffer(buffer).unwrap().text(), projected.text());
    take_work();

    // Replacing the page: the old one's 25,005 nodes go to another thread to be freed,
    // unvisited, and the new one's are attached as before.
    for _ in 0..3 {
        editor.page_reload(buffer).unwrap();
        applies.push(apply_while_typing(&mut editor, scratch, &mut typed));
        assert_eq!(
            take_work(),
            Work {
                nodes_dropped_elsewhere: 25_005,
                ..Work::default()
            }
        );
        assert_eq!(editor.tree().len(), 25_011);
    }
    assert_eq!(editor.buffer(buffer).unwrap().len_chars(), 538_889);

    // A page nobody waits for any more is not applied and not freed here either.
    net.hold(LARGE);
    editor.page_reload(buffer).unwrap();
    assert!(editor.cancel_loads(buffer));
    net.release(LARGE);
    // Two loads are out now: the cancelled one, whose answer is dropped when it comes, and
    // this one, which replaces the page. Both ways 25,005 nodes go elsewhere to be freed.
    editor.page_reload(buffer).unwrap();
    let mut work = Work::default();
    let deadline = Instant::now() + Duration::from_secs(60);
    while work.nodes_dropped_elsewhere < 2 * 25_005 {
        type_text(&mut editor, "x");
        editor.poll_background();
        let more = take_work();
        work.nodes_dropped_elsewhere += more.nodes_dropped_elsewhere;
        assert_eq!(
            (more.nodes_built, more.nodes_projected, more.nodes_walked),
            (0, 0, 0)
        );
        assert!(Instant::now() < deadline, "the answers never came");
        std::thread::sleep(Duration::from_micros(200));
    }
    assert_eq!(work.nodes_dropped_elsewhere, 2 * 25_005);
    assert_eq!(editor.pending_loads(), 0);
    assert_eq!(editor.tree().len(), 25_011);

    // Closing the buffer: one walk that stops at the page, nothing freed here.
    editor.remove_buffer(buffer).unwrap();
    let work = take_work();
    assert!(work.nodes_walked <= 2, "{work:?}");
    assert_eq!(work.nodes_dropped_elsewhere, 25_007);
    assert_eq!(editor.tree().len(), 4);

    // The bound in time. In a debug build applying this page took 305 ms before the page
    // was prepared on the fetch thread and takes 1 to 4 ms now (0.1 to 0.3 ms in a release
    // build). 30 ms is far from both, and the best of four tries is taken so that a
    // machine busy with other things does not fail this.
    let best = applies.iter().min().unwrap();
    assert!(
        *best < Duration::from_millis(30),
        "applying the page held the editor's thread for {applies:?}"
    );
}

/// `TAB` on a large page does not look at the page: the links are listed with the
/// projection, and a key costs a binary search and the link's own two nodes.
#[test]
fn next_link_does_not_scan_the_page() {
    let (mut editor, _net) = editor_with_large_page();
    editor.set_evil(true);
    let buffer = editor.browse(LARGE).unwrap();
    settle(&mut editor);
    assert_eq!(editor.tree().len(), 25_011);
    let target = |editor: &Editor| {
        let link = editor.focused(Role::Link).unwrap();
        editor.link_target(link).unwrap().path().to_owned()
    };
    take_work();

    for _ in 0..300 {
        assert_eq!(keys(&mut editor, "TAB"), ran("next-link"));
    }
    assert_eq!(target(&editor), "/p/299");
    for _ in 0..300 {
        assert_eq!(keys(&mut editor, "S-TAB"), ran("previous-link"));
    }
    assert_eq!(target(&editor), "/p/4999", "wrapped around the page");
    keys(&mut editor, "TAB");
    assert_eq!(target(&editor), "/p/0");
    // With a count, and from a place between two links.
    assert_eq!(keys(&mut editor, "7 TAB"), ran("next-link"));
    assert_eq!(target(&editor), "/p/7");
    keys(&mut editor, "w");
    keys(&mut editor, "TAB");
    assert_eq!(target(&editor), "/p/8");
    keys(&mut editor, "w");
    keys(&mut editor, "S-TAB");
    assert_eq!(target(&editor), "/p/8");
    let work = take_work();
    assert_eq!(work.nodes_projected, 0, "{work:?}");
    assert_eq!(work.nodes_built, 0, "{work:?}");
    // Each of the 604 moves asks where the link's text is: the `a` and its text leaf.
    // 5,000 links were not walked once.
    assert!(work.nodes_walked <= 604 * 2, "{work:?}");

    // A search reads from point to the match and no further.
    keys(&mut editor, "g g");
    keys(&mut editor, "/");
    type_text(&mut editor, "paragraph 20 ");
    keys(&mut editor, "RET");
    assert!(editor.text()[editor.point()..].starts_with("Paragraph 20 has"));
    let work = take_work();
    assert!(
        work.chars_searched < 4096,
        "20 paragraphs of about 108 characters, to the end of a chunk: {work:?}"
    );
    assert_eq!((work.nodes_projected, work.nodes_walked), (0, 0));

    // An attribute the projection does not read costs no projection; `hidden` still
    // projects the page again (recorded in BR-0013).
    let node = by_id(&editor, buffer, "p10");
    editor.set_attribute(node, "class", Some("seen")).unwrap();
    assert_eq!(take_work().nodes_projected, 0);
    editor.set_attribute(node, "hidden", Some("")).unwrap();
    assert!(take_work().nodes_projected > 20_000);
    assert_eq!(editor.page_projection(buffer).unwrap().links().len(), 4999);
    // A link that stops being one leaves the list, and comes back with undo.
    let link = editor
        .tree()
        .node(by_id(&editor, buffer, "p11"))
        .unwrap()
        .children()[1];
    editor.set_attribute(link, "href", None).unwrap();
    assert_eq!(editor.page_projection(buffer).unwrap().links().len(), 4998);
    assert!(editor.undo());
    assert_eq!(editor.page_projection(buffer).unwrap().links().len(), 4999);
}

const ABOUT: &str = "<html><head><title>About</title></head><body><p>About this site. \
<a id=home href=\"/\">home</a></p></body></html>";

const DEEP: &str = "<html><body><p>Top of the deep page.</p><p id=part>The part.</p>\
<p><a id=up href=\"../about.html\">up</a></p></body></html>";

fn site() -> Arc<MemNet> {
    let net = Arc::new(MemNet::new());
    net.serve("http://site.test/", "text/html; charset=utf-8", INDEX);
    net.serve("http://site.test/about.html", "text/html", ABOUT);
    net.serve("http://site.test/deep/page.html", "text/html", DEEP);
    net.serve(
        "http://site.test/site.css",
        "text/css",
        "h1 { background-color: #cc3333; }",
    );
    net
}

fn editor_on(net: &Arc<MemNet>) -> Editor {
    let mut editor = Editor::new();
    install_commands(&mut editor);
    editor.set_fetcher(net.clone());
    editor
}

/// Apply background work until none is left.
fn settle(editor: &mut Editor) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        editor.poll_background();
        if editor.pending_loads() == 0 {
            return;
        }
        assert!(Instant::now() < deadline, "loads never finished");
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn keys(editor: &mut Editor, keys: &str) -> KeyOutcome {
    let seq: petra::KeySeq = keys.parse().unwrap();
    let mut outcome = KeyOutcome::Pending;
    for chord in seq.chords() {
        outcome = editor.handle_key(*chord);
    }
    outcome
}

fn type_text(editor: &mut Editor, text: &str) {
    for c in text.chars() {
        editor.handle_key(petra::KeyChord::char(c));
    }
}

fn top(editor: &Editor, buffer: u64) -> NodeId {
    let document = editor.buffer_document(buffer).unwrap();
    editor.tree().rendered_form(document).unwrap()
}

fn by_id(editor: &Editor, buffer: u64, id: &str) -> NodeId {
    editor
        .tree()
        .element_by_id(top(editor, buffer), id)
        .unwrap_or_else(|| panic!("no #{id}"))
}

fn url(editor: &Editor, buffer: u64) -> String {
    editor.page(buffer).unwrap().url().to_owned()
}

#[test]
fn a_page_is_fetched_in_the_background_and_input_stays_responsive() {
    let net = site();
    net.hold("http://site.test/");
    let mut editor = editor_on(&net);
    let scratch = editor.current_buffer();
    type_text(&mut editor, "notes");

    let started = Instant::now();
    let buffer = editor.browse("http://site.test/").unwrap();
    edom_test_support::timing_assert!(
        started.elapsed() < Duration::from_millis(100),
        "browse returned at once: {:?}",
        started.elapsed()
    );
    assert_eq!(editor.current_buffer(), buffer);
    let page = editor.page(buffer).unwrap();
    assert_eq!(page.loading(), Some("http://site.test/"));
    assert_eq!(editor.text(), "", "nothing yet");
    assert!(editor
        .message()
        .unwrap()
        .starts_with("Loading http://site.test/"));
    assert_eq!(editor.buffer_name(buffer), Some("http://site.test/"));

    // The server has not answered. Keys are handled as fast as ever, in this buffer and
    // in others, and polling finds nothing.
    editor.switch_to_buffer(scratch).unwrap();
    let typing = Instant::now();
    for _ in 0..200 {
        type_text(&mut editor, "x");
        editor.poll_background();
    }
    let per_key = typing.elapsed() / 200;
    assert!(per_key < Duration::from_millis(2), "{per_key:?} per key");
    assert_eq!(editor.text().len(), 205);
    assert_eq!(editor.pending_loads(), 1);
    assert!(!editor.is_rendered(buffer));

    net.release("http://site.test/");
    settle(&mut editor);
    editor.switch_to_buffer(buffer).unwrap();
    let page = editor.page(buffer).unwrap();
    assert_eq!(page.loading(), None);
    assert_eq!(page.title(), Some("Index page"));
    assert_eq!(page.history(), ["http://site.test/"]);
    assert_eq!(editor.buffer_name(buffer), Some("Index page"));
    assert!(editor.is_rendered(buffer));
    assert!(editor.buffer(buffer).unwrap().is_read_only());
    assert_eq!(
        editor.text(),
        "Welcome\n\
         First paragraph with a link to about and a deep link.\n\
         \u{2022} one\n\
         \u{2022} two jump\n\
         3. three\n\
         An image: [a cat] and a break\n\
         after it.\n  kept\n    as is\n\
         The end."
    );
    // The page is mirrored content, not ours.
    let heading = by_id(&editor, buffer, "top");
    assert_eq!(
        editor.tree().node(heading).unwrap().authority(),
        Authority::Mirrored
    );
    assert_eq!(
        editor.tree().node(buffer).unwrap().authority(),
        Authority::Owned
    );
    // The external stylesheet was fetched too and hangs under its link element.
    assert_eq!(
        net.fetched(),
        ["http://site.test/", "http://site.test/site.css"]
    );
    assert_eq!(
        page_sheet(&editor, buffer),
        "h1 { background-color: #cc3333; }"
    );
    assert_eq!(editor.page(buffer).unwrap().style_revision(), (1, 1));
    assert_eq!(editor.log().len(), 205, "only the typing is in the log");
}

fn page_sheet(editor: &Editor, buffer: u64) -> String {
    let tree = editor.tree();
    tree.descendants(top(editor, buffer))
        .into_iter()
        .find(|node| {
            tree.element(*node)
                .is_some_and(|e| e.local_name() == "link")
        })
        .map(|link| tree.text_content(link))
        .unwrap_or_default()
}

#[test]
fn links_are_focused_followed_and_history_goes_back_and_forward() {
    let net = site();
    let mut editor = editor_on(&net);
    editor.set_evil(true);
    let buffer = editor.browse("http://site.test/").unwrap();
    settle(&mut editor);

    // TAB goes from link to link and says where each leads.
    assert_eq!(keys(&mut editor, "TAB"), ran("next-link"));
    let about = by_id(&editor, buffer, "about");
    assert_eq!(editor.focus(), about);
    assert_eq!(editor.message(), Some("http://site.test/about.html"));
    keys(&mut editor, "TAB");
    assert_eq!(editor.focus(), by_id(&editor, buffer, "deep"));
    keys(&mut editor, "2 TAB");
    assert_eq!(editor.focus(), about, "wrapped around the three links");
    keys(&mut editor, "S-TAB");
    assert_eq!(editor.focus(), by_id(&editor, buffer, "self"));
    keys(&mut editor, "TAB");

    // What RET does here, and where that is defined.
    let description = editor.describe_key(&"RET".parse().unwrap()).unwrap();
    assert_eq!(description.command, "follow-link");
    assert_eq!(description.layer, "role:link");
    assert_eq!(description.spec.unwrap().effect, Effect::External);
    assert_eq!(keys(&mut editor, "RET"), ran("follow-link"));
    assert_eq!(
        editor.page(buffer).unwrap().loading(),
        Some("http://site.test/about.html")
    );
    settle(&mut editor);
    assert_eq!(url(&editor, buffer), "http://site.test/about.html");
    assert_eq!(editor.buffer_name(buffer), Some("About"));
    assert_eq!(editor.text(), "About this site. home");
    assert_eq!(editor.point(), 0);

    // Off a link RET is evil's motion again.
    assert_ne!(keys(&mut editor, "RET"), ran("follow-link"));

    // Back and forward, with evil's keys for a page.
    assert_eq!(keys(&mut editor, "H"), ran("browse-back"));
    settle(&mut editor);
    assert_eq!(url(&editor, buffer), "http://site.test/");
    assert_eq!(editor.page(buffer).unwrap().history_index(), 0);
    assert_eq!(keys(&mut editor, "L"), ran("browse-forward"));
    settle(&mut editor);
    assert_eq!(url(&editor, buffer), "http://site.test/about.html");
    assert!(matches!(keys(&mut editor, "L"), KeyOutcome::Failed { .. }));
    assert_eq!(
        editor.message(),
        Some("page-error: No later page in this buffer")
    );

    // A relative link with a fragment: the page opens at the element it names.
    keys(&mut editor, "H");
    settle(&mut editor);
    editor.set_focus(by_id(&editor, buffer, "deep")).unwrap();
    keys(&mut editor, "RET");
    settle(&mut editor);
    assert_eq!(url(&editor, buffer), "http://site.test/deep/page.html#part");
    assert_eq!(editor.text(), "Top of the deep page.\nThe part.\nup");
    assert_eq!(editor.point(), 22, "at #part");
    // Going somewhere new from the middle of the history drops what was ahead.
    assert_eq!(
        editor.page(buffer).unwrap().history(),
        ["http://site.test/", "http://site.test/deep/page.html#part"]
    );
    // `..` resolves against the page's URL.
    editor.set_focus(by_id(&editor, buffer, "up")).unwrap();
    keys(&mut editor, "RET");
    settle(&mut editor);
    assert_eq!(url(&editor, buffer), "http://site.test/about.html");

    // A link into the same page moves without fetching.
    keys(&mut editor, "H");
    settle(&mut editor);
    keys(&mut editor, "H");
    settle(&mut editor);
    assert_eq!(url(&editor, buffer), "http://site.test/");
    let fetches = net.fetches();
    editor.set_focus(by_id(&editor, buffer, "self")).unwrap();
    keys(&mut editor, "RET");
    assert_eq!(editor.pending_loads(), 0);
    assert_eq!(net.fetches(), fetches);
    assert_eq!(editor.focus(), by_id(&editor, buffer, "end"));

    // Reload fetches the same URL again and keeps the history.
    assert_eq!(keys(&mut editor, "R"), ran("browse-reload"));
    settle(&mut editor);
    assert_eq!(net.fetches(), fetches + 2, "the page and its stylesheet");
    assert_eq!(editor.page(buffer).unwrap().history().len(), 3);
}

fn ran(command: &str) -> KeyOutcome {
    KeyOutcome::Ran {
        command: command.to_owned(),
    }
}

#[test]
fn browse_url_reads_the_location_in_the_minibuffer() {
    let net = site();
    let mut editor = editor_on(&net);
    let spec = editor.command("browse-url").unwrap();
    assert_eq!(spec.effect, Effect::External);
    assert_eq!(
        editor.command("follow-link").unwrap().effect,
        Effect::External
    );
    assert_eq!(
        editor.command("browse-back").unwrap().effect,
        Effect::External
    );

    keys(&mut editor, "C-x g");
    assert_eq!(editor.minibuffer().unwrap().prompt(), "URL: ");
    type_text(&mut editor, "http://site.test/about.html");
    keys(&mut editor, "RET");
    let buffer = editor.current_buffer();
    settle(&mut editor);
    assert_eq!(editor.text(), "About this site. home");

    // With evil off the page has eww-like keys. `G` asks for a location, starting
    // with the page's own.
    keys(&mut editor, "G");
    assert_eq!(editor.minibuffer().unwrap().prompt(), "URL: ");
    assert_eq!(editor.text(), "http://site.test/about.html");
    keys(&mut editor, "C-g");
    assert_eq!(keys(&mut editor, "TAB"), ran("next-link"));
    keys(&mut editor, "RET");
    settle(&mut editor);
    assert_eq!(url(&editor, buffer), "http://site.test/");
    assert_eq!(keys(&mut editor, "l"), ran("browse-back"));
    settle(&mut editor);
    assert_eq!(keys(&mut editor, "r"), ran("browse-forward"));
    settle(&mut editor);
    assert_eq!(url(&editor, buffer), "http://site.test/");
    assert_eq!(
        editor.recent_buffers().len(),
        2,
        "one buffer for the whole visit"
    );

    // From a buffer that is not a page, a new buffer is made. A bare host name is https.
    let scratch = editor.buffers()[0];
    editor.switch_to_buffer(scratch).unwrap();
    net.serve(
        "https://example.test/",
        "text/plain",
        "plain text\nsecond line",
    );
    let other = editor.browse("example.test").unwrap();
    assert_ne!(other, buffer);
    settle(&mut editor);
    assert_eq!(url(&editor, other), "https://example.test/");
    assert_eq!(editor.text(), "plain text\nsecond line");
    assert_eq!(editor.buffer_name(other), Some("https://example.test/"));

    // Killing a page buffer forgets its page and its loads.
    net.hold("http://site.test/about.html");
    editor.browse("http://site.test/about.html").unwrap();
    assert_eq!(editor.pending_loads(), 1);
    let keep = editor.buffers()[0];
    editor.switch_to_buffer(keep).unwrap();
    editor.remove_buffer(other).unwrap();
    assert_eq!(editor.pending_loads(), 0);
    assert!(editor.page(other).is_none());
    net.release("http://site.test/about.html");
}

#[test]
fn a_load_can_be_cancelled_and_a_late_answer_is_dropped() {
    let net = site();
    let mut editor = editor_on(&net);
    let buffer = editor.browse("http://site.test/").unwrap();
    settle(&mut editor);
    let before = editor.text();

    net.hold("http://site.test/about.html");
    editor.browse("http://site.test/about.html").unwrap();
    assert!(editor.page(buffer).unwrap().loading().is_some());
    keys(&mut editor, "C-g");
    assert_eq!(editor.message(), Some("Stopped loading"));
    assert_eq!(editor.page(buffer).unwrap().loading(), None);
    assert_eq!(editor.pending_loads(), 0);
    net.release("http://site.test/about.html");
    std::thread::sleep(Duration::from_millis(30));
    assert!(!editor.poll_background(), "the answer is nobody's");
    assert_eq!(editor.text(), before);
    assert_eq!(url(&editor, buffer), "http://site.test/");

    // Going elsewhere while a page loads: the first answer is dropped, whenever it comes.
    net.hold("http://site.test/deep/page.html");
    editor.browse("http://site.test/deep/page.html").unwrap();
    editor.browse("http://site.test/about.html").unwrap();
    settle(&mut editor);
    net.release("http://site.test/deep/page.html");
    std::thread::sleep(Duration::from_millis(30));
    editor.poll_background();
    assert_eq!(url(&editor, buffer), "http://site.test/about.html");
    assert_eq!(
        editor.page(buffer).unwrap().history(),
        ["http://site.test/", "http://site.test/about.html"]
    );
}

#[test]
fn failures_sizes_types_and_encodings() {
    let net = site();
    net.fail(
        "http://site.test/down",
        NetError::new(
            NetErrorKind::Failed,
            "Cannot fetch http://site.test/down: refused",
        ),
    );
    net.serve("http://site.test/big", "text/html", vec![b'x'; 2000]);
    net.serve(
        "http://site.test/image.png",
        "image/png",
        vec![0x89, b'P', b'N', b'G'],
    );
    net.serve(
        "http://site.test/latin",
        "text/html; charset=iso-8859-1",
        &b"<p>caf\xe9</p>"[..],
    );
    net.serve(
        "http://site.test/broken",
        "text/html",
        &b"<p>caf\xe9</p>"[..],
    );
    net.serve(
        "http://site.test/untyped",
        "",
        "<html><body><p>sniffed</p></body></html>",
    );
    let mut editor = editor_on(&net);
    editor.set_max_page_size(1000);
    assert_eq!(editor.max_page_size(), 1000);

    // A first page that fails shows the failure in the buffer.
    let buffer = editor.browse("http://site.test/missing").unwrap();
    settle(&mut editor);
    assert_eq!(
        editor.text(),
        "This page did not load\nhttp://site.test/missing\n\
         http://site.test/missing answered with status 404"
    );
    assert_eq!(editor.page(buffer).unwrap().history().len(), 0);

    // A good page, then failures: the page stays and the echo area says why.
    editor.browse("http://site.test/about.html").unwrap();
    settle(&mut editor);
    for (location, message) in [
        (
            "http://site.test/down",
            "Cannot fetch http://site.test/down: refused",
        ),
        (
            "http://site.test/big",
            "http://site.test/big is larger than the limit of 1000 bytes",
        ),
        (
            "http://site.test/image.png",
            "Cannot show http://site.test/image.png: its type is image/png",
        ),
    ] {
        editor.browse(location).unwrap();
        settle(&mut editor);
        assert_eq!(editor.message(), Some(message));
        assert_eq!(editor.text(), "About this site. home");
        assert_eq!(url(&editor, buffer), "http://site.test/about.html");
        assert_eq!(editor.page(buffer).unwrap().loading(), None);
    }
    // Things that are refused before any fetch (words are a search, `web-search`).
    for location in ["ftp://site.test/x", ""] {
        assert!(editor.browse(location).is_err(), "{location}");
    }
    assert_eq!(editor.browse("gopher://x/").unwrap_err().kind, PAGE_ERROR);

    // Encodings: a declared Latin-1 page is read as such; undeclared bad bytes are replaced
    // and the user is told.
    editor.browse("http://site.test/latin").unwrap();
    settle(&mut editor);
    assert_eq!(editor.text(), "caf\u{e9}");
    editor.browse("http://site.test/broken").unwrap();
    settle(&mut editor);
    assert_eq!(editor.text(), "caf\u{fffd}");
    assert!(editor.message().unwrap().contains("not valid UTF-8"));
    // No content type: HTML is recognised by how it starts.
    editor.browse("http://site.test/untyped").unwrap();
    settle(&mut editor);
    assert_eq!(editor.text(), "sniffed");
}

// spec: web/browser#R115
#[test]
fn file_urls_are_read_through_the_file_system() {
    let fs = Arc::new(MemFs::new());
    fs.add_dir("/pages");
    fs.add_file(
        "/pages/a.html",
        "<title>A</title><link rel=stylesheet href=a.css><p>File a. <a id=b href=b.html>b</a></p>",
    );
    fs.add_file("/pages/b.html", "<p>File b.</p>");
    fs.add_file("/pages/a.css", "p { color: red }");
    fs.set_current_dir("/pages");
    let net = Arc::new(MemNet::new());
    let mut editor = editor_on(&net);
    editor.set_file_system(fs);

    let buffer = editor.browse("/pages/a.html").unwrap();
    settle(&mut editor);
    assert_eq!(url(&editor, buffer), "file:///pages/a.html");
    assert_eq!(editor.buffer_name(buffer), Some("A"));
    assert_eq!(editor.text(), "File a. b");
    assert_eq!(page_sheet(&editor, buffer), "p { color: red }");
    assert_eq!(editor.buffer_file(buffer), None, "a page visits no file");
    editor.set_focus(by_id(&editor, buffer, "b")).unwrap();
    keys(&mut editor, "RET");
    settle(&mut editor);
    assert_eq!(url(&editor, buffer), "file:///pages/b.html");
    assert_eq!(editor.text(), "File b.");
    // A relative name that is a file is a file; saving a page is refused.
    let scratch = editor.buffers()[0];
    editor.switch_to_buffer(scratch).unwrap();
    let again = editor.browse("a.html").unwrap();
    settle(&mut editor);
    assert_eq!(url(&editor, again), "file:///pages/a.html");
    assert!(editor.save_buffer(again).is_err());
    assert_eq!(net.fetches(), 0, "nothing went to the network");

    // view-html is the same thing done at once, and reuses the buffer.
    let viewed = petra::view_html(&mut editor, "/pages/b.html").unwrap();
    assert_eq!(editor.text(), "File b.");
    assert_eq!(petra::view_html(&mut editor, "b.html").unwrap(), viewed);
    editor.switch_to_buffer(scratch).unwrap();
    editor.browse("/pages/none.html").unwrap();
    settle(&mut editor);
    assert!(editor
        .text()
        .starts_with("This page did not load\nfile:///pages/none.html"));
}

#[test]
fn motions_search_and_selection_work_on_a_page() {
    let net = site();
    let mut editor = editor_on(&net);
    editor.set_evil(true);
    let buffer = editor.browse("http://site.test/").unwrap();
    settle(&mut editor);

    // Evil's motions move through the page's text.
    keys(&mut editor, "j w w w w");
    assert_eq!(editor.point(), 31, "on `link`");
    assert_eq!(
        editor.focused(Role::Link),
        Some(by_id(&editor, buffer, "about"))
    );
    keys(&mut editor, "$");
    assert_eq!(editor.focused(Role::Link), None);
    keys(&mut editor, "g g");
    assert_eq!(editor.point(), 0);

    // Search: `/` reads a string, `n` and `N` repeat, and it wraps.
    keys(&mut editor, "/");
    type_text(&mut editor, "deep");
    assert_eq!(keys(&mut editor, "RET"), ran("search-forward"));
    assert_eq!(editor.point(), 51);
    assert_eq!(
        editor.focused(Role::Link),
        Some(by_id(&editor, buffer, "deep"))
    );
    keys(&mut editor, "/");
    type_text(&mut editor, "THE");
    assert!(matches!(
        keys(&mut editor, "RET"),
        KeyOutcome::Failed { .. }
    ));
    assert_eq!(editor.message(), Some("search-failed: Search failed: THE"));
    keys(&mut editor, "/");
    type_text(&mut editor, "the");
    keys(&mut editor, "RET");
    let the_end = editor.text().find("The end").unwrap();
    assert_eq!(editor.point(), editor.text()[..the_end].chars().count());
    assert_eq!(keys(&mut editor, "n"), ran("search-next"));
    assert_eq!(editor.message(), Some("Search wrapped to the beginning"));
    assert_eq!(editor.point(), editor.text()[..the_end].chars().count());
    keys(&mut editor, "?");
    type_text(&mut editor, "one");
    keys(&mut editor, "RET");
    assert_eq!(
        editor
            .text()
            .chars()
            .skip(editor.point())
            .take(3)
            .collect::<String>(),
        "one"
    );
    assert_eq!(keys(&mut editor, "N"), ran("search-previous"));

    // Visual selection and yank copy the page's text; nothing can be changed.
    keys(&mut editor, "g g v e y");
    assert_eq!(
        editor.kill_ring().last().map(String::as_str),
        Some("Welcome")
    );
    let text = editor.text();
    keys(&mut editor, "d d x");
    assert_eq!(editor.text(), text);

    // The same search without evil.
    editor.set_evil(false);
    keys(&mut editor, "C-s");
    type_text(&mut editor, "kept");
    keys(&mut editor, "RET");
    assert_eq!(
        editor
            .text()
            .chars()
            .skip(editor.point())
            .take(4)
            .collect::<String>(),
        "kept"
    );
}

#[test]
fn edits_of_page_nodes_undo_until_the_page_is_replaced() {
    let net = site();
    let mut editor = editor_on(&net);
    let buffer = editor.browse("http://site.test/about.html").unwrap();
    settle(&mut editor);
    let home = by_id(&editor, buffer, "home");
    editor.set_attribute(home, "hidden", Some("")).unwrap();
    assert_eq!(editor.text(), "About this site. ");
    assert!(editor.undo());
    assert_eq!(editor.text(), "About this site. home");
    assert!(editor.redo());

    // Navigation is not an undo step, and the old page's steps have nothing left to act on.
    editor.browse("http://site.test/").unwrap();
    settle(&mut editor);
    let text = editor.text();
    assert!(!editor.undo(), "nothing to undo on the new page");
    assert_eq!(editor.text(), text);
    assert_eq!(url(&editor, buffer), "http://site.test/");
    assert!(editor.tree().node(home).is_none());
}

// ----- with a renderer -----------------------------------------------------------------------

fn engine_on(net: &Arc<MemNet>) -> Option<Engine> {
    let renderer = Renderer::try_new().ok()?;
    let mut engine = Engine::with_renderer(Session::headless(edom_dist::editor()), renderer);
    engine.editor_mut().set_fetcher(net.clone());
    engine.resize(808, 400, 1.0);
    Some(engine)
}

fn pump_until_loaded(engine: &mut Engine) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while engine.editor().pending_loads() > 0 {
        engine.pump();
        assert!(Instant::now() < deadline, "loads never finished");
        std::thread::sleep(Duration::from_millis(1));
    }
    engine.pump();
}

fn pixel(frame: &Frame, x: f32, y: f32) -> u32 {
    frame.pixels[y as usize * frame.width as usize + x as usize]
}

fn close(a: u32, b: u32) -> bool {
    (0..3).all(|i| ((a >> (8 * i)) & 0xFF).abs_diff((b >> (8 * i)) & 0xFF) <= 3)
}

/// The engine as a front end drives it: a large page is drawn over many frames, the engine
/// asks for each, and a key pressed between two of them is served and shown by the next.
#[test]
fn the_engine_draws_a_large_page_over_many_frames_and_serves_keys_between() {
    let net = Arc::new(MemNet::new());
    net.serve(LARGE, "text/html", large_page(1500));
    let Some(mut engine) = engine_on(&net) else {
        edom_test_support::skip(
            "gpu",
            "the_engine_draws_a_large_page_over_many_frames: no usable GPU adapter",
        );
        return;
    };
    engine.editor_mut().set_evil(true);
    let buffer = engine.editor_mut().browse(LARGE).unwrap();
    pump_until_loaded(&mut engine);
    assert!(engine.editor().is_rendered(buffer));
    let mut frame = Frame::new(0, 0);
    engine.renderer_mut().take_stats();

    let mut frames = 0;
    let mut shaped = 0;
    while engine.needs_redraw() {
        engine.render_to_frame(&mut frame).unwrap();
        let stats = engine.renderer_mut().take_stats();
        // A budget of 4,096 bytes, and the paragraph it runs out in is finished.
        assert!(stats.page.bytes_shaped <= 4096 + 120, "{stats:?}");
        assert!(stats.page_boxes_painted < 40, "{stats:?}");
        shaped += stats.page.bytes_shaped;
        frames += 1;
        assert!(frames < 1000, "the page was never finished");
        if frames % 2 == 1 && frames < 30 {
            // A key while the page is unfinished: served at once, in the next frame.
            assert!(engine.renderer().page_incomplete());
            let before = engine.renderer().cursor_rect();
            let point = engine.editor().point();
            engine.key("w".parse::<petra::KeySeq>().unwrap().chords()[0]);
            assert!(engine.editor().point() > point);
            assert!(engine.needs_redraw());
            engine.render_to_frame(&mut frame).unwrap();
            let stats = engine.renderer_mut().take_stats();
            assert!(stats.page.bytes_shaped <= 4096 + 120, "{stats:?}");
            shaped += stats.page.bytes_shaped;
            frames += 1;
            assert_ne!(engine.renderer().cursor_rect(), before, "the cursor moved");
        }
    }
    assert!(frames > 30, "{frames} frames");
    assert!(!engine.renderer().page_incomplete());
    // 1,500 paragraphs of 104 to 107 bytes of text, each shaped once.
    assert!((156_000..161_000).contains(&shaped), "{shaped}");
    // Finished: the engine asks for nothing more.
    engine.pump();
    assert!(!engine.needs_redraw());
}

#[test]
fn a_page_is_drawn_with_its_fetched_stylesheet_a_cursor_and_clickable_links() {
    let net = site();
    net.hold("http://site.test/site.css");
    let Some(mut engine) = engine_on(&net) else {
        edom_test_support::skip(
            "gpu",
            "a_page_is_drawn_with_its_fetched_stylesheet: no usable GPU adapter",
        );
        return;
    };
    // The waker tells the front end when a fetch has something to apply.
    let (wake_tx, wake_rx) = std::sync::mpsc::channel();
    engine.set_waker(move || {
        let _ = wake_tx.send(());
    });
    let buffer = engine.editor_mut().browse("http://site.test/").unwrap();
    let mut frame = Frame::new(0, 0);
    // While the page loads the window shows that, and drawing does not wait.
    engine.render_to_frame(&mut frame).unwrap();
    wake_rx
        .recv_timeout(Duration::from_secs(20))
        .expect("the fetch thread woke the front end");
    while !engine.editor().is_rendered(buffer) {
        engine.pump();
    }
    assert!(engine.needs_redraw());
    engine.render_to_frame(&mut frame).unwrap();
    let heading = by_id(engine.editor(), buffer, "top");
    let (x, y, w, h) = engine.renderer().element_rects(heading)[0];
    let inside = |frame: &Frame| pixel(frame, x + w - 20.0, y + h / 2.0);
    assert!(
        close(inside(&frame), 0x00FF_FFFF),
        "the default background, no sheet yet: {:06x}",
        inside(&frame)
    );
    // A cursor is drawn at point, on the first character of the heading.
    let cursor = engine
        .renderer()
        .cursor_rect()
        .expect("a page has a cursor");
    assert!(
        (cursor.x as f32 - x).abs() < 2.0 && cursor.y as f32 >= y - 1.0,
        "{cursor:?} in {:?}",
        (x, y, w, h)
    );

    // The stylesheet arrives later and the page is restyled.
    net.release("http://site.test/site.css");
    pump_until_loaded(&mut engine);
    assert!(engine.needs_redraw());
    engine.render_to_frame(&mut frame).unwrap();
    assert!(
        close(inside(&frame), 0x00CC_3333),
        "h1 has the background site.css gives it: {:06x}",
        inside(&frame)
    );

    // Moving point moves the cursor; in a link it also puts a ring around the link.
    engine.key("TAB".parse().unwrap());
    engine.render_to_frame(&mut frame).unwrap();
    let about = by_id(engine.editor(), buffer, "about");
    let link = engine.renderer().element_rects(about)[0];
    let cursor = engine.renderer().cursor_rect().unwrap();
    assert!(
        (cursor.x as f32 - link.0).abs() < 2.0,
        "{cursor:?} {link:?}"
    );

    // A click on another link follows it.
    let deep = by_id(engine.editor(), buffer, "deep");
    let (x, y, w, h) = engine.renderer().element_rects(deep)[0];
    let outcome = engine.click(x + w / 2.0, y + h / 2.0);
    assert!(outcome.is_some(), "the click ran follow-link");
    assert_eq!(
        engine.editor().page(buffer).unwrap().loading(),
        Some("http://site.test/deep/page.html#part")
    );
    pump_until_loaded(&mut engine);
    assert_eq!(
        url(engine.editor(), buffer),
        "http://site.test/deep/page.html#part"
    );
    // A click on plain text only moves point.
    engine.render_to_frame(&mut frame).unwrap();
    let part = by_id(engine.editor(), buffer, "part");
    let (x, y, _, h) = engine.renderer().element_rects(part)[0];
    assert!(engine.click(x + 30.0, y + h / 2.0).is_none());
    let point = engine.editor().point();
    assert!((22..31).contains(&point), "{point}");
}

#[test]
fn scrolling_a_page_takes_point_along_and_motions_bring_the_view_back() {
    let net = site();
    let mut tall = String::from("<html><body>");
    for i in 0..80 {
        tall.push_str(&format!("<p id=p{i}>Paragraph number {i}.</p>"));
    }
    tall.push_str("</body></html>");
    net.serve("http://site.test/tall", "text/html", tall);
    let Some(mut engine) = engine_on(&net) else {
        edom_test_support::skip(
            "gpu",
            "scrolling_a_page_takes_point_along: no usable GPU adapter",
        );
        return;
    };
    let buffer = engine.editor_mut().browse("http://site.test/tall").unwrap();
    pump_until_loaded(&mut engine);
    let mut frame = Frame::new(0, 0);
    engine.render_to_frame(&mut frame).unwrap();
    let first = by_id(engine.editor(), buffer, "p0");
    let y_of = |engine: &Engine, node| engine.renderer().element_rects(node)[0].1;
    let start = y_of(&engine, first);

    // Without evil: C-v scrolls a screenful. Point was left above the view, so it is
    // moved to the text now at the top, and the next frame draws the cursor there.
    assert_eq!(engine.editor().point(), 0);
    engine.key("C-v".parse().unwrap());
    engine.render_to_frame(&mut frame).unwrap();
    let scrolled = y_of(&engine, first);
    assert!(scrolled < start - 100.0, "{start} {scrolled}");
    assert!(engine.editor().point() > 0, "point followed the view");
    assert!(engine.needs_redraw());
    engine.render_to_frame(&mut frame).unwrap();
    assert_eq!(y_of(&engine, first), scrolled, "the view did not jump back");
    let cursor = engine
        .renderer()
        .cursor_rect()
        .expect("the cursor is in view");
    assert!(cursor.y < 400);
    engine.key("M-v".parse().unwrap());
    engine.render_to_frame(&mut frame).unwrap();
    assert!((y_of(&engine, first) - start).abs() < 1.0);

    // With evil: C-d scrolls, and a motion that takes point out of view scrolls to it.
    engine.editor_mut().set_evil(true);
    engine.key("C-d".parse().unwrap());
    engine.render_to_frame(&mut frame).unwrap();
    assert!(y_of(&engine, first) < start - 50.0);
    engine.key("G".parse().unwrap());
    engine.render_to_frame(&mut frame).unwrap();
    let last = by_id(engine.editor(), buffer, "p79");
    let (_, y, _, h) = engine.renderer().element_rects(last)[0];
    assert!(
        y > 0.0 && y + h <= 400.0,
        "the last paragraph is in view: {y}"
    );
    for key in ["g", "g"] {
        engine.key(key.parse().unwrap());
    }
    engine.render_to_frame(&mut frame).unwrap();
    assert!((y_of(&engine, first) - start).abs() < 1.0);
}

/// Not a correctness check: prints what a large page costs. Run with
/// `cargo test --release -p petra --test all -- --ignored --nocapture browse::timing`.
///
/// Why the numbers are what they are is in docs/design/decisions/browsing.md (BR-0012, BR-0013).
#[test]
#[ignore = "timing, not a correctness check"]
fn timing_of_a_large_page() {
    let paragraphs = 5000;
    let source = large_page(paragraphs);
    let net = Arc::new(MemNet::new());
    net.serve("http://site.test/large", "text/html", source.clone());
    let mut editor = editor_on(&net);
    editor.set_evil(true);

    let parse = Instant::now();
    let spec = petra::parse_html(&source);
    let parse = parse.elapsed();
    drop(spec);

    // The time `poll_background` holds the editor's thread when the page arrives, and how
    // long the fetch thread took before that (fetch from memory, decode, parse, build,
    // project).
    let apply = |editor: &mut Editor| {
        let started = Instant::now();
        loop {
            let apply = Instant::now();
            if editor.poll_background() {
                return (apply.elapsed(), started.elapsed());
            }
            std::thread::sleep(Duration::from_micros(50));
        }
    };
    let buffer = editor.browse("http://site.test/large").unwrap();
    let (first, waited) = apply(&mut editor);
    eprintln!(
        "page of {} bytes, {paragraphs} paragraphs: parse alone {parse:?}; the fetch thread \
         took {waited:?}; poll_background (attach) {first:?}",
        source.len(),
    );
    eprintln!(
        "tree: {} nodes; projection: {} characters",
        editor.tree().len(),
        editor.text().chars().count()
    );
    let mut reloads = Vec::new();
    for _ in 0..5 {
        editor.page_reload(buffer).unwrap();
        reloads.push(apply(&mut editor).0);
    }
    reloads.sort();
    eprintln!(
        "reload, poll_background (removes the old page, attaches the new): median {:?}, \
         worst {:?}",
        reloads[2], reloads[4]
    );

    let time = |editor: &mut Editor, what: &str, key: &str, n: u32| {
        let start = Instant::now();
        for _ in 0..n {
            keys(editor, key);
        }
        eprintln!("{what}: {:?} per key over {n}", start.elapsed() / n);
    };
    time(
        &mut editor,
        "motion `w` on the page (keymap lookup with context layers)",
        "w",
        2000,
    );
    time(&mut editor, "next-link `TAB`", "TAB", 2000);
    time(&mut editor, "previous-link `S-TAB`", "S-TAB", 2000);
    keys(&mut editor, "/");
    type_text(&mut editor, "paragraph 4999");
    let search = Instant::now();
    keys(&mut editor, "RET");
    eprintln!("search to the end of the page: {:?}", search.elapsed());
    let link = editor.focused(Role::Link);
    let _ = link;

    // A tree edit on the page reprojects it.
    let node = by_id(&editor, buffer, "p10");
    let edit = Instant::now();
    editor.set_attribute(node, "hidden", Some("")).unwrap();
    eprintln!(
        "hiding one paragraph (reprojects the page): {:?}",
        edit.elapsed()
    );
    let edit = Instant::now();
    editor.set_attribute(node, "class", Some("seen")).unwrap();
    eprintln!("setting a class on one paragraph: {:?}", edit.elapsed());

    // Typing in a plain buffer while that page exists.
    let scratch = editor.buffers()[0];
    editor.switch_to_buffer(scratch).unwrap();
    keys(&mut editor, "i");
    time(&mut editor, "typing in another buffer", "x", 2000);

    let kill = Instant::now();
    editor.remove_buffer(buffer).unwrap();
    eprintln!("killing the page's buffer: {:?}", kill.elapsed());
}

/// A page from the network may not read this machine's files: a `file:` stylesheet is not
/// loaded, and a link to a file, or one whose text names another host, is followed only
/// after a yes (P-06, P-07).
#[test]
fn a_page_from_the_network_reads_no_files_and_links_say_where_they_go() {
    let fs = Arc::new(MemFs::new());
    fs.add_dir("/home/me/.ssh");
    fs.add_file("/home/me/.ssh/config", "Host secret.example\n");
    let net = Arc::new(MemNet::new());
    net.serve(
        "https://news.test/",
        "text/html",
        "<title>News</title>\
         <link rel=stylesheet href=\"file:///home/me/.ssh/config\">\
         <p><a id=file href=\"file:///home/me/.ssh/config\">notes</a> \
         <a id=fake href=\"https://evil.test/\">https://bank.test/login</a> \
         <a id=plain href=\"https://news.test/b\">the next story</a></p>",
    );
    net.serve(
        "https://news.test/b",
        "text/html",
        "<title>B</title><p>Story b.</p>",
    );
    net.serve(
        "https://evil.test/",
        "text/html",
        "<title>Evil</title><p>Gotcha.</p>",
    );
    let mut editor = editor_on(&net);
    editor.set_file_system(fs);
    let buffer = editor.browse("https://news.test/").unwrap();
    settle(&mut editor);
    assert_eq!(editor.buffer_name(buffer), Some("News"));
    assert_eq!(page_sheet(&editor, buffer), "", "the file was not read");

    // A link to a file asks; no is no.
    editor.set_focus(by_id(&editor, buffer, "file")).unwrap();
    keys(&mut editor, "RET");
    let asked = editor.minibuffer().map(|m| m.prompt().to_owned()).unwrap();
    assert!(asked.contains("file:///home/me/.ssh/config"), "{asked}");
    assert!(asked.contains("opens a file on this machine"), "{asked}");
    type_text(&mut editor, "no");
    keys(&mut editor, "RET");
    settle(&mut editor);
    assert_eq!(url(&editor, buffer), "https://news.test/");

    // A link whose text names another host asks too, and yes follows it.
    editor.set_focus(by_id(&editor, buffer, "fake")).unwrap();
    keys(&mut editor, "RET");
    let asked = editor.minibuffer().map(|m| m.prompt().to_owned()).unwrap();
    assert!(
        asked.contains("shows bank.test but goes to evil.test"),
        "{asked}"
    );
    type_text(&mut editor, "yes");
    keys(&mut editor, "RET");
    settle(&mut editor);
    assert_eq!(url(&editor, buffer), "https://evil.test/");

    // Any other link is followed at once, its address in the echo area.
    keys(&mut editor, "M-<left>");
    settle(&mut editor);
    editor.set_focus(by_id(&editor, buffer, "plain")).unwrap();
    keys(&mut editor, "RET");
    assert!(editor.minibuffer().is_none());
    assert_eq!(editor.message(), Some("Following https://news.test/b"));
    settle(&mut editor);
    assert_eq!(url(&editor, buffer), "https://news.test/b");
}

/// A link of a page edom draws itself (no web view) from a public page to a host of the
/// owner's network is asked about as a window of that page there would be
/// (spec/web/browser-security.md#R91, R66): only `y` follows it; a public link is followed
/// as before, unasked; a local page's links to its neighbours are its own.
// spec: web/browser-security#R91
#[test]
fn a_drawn_pages_link_to_the_owners_network_is_asked_about() {
    let net = Arc::new(MemNet::new());
    net.serve(
        "https://evil.example/story",
        "text/html",
        r#"<p>A story with <a href="http://192.168.1.1/apply.cgi?dns=evil">the router</a> and <a href="https://news.example/">the news</a>.</p>"#,
    );
    net.serve(
        "http://192.168.1.20/",
        "text/html",
        r#"<p>The NAS, beside <a href="http://192.168.1.1/">the router</a>.</p>"#,
    );
    let mut editor = editor_on(&net);
    let prompt = |editor: &Editor| {
        editor
            .minibuffer()
            .map(|active| active.prompt().to_owned())
            .unwrap_or_default()
    };
    let buffer = editor.browse("https://evil.example/story").unwrap();
    settle(&mut editor);
    assert_eq!(keys(&mut editor, "TAB"), ran("next-link"));
    keys(&mut editor, "RET");
    assert_eq!(
        prompt(&editor),
        "https://evil.example wants to open http://192.168.1.1/apply.cgi?dns=evil on your \
         network: y / n ",
        "{:?}",
        editor.message()
    );
    assert_eq!(
        editor.pending_loads(),
        0,
        "fetched before the owner answered"
    );
    keys(&mut editor, "C-g");
    assert_eq!(editor.pending_loads(), 0);
    keys(&mut editor, "RET");
    type_text(&mut editor, "n");
    keys(&mut editor, "RET");
    assert_eq!(
        editor.message(),
        Some(
            "Refused https://evil.example's navigation to http://192.168.1.1/apply.cgi?dns=evil \
             on your network"
        )
    );
    assert_eq!(editor.pending_loads(), 0);
    keys(&mut editor, "RET");
    type_text(&mut editor, "y");
    keys(&mut editor, "RET");
    assert_eq!(
        editor.page(buffer).unwrap().loading(),
        Some("http://192.168.1.1/apply.cgi?dns=evil")
    );
    // A public link: unasked.
    let buffer = editor.browse("https://evil.example/story").unwrap();
    settle(&mut editor);
    keys(&mut editor, "TAB TAB RET");
    assert_eq!(prompt(&editor), "");
    assert_eq!(
        editor.page(buffer).unwrap().loading(),
        Some("https://news.example/")
    );
    // A local page's link to its neighbour: its own, unasked.
    let buffer = editor.browse("http://192.168.1.20/").unwrap();
    settle(&mut editor);
    keys(&mut editor, "TAB RET");
    assert_eq!(prompt(&editor), "");
    assert_eq!(
        editor.page(buffer).unwrap().loading(),
        Some("http://192.168.1.1/")
    );
}
