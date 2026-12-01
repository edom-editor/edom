//! Links and files other applications ask edom to open (WV-0057, SEC-0079), without a
//! window: the test plays the front end that received macOS's Apple events.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use edom_core::{
    Editor, KeyChord, KeySeq, MemFs, MemNet, SystemOpen, WebCommand, SYSTEM_OPEN_BURST,
    SYSTEM_OPEN_WINDOW,
};

fn type_str(ed: &mut Editor, text: &str) {
    for c in text.chars() {
        ed.handle_key(KeyChord::char(c));
    }
}

fn keys(ed: &mut Editor, seq: &str) {
    let seq: KeySeq = seq.parse().expect("key syntax");
    for chord in seq.chords() {
        ed.handle_key(*chord);
    }
}

fn answer(ed: &mut Editor, text: &str) {
    type_str(ed, text);
    keys(ed, "RET");
}

/// An editor whose host shows pages and PDFs, with a text file and a PDF.
fn editor() -> Editor {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me");
    fs.add_file("/home/me/notes.txt", "notes\n");
    fs.add_file("/home/me/paper.pdf", "%PDF-1.4 not really");
    let mut ed = Editor::new();
    ed.set_file_system(fs);
    ed.set_fetcher(Arc::new(MemNet::new()));
    ed.set_web_host(true);
    ed
}

fn urls(urls: &[&str]) -> SystemOpen {
    SystemOpen {
        urls: urls.iter().map(|u| (*u).to_owned()).collect(),
        files: Vec::new(),
    }
}

/// The URLs the host was told to open, in order.
fn opened(ed: &mut Editor) -> Vec<String> {
    ed.take_web_commands()
        .into_iter()
        .filter_map(|c| match c {
            WebCommand::Open { url, profile, .. } => {
                assert_eq!(profile, "default");
                Some(url)
            }
            _ => None,
        })
        .collect()
}

#[test]
fn an_https_link_opens_in_a_new_page_shown_and_the_window_comes_forward() {
    let mut ed = editor();
    let before = ed.current_buffer();
    ed.open_from_system(urls(&["https://example.org/a"]), Instant::now());
    assert_eq!(opened(&mut ed), ["https://example.org/a"]);
    assert_ne!(ed.current_buffer(), before);
    assert!(ed.is_web_page(ed.current_buffer()));
    assert!(ed.take_raise_request());
    assert_eq!(
        ed.message(),
        Some("Opened https://example.org/a for another application")
    );
    // A second link: a page of its own beside the first.
    let first = ed.current_buffer();
    ed.open_from_system(urls(&["http://example.org/b"]), Instant::now());
    assert_eq!(opened(&mut ed), ["http://example.org/b"]);
    assert_ne!(ed.current_buffer(), first);
    assert!(ed.is_web_page(first));
}

// spec: shell/app#R87
#[test]
fn other_schemes_are_refused_and_said() {
    let mut ed = editor();
    let before = ed.current_buffer();
    for bad in [
        "javascript:alert(1)",
        "data:text/html,<script>alert(1)</script>",
        "file:///etc/passwd",
        "ftp://example.org/",
        "mailto:me@example.org",
        "not a url",
    ] {
        ed.open_from_system(urls(&[bad]), Instant::now());
        assert!(opened(&mut ed).is_empty(), "{bad}");
        assert_eq!(ed.current_buffer(), before, "{bad}");
        assert!(!ed.take_raise_request(), "{bad}");
        let message = ed.message().unwrap_or_default().to_owned();
        assert!(
            message.starts_with("Refused to open for another application"),
            "{bad}: {message}"
        );
    }
    // Refused ones do not count towards a burst, and do not hold back the good one.
    ed.open_from_system(
        urls(&["javascript:x", "https://example.org/ok", "data:,x"]),
        Instant::now(),
    );
    assert_eq!(opened(&mut ed), ["https://example.org/ok"]);
}

// spec: web/pdf#R1
#[test]
fn files_open_as_find_file_opens_them_and_pdfs_in_pdf_buffers() {
    let mut ed = editor();
    ed.open_from_system(
        SystemOpen {
            urls: Vec::new(),
            files: vec![PathBuf::from("/home/me/notes.txt")],
        },
        Instant::now(),
    );
    assert_eq!(ed.text(), "notes\n");
    assert!(ed.take_raise_request());
    ed.open_from_system(
        SystemOpen {
            urls: Vec::new(),
            files: vec![PathBuf::from("/home/me/paper.pdf")],
        },
        Instant::now(),
    );
    assert!(ed.is_pdf(ed.current_buffer()));
    // A relative path is refused.
    let shown = ed.current_buffer();
    ed.open_from_system(
        SystemOpen {
            urls: Vec::new(),
            files: vec![PathBuf::from("notes.txt")],
        },
        Instant::now(),
    );
    assert_eq!(ed.current_buffer(), shown);
    assert!(ed.message().unwrap_or_default().starts_with("Refused"));
}

