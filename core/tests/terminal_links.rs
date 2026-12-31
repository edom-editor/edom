//! Links in terminals (TERM-0055): `RET` and a click open the `http:` and `https:` URLs a
//! terminal shows, over the rows they wrap onto, and the hyperlinks (OSC 8) in it.

use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use edom_core::{
    BufferId, Editor, FakeReply, FakeTerminal, KeySeq, MemNet, MemProcesses, TerminalLink, Value,
};

const COLS: usize = 40;

struct Term {
    ed: Editor,
    buffer: BufferId,
    woken: Receiver<()>,
}

/// A terminal of 40 columns and 12 rows, in normal state, whose program printed `output`,
/// after which it prints `END`.
fn terminal(output: &str) -> Term {
    let mut term = printing(vec![format!("{output}\r\nEND")]);
    term.keys("x");
    term.wait(|text| text.contains("END"));
    term.keys("ESC");
    term
}

/// The same terminal in insert state, whose program prints the next of `pieces` at each key.
fn printing(pieces: Vec<String>) -> Term {
    let mut ed = edom_dist::editor();
    ed.set_evil(true);
    let (wake, woken) = channel();
    ed.set_background_waker(Arc::new(move || {
        let _ = wake.send(());
    }));
    ed.set_fetcher(Arc::new(MemNet::new()));
    let processes = Arc::new(MemProcesses::new());
    // Nothing is printed before the terminal has its size.
    processes.pty_program("prints", move |_| {
        let mut pieces = pieces.clone().into_iter();
        FakeTerminal::new("", move |_| FakeReply {
            output: pieces.next().unwrap_or_default().into_bytes(),
            exit: None,
        })
    });
    ed.set_process_runner(processes);
    ed.set_terminal_shell("prints");
    ed.run_command("terminal", None);
    let buffer = ed.current_buffer();
    ed.set_terminal_size(buffer, COLS as u16, 12);
    Term { ed, buffer, woken }
}

impl Term {
    fn keys(&mut self, keys: &str) {
        for chord in keys.parse::<KeySeq>().expect("key syntax").chords() {
            self.ed.handle_key(*chord);
        }
    }

    fn text(&self) -> String {
        self.ed.buffer(self.buffer).unwrap().text()
    }

    fn wait(&mut self, done: impl Fn(&str) -> bool) {
        let started = Instant::now();
        loop {
            self.ed.poll_background();
            if done(&self.text()) {
                return;
            }
            assert!(
                started.elapsed() < Duration::from_secs(15),
                "{}",
                self.text()
            );
            let _ = self.woken.recv_timeout(Duration::from_millis(20));
        }
    }

    /// The position of the first `needle` in the buffer.
    fn at(&self, needle: &str) -> usize {
        let text = self.text();
        let byte = text
            .find(needle)
            .unwrap_or_else(|| panic!("{needle}: {text}"));
        text[..byte].chars().count()
    }

    /// The address opened from the first character of `needle`.
    fn url(&self, needle: &str) -> Option<String> {
        self.ed
            .terminal_url_at(self.buffer, self.at(needle))
            .map(|link| link.uri)
    }

    fn put_point(&mut self, needle: &str) {
        let at = self.at(needle);
        let window = self.ed.selected_window();
        self.ed.set_window_point(window, at).unwrap();
    }

    fn pages(&self) -> Vec<String> {
        self.ed
            .buffers()
            .into_iter()
            .filter_map(|b| self.ed.page(b).map(|page| page.url().to_owned()))
            .collect()
    }
}

/// `RET` in normal state opens the URL under point and says where it goes; `g x` does too.
// spec: platform/terminals#R178
#[test]
fn ret_on_a_url_opens_it() {
    for keys in ["RET", "g x"] {
        let mut term = terminal("see https://example.com/docs?a=1#top, then\r\nmore");
        term.put_point("ple.com");
        term.keys(keys);
        assert_eq!(term.pages(), ["https://example.com/docs?a=1#top"], "{keys}");
        assert_eq!(
            term.ed.message(),
            Some("Following https://example.com/docs?a=1#top")
        );
        assert_ne!(term.ed.current_buffer(), term.buffer, "the page is shown");
    }
}

