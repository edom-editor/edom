//! PDF buffers that follow their file, and SyncTeX's searches between a PDF and its source
//! (spec/web/pdf.md R5 revised, R121 to R128), without a host: the test plays the host's
//! PDF view, as `pdf.rs` does, and the files are in memory.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use edom_core::{BufferId, Editor, MemFs, PdfCommand, PdfEvent, PdfPageText, PdfPos, PdfReveal};

/// The fixture of `core/src/pdf/synctex.rs`: two pages of `/home/me/paper/main.tex`.
const SYNCTEX: &str = include_str!("../src/pdf/testdata/paper.synctex");

/// A PDF's bytes, whole: what the watcher takes as written.
const WHOLE: &[u8] = b"%PDF-1.5\n1 0 obj\n<<>>\nendobj\ntrailer\n<<>>\n%%EOF\n";

fn gzip(text: &[u8]) -> Vec<u8> {
    let mut out = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 3];
    out.extend(miniz_oxide::deflate::compress_to_vec(text, 6));
    out.extend([0, 0, 0, 0]);
    out.extend(u32::try_from(text.len()).unwrap().to_le_bytes());
    out
}

/// Pages as `pdf.rs` makes them: two US Letter pages, four lines on the first.
fn pages() -> Vec<PdfPageText> {
    let one = PdfPageText::lines(
        612.0,
        792.0,
        &[
            (72.0, 700.0, 10.0, "Alpha beta, gamma."),
            (72.0, 686.0, 10.0, "Delta epsilon zeta."),
            (72.0, 672.0, 10.0, "Second paragraph starts"),
            (72.0, 658.0, 10.0, "here and ends."),
        ],
    );
    let two = PdfPageText::lines(
        612.0,
        792.0,
        &[
            (72.0, 700.0, 10.0, "Page two text."),
            (72.0, 660.0, 10.0, "After a gap comes more."),
        ],
    );
    vec![one, two]
}

/// The editor with evil on, a host, and a LaTeX project in `/home/me/paper`: `main.pdf`,
/// its SyncTeX file, and the sources it names.
fn editor() -> (Editor, Arc<MemFs>) {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me");
    fs.add_file("/home/me/paper/main.pdf", WHOLE);
    fs.add_file("/home/me/paper/main.synctex.gz", gzip(SYNCTEX.as_bytes()));
    let main: String = (1..=30).map(|n| format!("line {n} of main\n")).collect();
    fs.add_file("/home/me/paper/main.tex", main);
    let chapter: String = (1..=10).map(|n| format!("chapter line {n}\n")).collect();
    fs.add_file("/home/me/paper/chapter.tex", chapter);
    let mut ed = Editor::new();
    ed.set_file_system(fs.clone());
    ed.set_web_host(true);
    ed.set_evil(true);
    (ed, fs)
}

/// Answer the view's open (or reload) with `pages` and every page's text.
fn load(ed: &mut Editor, buffer: BufferId) {
    let pages = pages();
    ed.pdf_event(
        buffer,
        PdfEvent::Opened {
            pages: pages.len(),
            outline: Vec::new(),
            title: None,
        },
    );
    for (index, text) in pages.into_iter().enumerate() {
        ed.pdf_event(buffer, PdfEvent::Page { index, text });
    }
}

fn open(ed: &mut Editor) -> BufferId {
    let buffer = ed
        .open_file("/home/me/paper/main.pdf")
        .expect("the PDF opens");
    assert!(ed.is_pdf(buffer));
    load(ed, buffer);
    ed.take_pdf_commands();
    buffer
}

fn cursor(ed: &Editor, buffer: BufferId) -> PdfPos {
    ed.pdf_info(buffer).expect("a PDF").cursor
}

fn reloads(commands: &[PdfCommand], buffer: BufferId) -> usize {
    commands
        .iter()
        .filter(|c| {
            matches!(c, PdfCommand::Reload { buffer: b, path }
            if *b == buffer && path == Path::new("/home/me/paper/main.pdf"))
        })
        .count()
}