// spec: shell/app#R87
#[test]
fn a_burst_is_asked_about_once_and_no_opens_none() {
    let mut ed = editor();
    let now = Instant::now();
    // Up to the limit, one by one as macOS sends them: no question.
    for i in 0..SYSTEM_OPEN_BURST {
        ed.open_from_system(urls(&[&format!("https://example.org/{i}")]), now);
    }
    assert_eq!(opened(&mut ed).len(), SYSTEM_OPEN_BURST);
    assert!(ed.minibuffer().is_none());
    // One more within the window: asked, and more join the question.
    for i in 0..100 {
        ed.open_from_system(urls(&[&format!("https://example.org/more/{i}")]), now);
    }
    assert!(ed.minibuffer().is_some(), "asked");
    assert!(
        opened(&mut ed).is_empty(),
        "nothing opened before the answer"
    );
    assert_eq!(ed.system_open_waiting(), 100);
    answer(&mut ed, "no");
    assert!(ed.minibuffer().is_none());
    assert!(opened(&mut ed).is_empty());
    assert_eq!(ed.system_open_waiting(), 0);
    assert_eq!(
        ed.message(),
        Some("Did not open 100 items for other applications")
    );

    // Again, answered yes: all of them open.
    let many: Vec<String> = (0..7)
        .map(|i| format!("https://example.org/y/{i}"))
        .collect();
    let refs: Vec<&str> = many.iter().map(String::as_str).collect();
    ed.open_from_system(urls(&refs), now);
    assert!(ed.minibuffer().is_some());
    answer(&mut ed, "yes");
    assert_eq!(opened(&mut ed), many);
    assert_eq!(ed.message(), Some("Opened 7 items for other applications"));

    // Dismissed with C-g: as no.
    ed.open_from_system(urls(&refs), now);
    assert!(ed.minibuffer().is_some());
    keys(&mut ed, "C-g");
    assert!(ed.system_open_poll(now));
    assert!(opened(&mut ed).is_empty());
    assert_eq!(ed.system_open_waiting(), 0);
}

// spec: shell/app#R87
#[test]
fn the_burst_counts_only_the_recent_window() {
    let mut ed = editor();
    let start = Instant::now();
    for i in 0..SYSTEM_OPEN_BURST {
        ed.open_from_system(urls(&[&format!("https://example.org/{i}")]), start);
    }
    let later = start + SYSTEM_OPEN_WINDOW + Duration::from_millis(1);
    ed.open_from_system(urls(&["https://example.org/later"]), later);
    assert!(ed.minibuffer().is_none(), "not a burst any more");
    assert_eq!(opened(&mut ed).len(), SYSTEM_OPEN_BURST + 1);
}

// spec: shell/app#R87
#[test]
fn nothing_opens_under_a_prompt_and_what_came_opens_after_it() {
    let mut ed = editor();
    keys(&mut ed, "C-x C-f");
    assert!(ed.minibuffer().is_some());
    ed.open_from_system(urls(&["https://example.org/wait"]), Instant::now());
    assert!(opened(&mut ed).is_empty());
    assert_eq!(ed.system_open_waiting(), 1);
    assert!(ed
        .message()
        .unwrap_or_default()
        .contains("they open when the prompt is answered"));
    // Polling while the prompt is open does nothing.
    assert!(!ed.system_open_poll(Instant::now()));
    keys(&mut ed, "C-g");
    assert!(ed.minibuffer().is_none());
    assert!(ed.system_open_poll(Instant::now()));
    assert_eq!(opened(&mut ed), ["https://example.org/wait"]);
}

/// A link from another application is shown as every page's address is: without its user
/// name and password, so `https://bank.example:pw@evil.example/` reads as `evil.example`
/// in the echo area and the new buffer's name (spec/web/browser-security.md#R68, #R12).
// spec: web/browser-security#R68
#[test]
fn a_link_from_another_application_is_shown_without_its_user_name() {
    let mut ed = editor();
    ed.open_from_system(
        urls(&["https://www.bank.example:secure-login@evil.example/x"]),
        Instant::now(),
    );
    assert_eq!(opened(&mut ed).len(), 1);
    let said = ed.message().unwrap_or_default().to_owned();
    assert!(!said.contains("bank.example"), "{said}");
    assert!(said.contains("evil.example"), "{said}");
    let name = ed
        .buffer_name(ed.current_buffer())
        .unwrap_or_default()
        .to_owned();
    assert!(!name.contains("bank.example"), "{name}");
}