/// Anywhere else, with a count and after an operator, `RET` is evil's.
// spec: platform/terminals#R178
#[test]
fn ret_elsewhere_moves_down_as_before() {
    let mut term = terminal("a https://example.com/ b\r\n  second\r\nthird\r\nfourth");
    let moved = |term: &mut Term, from: &str, keys: &str, command: &str| {
        term.put_point(from);
        term.keys(keys);
        let after = term.ed.point();
        term.put_point(from);
        term.ed.run_command(command, None);
        (after, term.ed.point())
    };
    let (ret, evil) = moved(&mut term, "a https", "RET", "evil-ret");
    assert_eq!(ret, evil);
    assert_eq!(ret, term.at("second"));
    // The blank after the URL is not the URL.
    let (ret, evil) = moved(&mut term, " b\n", "RET", "evil-ret");
    assert_eq!(ret, evil);
    term.put_point("https");
    term.keys("2 RET");
    assert_eq!(term.ed.point(), term.at("third"));
    // An operator takes it as its motion.
    term.put_point("https");
    term.keys("y RET");
    assert_eq!(
        term.ed.kill_ring().last().map(String::as_str),
        Some("a https://example.com/ b\n  second\n")
    );
    assert!(term.pages().is_empty());
}

/// What ends the sentence or the brackets around a URL is not the URL's; balanced brackets
/// in it are.
// spec: platform/terminals#R179
#[test]
fn a_url_ends_where_the_text_around_it_goes_on() {
    for (shown, url) in [
        ("https://a.example/x.", "https://a.example/x"),
        ("https://a.example/x?!", "https://a.example/x"),
        ("(https://a.example/x)", "https://a.example/x"),
        ("(see https://a.example/x).", "https://a.example/x"),
        (
            "https://a.example/Rust_(game)",
            "https://a.example/Rust_(game)",
        ),
        (
            "(https://a.example/Rust_(game))",
            "https://a.example/Rust_(game)",
        ),
        ("[x](https://a.example/x)", "https://a.example/x"),
        ("\"https://a.example/x\"", "https://a.example/x"),
        ("'https://a.example/x',", "https://a.example/x"),
        ("<https://a.example/x>", "https://a.example/x"),
        ("`https://a.example/x`", "https://a.example/x"),
        ("**https://a.example/x**", "https://a.example/x"),
        ("https://a.example/x\u{2502}", "https://a.example/x"),
        ("HTTPS://a.example/x", "HTTPS://a.example/x"),
        ("http://[::1]:80/x?a[]=1", "http://[::1]:80/x?a[]=1"),
        ("\u{4f60} https://a.example/x", "https://a.example/x"),
    ] {
        let term = terminal(shown);
        let needle = &url[..4];
        assert_eq!(term.url(needle).as_deref(), Some(url), "{shown}");
    }
    // The bracket and the full stop themselves are no link.
    let term = terminal("(https://a.example/x).");
    assert_eq!(term.url(")."), None);
    assert_eq!(term.url("(h"), None);
}