fn wait_for(ed: &mut Editor, what: &str, done: impl Fn(&Editor) -> bool) {
    let start = Instant::now();
    loop {
        ed.poll_background();
        if done(ed) {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "timed out: {what}; message {:?}",
            ed.message()
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// One point of SyncTeX's units (sp, with `Unit:1`) in big points.
fn bp(sp: i32) -> f32 {
    (f64::from(sp) / 65_781.76) as f32
}

// spec: web/pdf#R5, web/pdf#R121, web/pdf#R122
#[test]
fn a_rewritten_pdf_is_shown_again_on_the_same_page() {
    let (mut ed, fs) = editor();
    let b = open(&mut ed);
    // The cursor on the second page, as after reading on.
    ed.handle_key(edom_core::KeyChord::char('J'));
    let before = cursor(&ed, b);
    assert_eq!(before.page, 1);
    ed.take_pdf_commands();
    assert!(!ed.pdf_check_files_now(), "nothing changed");
    // A build writes the file: seen, but not taken until it has settled.
    let mut new = WHOLE.to_vec();
    new.extend(b"% a second build\n%%EOF\n");
    fs.add_file("/home/me/paper/main.pdf", &new);
    assert!(!ed.pdf_check_files_now(), "just written: not yet");
    fs.advance(Duration::from_millis(300));
    assert!(ed.pdf_check_files_now(), "settled: reloaded");
    let commands = ed.take_pdf_commands();
    assert_eq!(reloads(&commands, b), 1, "{commands:?}");
    // Once is enough.
    fs.advance(Duration::from_millis(300));
    assert!(!ed.pdf_check_files_now());
    // While the view reloads the buffer shows what it showed.
    assert_eq!(ed.pdf_mode_line(b).as_deref(), Some("2/2"));
    // The view answers with the new document: the cursor stays on its page, and no Show
    // asks the view to scroll (the host keeps its place, R122).
    load(&mut ed, b);
    assert_eq!(cursor(&ed, b), before);
    let commands = ed.take_pdf_commands();
    assert!(
        commands.iter().all(|c| !matches!(
            c,
            PdfCommand::Show {
                reveal: PdfReveal::Cursor | PdfReveal::Page { .. },
                ..
            }
        )),
        "{commands:?}"
    );
    let text = ed.buffer(b).unwrap().text();
    assert!(text.contains("Page two text."), "{text:?}");
}

// spec: web/pdf#R121
#[test]
fn a_pdf_half_written_is_waited_for() {
    let (mut ed, fs) = editor();
    let b = open(&mut ed);
    // Written in place, the end not there yet.
    fs.add_file("/home/me/paper/main.pdf", b"%PDF-1.5\n1 0 obj\n<<>>\n");
    fs.advance(Duration::from_millis(300));
    ed.pdf_check_files_now();
    fs.advance(Duration::from_millis(300));
    assert!(!ed.pdf_check_files_now(), "no %%EOF: not whole");
    // Gone for a moment, as between a write and a rename: nothing.
    fs.remove("/home/me/paper/main.pdf");
    fs.advance(Duration::from_millis(300));
    assert!(!ed.pdf_check_files_now());
    fs.add_file("/home/me/paper/main.pdf", WHOLE);
    ed.pdf_check_files_now();
    fs.advance(Duration::from_millis(300));
    assert!(ed.pdf_check_files_now(), "whole now");
    assert_eq!(reloads(&ed.take_pdf_commands(), b), 1);
}

// spec: web/pdf#R122
#[test]
fn a_reload_the_view_cannot_read_keeps_the_old_document() {
    let (mut ed, fs) = editor();
    let b = open(&mut ed);
    fs.add_file("/home/me/paper/main.pdf", WHOLE);
    ed.revert_buffer(b)
        .expect("revert-buffer reloads a PDF at once");
    assert_eq!(reloads(&ed.take_pdf_commands(), b), 1);
    ed.pdf_event(
        b,
        PdfEvent::Failed {
            message: "the file is not a PDF PDFKit can read".to_owned(),
        },
    );
    assert_eq!(
        ed.message(),
        Some("Cannot reload the PDF: the file is not a PDF PDFKit can read")
    );
    let info = ed.pdf_info(b).unwrap();
    assert!(info.opened && info.failed.is_none());
    assert_eq!(info.pages_arrived, 2);
    // The mode line is the old document's.
    assert_eq!(ed.pdf_mode_line(b).as_deref(), Some("1/2"));
    assert_eq!(ed.pdf_info(b).unwrap().reloading, 0);
}

// spec: web/pdf#R121
#[test]
fn without_auto_revert_a_pdf_stays_as_it_was() {
    let (mut ed, fs) = editor();
    let b = open(&mut ed);
    ed.set_global_auto_revert_mode(false);
    fs.add_file("/home/me/paper/main.pdf", WHOLE);
    ed.pdf_check_files_now();
    fs.advance(Duration::from_millis(300));
    assert!(!ed.pdf_check_files_now());
    // auto-revert-mode in the buffer itself follows it again.
    ed.set_auto_revert_mode(b, true).unwrap();
    ed.pdf_check_files_now();
    fs.advance(Duration::from_millis(300));
    assert!(ed.pdf_check_files_now());
    assert_eq!(reloads(&ed.take_pdf_commands(), b), 1);
}

// spec: web/pdf#R123
#[test]
fn a_pdf_that_could_not_be_read_is_opened_again_when_rewritten() {
    let (mut ed, fs) = editor();
    let b = ed.open_file("/home/me/paper/main.pdf").unwrap();
    ed.take_pdf_commands();
    ed.pdf_event(
        b,
        PdfEvent::Failed {
            message: "the file is not a PDF PDFKit can read".to_owned(),
        },
    );
    assert_eq!(ed.pdf_mode_line(b).as_deref(), Some("unreadable"));
    let mut new = WHOLE.to_vec();
    new.extend(b"%%EOF\n");
    fs.add_file("/home/me/paper/main.pdf", &new);
    ed.pdf_check_files_now();
    fs.advance(Duration::from_millis(300));
    assert!(ed.pdf_check_files_now());
    let commands = ed.take_pdf_commands();
    assert!(
        commands
            .iter()
            .any(|c| matches!(c, PdfCommand::Open { buffer, .. } if *buffer == b)),
        "{commands:?}"
    );
    load(&mut ed, b);
    assert_eq!(ed.pdf_mode_line(b).as_deref(), Some("1/2"));
}

// spec: web/pdf#R125, web/pdf#R128
#[test]
fn a_command_click_visits_the_line_that_made_it() {
    let (mut ed, _) = editor();
    let b = open(&mut ed);
    // The second line of the first paragraph (main.tex line 12), as SyncTeX places it.
    ed.pdf_event(
        b,
        PdfEvent::SyncClick {
            page: 0,
            x: bp(6_000_000),
            y: 792.0 - bp(7_700_000),
        },
    );
    wait_for(&mut ed, "the source", |ed| {
        ed.buffer_name(ed.current_buffer()) == Some("main.tex")
    });
    let line = ed.buffer(ed.current_buffer()).unwrap().line_of(ed.point());
    assert_eq!(line, 11, "line 12, from 0");
    assert_eq!(ed.message(), Some("SyncTeX: ~/paper/main.tex:12"));
    // The PDF is still shown, beside it.
    assert!(!ed.buffer_windows(b).is_empty());
}

// spec: web/pdf#R125
#[test]
fn g_d_in_a_pdf_visits_the_line_at_its_cursor() {
    let (mut ed, _) = editor();
    let b = open(&mut ed);
    let described = ed
        .describe_key(&"g d".parse().unwrap())
        .map(|d| d.command.clone());
    assert_eq!(described.as_deref(), Some("pdf-sync-backward-search"));
    let described = ed
        .describe_key(&"C-c C-g".parse().unwrap())
        .map(|d| d.command.clone());
    assert_eq!(described.as_deref(), Some("pdf-sync-backward-search"));
    // The cursor is on "Alpha", above every line of the SyncTeX file: the nearest line.
    assert_eq!(cursor(&ed, b), PdfPos { page: 0, index: 0 });
    ed.handle_key(edom_core::KeyChord::char('g'));
    ed.handle_key(edom_core::KeyChord::char('d'));
    wait_for(&mut ed, "the source", |ed| {
        ed.buffer_name(ed.current_buffer()) == Some("main.tex")
    });
    let line = ed.buffer(ed.current_buffer()).unwrap().line_of(ed.point());
    assert_eq!(line, 10, "line 11, from 0");
}

// spec: web/pdf#R126
#[test]
fn forward_search_puts_the_cursor_on_the_line() {
    let (mut ed, _) = editor();
    let b = open(&mut ed);
    ed.pdf_sync_forward(b, Path::new("/home/me/paper/main.tex"), 12)
        .unwrap();
    wait_for(&mut ed, "the place", |ed| cursor(ed, b).index > 0);
    // Line 12's box is 117.7 points down: the line of text there, its first character.
    assert_eq!(cursor(&ed, b).page, 0);
    assert_eq!(ed.pdf_cursor_char(b), Some('S'));
    let commands = ed.take_pdf_commands();
    assert!(
        commands.iter().any(|c| matches!(
            c,
            PdfCommand::Show {
                buffer,
                reveal: PdfReveal::Cursor,
                ..
            } if *buffer == b
        )),
        "{commands:?}"
    );
    // A file that is not one of the PDF's sources.
    ed.pdf_sync_forward(b, Path::new("/home/me/paper/other.tex"), 3)
        .unwrap();
    wait_for(&mut ed, "the answer", |ed| {
        ed.message().is_some_and(|m| m.starts_with("SyncTeX:"))
    });
    assert_eq!(
        ed.message(),
        Some("SyncTeX: other.tex:3 is not in main.pdf")
    );
}

// spec: web/pdf#R126
#[test]
fn forward_search_during_a_reload_waits_for_the_new_pages() {
    let (mut ed, _) = editor();
    let b = open(&mut ed);
    ed.revert_buffer(b).unwrap();
    ed.take_pdf_commands();
    ed.pdf_sync_forward(b, Path::new("/home/me/paper/chapter.tex"), 3)
        .unwrap();
    // The answer comes before the view has reloaded: kept.
    wait_for(&mut ed, "the answer", |ed| {
        ed.pdf_info(b).unwrap().sync_pending
    });
    assert_eq!(ed.pdf_info(b).unwrap().reloading, 1);
    assert_eq!(cursor(&ed, b).page, 0);
    load(&mut ed, b);
    assert_eq!(cursor(&ed, b).page, 1, "page two, where chapter.tex is");
}

// spec: web/pdf#R124
#[test]
fn without_a_synctex_file_the_search_says_how_to_make_one() {
    let (mut ed, fs) = editor();
    fs.remove("/home/me/paper/main.synctex.gz");
    let b = open(&mut ed);
    let error = ed
        .pdf_sync_forward(b, Path::new("/home/me/paper/main.tex"), 1)
        .unwrap_err();
    assert_eq!(
        error.message,
        "No SyncTeX file beside main.pdf: compile it with -synctex=1"
    );
    // A plain one is read too.
    fs.add_file("/home/me/paper/main.synctex", SYNCTEX);
    ed.pdf_sync_forward(b, Path::new("/home/me/paper/main.tex"), 12)
        .unwrap();
    wait_for(&mut ed, "the place", |ed| cursor(ed, b).index > 0);
}

// spec: web/pdf#R127, web/pdf#R128
#[test]
fn a_hostile_synctex_file_is_refused_or_names_nothing_that_is_not_there() {
    let (mut ed, fs) = editor();
    let b = open(&mut ed);
    // A record naming a file that is not there.
    fs.add_file(
        "/home/me/paper/main.synctex",
        "SyncTeX Version:1\nInput:1:/nowhere/\u{202e}evil.tex\nUnit:1\nX Offset:0\n\
         Y Offset:0\nContent:\n{1\n(1,3:0,7090176:40000000,7090176,0\n)\n}1\n",
    );
    fs.remove("/home/me/paper/main.synctex.gz");
    ed.pdf_event(
        b,
        PdfEvent::SyncClick {
            page: 0,
            x: 80.0,
            y: 700.0,
        },
    );
    wait_for(&mut ed, "the answer", |ed| {
        ed.message().is_some_and(|m| m.starts_with("SyncTeX:"))
    });
    // Cleaned of the character that reverses text, and nothing opened.
    assert_eq!(
        ed.message(),
        Some("SyncTeX: /nowhere/evil.tex is not there")
    );
    assert_eq!(ed.current_buffer(), b);
    // Not a SyncTeX file at all.
    fs.add_file("/home/me/paper/main.synctex", "%PDF-1.4\n");
    ed.pdf_event(
        b,
        PdfEvent::SyncClick {
            page: 0,
            x: 80.0,
            y: 700.0,
        },
    );
    wait_for(&mut ed, "the answer", |ed| {
        ed.message() == Some("SyncTeX: This is not a SyncTeX file")
    });
}

// spec: web/pdf#R129
#[test]
fn a_rewritten_image_is_shown_again() {
    let (mut ed, fs) = editor();
    fs.add_file("/home/me/plot.png", "one");
    let b = ed.open_file("/home/me/plot.png").expect("the image opens");
    load(&mut ed, b);
    ed.take_pdf_commands();
    fs.add_file("/home/me/plot.png", "another");
    // No `%%EOF` to wait for: settled is enough.
    ed.pdf_check_files_now();
    fs.advance(Duration::from_millis(300));
    assert!(ed.pdf_check_files_now());
    assert!(ed
        .take_pdf_commands()
        .iter()
        .any(|c| matches!(c, PdfCommand::Reload { buffer, .. } if *buffer == b)));
}