/// Only `http:` and `https:` open by `RET` or a click, whether the text shows the address
/// or a program put it behind other text; nothing opens unasked.
// spec: platform/terminals#R178, platform/terminals#R40
#[test]
fn no_other_scheme_opens() {
    for address in [
        "file:///etc/hosts",
        "javascript:alert(1)",
        "vscode://open?x",
        "mailto:a@b.example",
        "https://",
    ] {
        let mut term = terminal(&format!(
            "{address}\r\n\x1b]8;;{address}\x07words\x1b]8;;\x07\r\nlast"
        ));
        assert!(term.pages().is_empty(), "nothing by itself");
        for needle in [&address[..4], "words"] {
            assert_eq!(term.url(needle), None, "{address}");
            term.put_point(needle);
            term.keys("RET");
            assert!(term.ed.minibuffer().is_none(), "{address}");
        }
        // What a click would hand the command is held to the same.
        let args = vec![Value::Str(address.to_owned()), Value::Str(String::new())];
        term.ed
            .run_command_with_args("terminal-follow-link", None, args);
        assert!(term.ed.minibuffer().is_none(), "{address}");
        // g x asks about a file, and refuses the rest.
        term.put_point("words");
        term.keys("g x");
        assert_eq!(
            term.ed.minibuffer().is_some(),
            address.starts_with("file:"),
            "{address}"
        );
        assert!(term.pages().is_empty(), "{address}");
    }
}

/// A hyperlink (OSC 8) opens its address, which is said; one whose text names another host
/// is asked about first.
// spec: platform/terminals#R40, platform/terminals#R178
#[test]
fn ret_on_a_hyperlink_opens_its_address() {
    let mut term = terminal("\x1b]8;;https://example.com/docs\x07the docs\x1b]8;;\x07\r\nlast");
    term.put_point("docs");
    term.keys("RET");
    assert_eq!(term.pages(), ["https://example.com/docs"]);
    assert_eq!(
        term.ed.message(),
        Some("Following https://example.com/docs")
    );
    let mut term =
        terminal("\x1b]8;;http://evil.example/x\x07https://github.com/x\x1b]8;;\x07\r\nlast");
    term.put_point("github");
    term.keys("RET");
    let asked = term
        .ed
        .minibuffer()
        .map(|m| m.prompt().to_owned())
        .unwrap_or_default();
    assert!(asked.contains("http://evil.example/x"), "{asked}");
    assert!(term.pages().is_empty());
}

/// A program that breaks a hyperlink's long address over rows shows the address, not a
/// host that a later row happens to read as.
// spec: platform/terminals#R40
#[test]
fn a_hyperlinks_text_goes_over_the_rows_it_is_broken_onto() {
    let link = |text: &str| {
        format!("\x1b]8;;https://a.example/one/other.example/two\x07{text}\x1b]8;;\x07")
    };
    let term = terminal(&format!(
        "  {}\r\n  {}\r\n  {}",
        link("https://a.example/one/"),
        link("other.example/"),
        link("two")
    ));
    for needle in ["https", "other", "two"] {
        assert_eq!(
            term.ed.terminal_url_at(term.buffer, term.at(needle)),
            Some(TerminalLink {
                uri: "https://a.example/one/other.example/two".to_owned(),
                text: "https://a.example/one/other.example/two".to_owned(),
            }),
            "{needle}"
        );
    }
}

/// A URL the terminal wrapped is one, from any of its rows, on the screen and in the
/// scrollback.
// spec: platform/terminals#R179
#[test]
fn a_url_the_terminal_wrapped_is_whole_from_every_row() {
    let long = format!(
        "https://a.example/{}/mid/{}end",
        "p".repeat(40),
        "q".repeat(30)
    );
    for lines_after in [0, 30] {
        let after = "\r\nfiller".repeat(lines_after);
        let mut term = terminal(&format!("see {long} and more{after}"));
        // More output than the screen holds is taken from the scrollback a little later.
        term.wait(|text| text.contains("https"));
        for needle in ["https", "mid", "end"] {
            assert_eq!(
                term.url(needle).as_deref(),
                Some(long.as_str()),
                "{needle} with {lines_after} lines after\n{}",
                term.text()
            );
        }
        assert_eq!(term.url("and more"), None);
    }
}

/// The same when the output comes a little at a time: a row is seen full before the
/// terminal knows that it wraps, and lines go into the scrollback one by one.
// spec: platform/terminals#R179
#[test]
fn a_wrapped_url_printed_piece_by_piece_is_whole_in_the_scrollback() {
    let long = format!(
        "https://a.example/{}/mid/{}",
        "p".repeat(40),
        "q".repeat(20)
    );
    let mut pieces = vec![long[..COLS].to_owned(), long[COLS..].to_owned()];
    pieces.extend((0..20).map(|i| format!("\r\nline{i}.")));
    let mut term = printing(pieces);
    term.keys("x");
    term.wait(|text| text.contains(&long[..COLS]));
    term.keys("x");
    term.wait(|text| text.contains("qqq"));
    for i in 0..20 {
        assert_eq!(term.url("https").as_deref(), Some(long.as_str()), "{i}");
        assert_eq!(term.url("mid").as_deref(), Some(long.as_str()), "{i}");
        term.keys("x");
        term.wait(|text| text.contains(&format!("line{i}.")));
    }
    assert!(term.ed.terminal_grid(term.buffer).unwrap().rows.len() < 20);
}

/// A URL longer than a row that the program breaks itself, indenting what follows, as
/// Claude Code does, is put together.
// spec: platform/terminals#R179
#[test]
fn a_url_the_program_broke_over_indented_rows_is_put_together() {
    // Rows of 36 columns after an indent of 2, in a terminal of 40.
    let url = format!(
        "https://a.example/{}/mid/{}end",
        "p".repeat(40),
        "q".repeat(20)
    );
    let mut rows = Vec::new();
    let mut rest = url.as_str();
    while !rest.is_empty() {
        let (row, more) = rest.split_at(rest.len().min(36));
        rows.push(row);
        rest = more;
    }
    assert_eq!(rows.len(), 3);
    let shown = format!("\u{23fa} {}", rows.join("\r\n  "));
    for end in ["", " and more", ".\r\n\r\n  Next"] {
        let term = terminal(&format!("{shown}{end}"));
        for needle in ["https", rows[1], "end"] {
            assert_eq!(
                term.url(needle).as_deref(),
                Some(url.as_str()),
                "{needle}{end:?}\n{}",
                term.text()
            );
        }
    }
    // It may start after other words of its row.
    let term = terminal(&format!(
        "  see {}\r\n  {}\r\n  {} x",
        &url[..32],
        &url[32..68],
        &url[68..]
    ));
    for needle in ["https", "end"] {
        assert_eq!(term.url(needle).as_deref(), Some(url.as_str()), "{needle}");
    }
}

/// Rows that do not show a broken word are not put together.
// spec: platform/terminals#R179
#[test]
fn a_url_does_not_take_in_the_line_after_it() {
    let edge = format!("https://a.example/{}", "p".repeat(16));
    let full = format!("https://a.example/{}", "p".repeat(18));
    for (output, url) in [
        // Far from the edge.
        (
            "  https://a.example/x\r\n  word".to_owned(),
            "https://a.example/x",
        ),
        // At the edge after other words: it would have fitted a row of its own.
        (
            "  some text https://a.example/pppppppp\r\n  word more".to_owned(),
            "https://a.example/pppppppp",
        ),
        // The next row goes further right than the edge.
        (
            format!("  {edge}\r\n  word that goes on to the far end xx"),
            edge.as_str(),
        ),
        // The next row is an item of a list, or a URL of its own, or starts further right.
        (format!("  {full}\r\n  - item"), full.as_str()),
        (format!("  {full}\r\n  2. item"), full.as_str()),
        (format!("  {full}\r\n  https://b.example/"), full.as_str()),
        (format!("  {full}\r\n      word"), full.as_str()),
        (format!("  {full}\r\n\r\n  word"), full.as_str()),
    ] {
        let term = terminal(&output);
        assert_eq!(term.url("https").as_deref(), Some(url), "{output}");
        if output.contains("word") {
            assert_eq!(term.url("word"), None, "{output}");
        }
    }
}
