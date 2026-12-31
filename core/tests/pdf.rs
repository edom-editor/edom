//! PDF buffers (WV-0054) without a host: the test plays the host's PDF view. It takes the
//! editor's commands and reports the document's pages as PDFKit's text would come, made by
//! hand ([`PdfPageText::lines`]): motions, visual state, copying, search, pages, links,
//! opening routes and PDFs that arrive from web pages.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use edom_core::{
    BufferId, Editor, Effect, EvilState, KeyOutcome, KeySeq, MemFs, MemNet, PdfArrivalOutcome,
    PdfCommand, PdfEvent, PdfLink, PdfLinkTarget, PdfOutlineItem, PdfPageText, PdfPos, PdfRect,
    PdfReveal, PdfSource, PdfViewport, Value, WebCommand, WebEvent, WebPhase,
};

fn keys(ed: &mut Editor, seq: &str) -> KeyOutcome {
    let seq: KeySeq = seq.parse().expect("key syntax");
    let mut last = KeyOutcome::Pending;
    for chord in seq.chords() {
        last = ed.handle_key(*chord);
    }
    last
}

fn type_str(ed: &mut Editor, text: &str) {
    for c in text.chars() {
        ed.handle_key(edom_core::KeyChord::char(c));
    }
}

/// Page one: two paragraphs (the second's first line indented), a link on "here". Page
/// two: a paragraph and, after a gap, another.
fn pages() -> Vec<PdfPageText> {
    let mut one = PdfPageText::lines(
        612.0,
        792.0,
        &[
            (72.0, 700.0, 10.0, "Alpha beta, gamma."),
            (72.0, 686.0, 10.0, "Delta epsilon zeta."),
            (82.0, 672.0, 10.0, "Second paragraph starts"),
            (72.0, 658.0, 10.0, "here and ends."),
        ],
    );
    one.links.push(PdfLink {
        rect: PdfRect::new(72.0, 656.0, 20.0, 12.0),
        target: PdfLinkTarget::Page {
            page: 1,
            y: Some(665.0),
        },
    });
    one.links.push(PdfLink {
        rect: PdfRect::new(72.0, 698.0, 26.0, 12.0),
        target: PdfLinkTarget::Url("https://example.org/alpha".to_owned()),
    });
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

fn outline() -> Vec<PdfOutlineItem> {
    vec![
        PdfOutlineItem {
            title: "Introduction".to_owned(),
            depth: 0,
            page: 0,
            y: Some(710.0),
        },
        PdfOutlineItem {
            title: "Later".to_owned(),
            depth: 1,
            page: 1,
            y: Some(665.0),
        },
    ]
}

/// The editor with evil on, a host, and `/home/me/paper.pdf`.
fn editor() -> (Editor, Arc<MemFs>) {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me");
    fs.add_file("/home/me/paper.pdf", "%PDF-1.4 not really");
    fs.add_file("/home/me/notes.txt", "notes\n");
    let mut ed = Editor::new();
    ed.set_file_system(fs.clone());
    ed.set_fetcher(Arc::new(MemNet::new()));
    ed.set_web_host(true);
    ed.set_evil(true);
    (ed, fs)
}

/// Report the document of `buffer` as the host would: open, then every page.
fn load(ed: &mut Editor, buffer: BufferId) {
    let pages = pages();
    ed.pdf_event(
        buffer,
        PdfEvent::Opened {
            pages: pages.len(),
            outline: outline(),
            title: Some("A paper".to_owned()),
        },
    );
    for (index, text) in pages.into_iter().enumerate() {
        ed.pdf_event(buffer, PdfEvent::Page { index, text });
    }
}

fn open(ed: &mut Editor) -> BufferId {
    let buffer = ed.open_file("/home/me/paper.pdf").expect("the PDF opens");
    assert!(ed.is_pdf(buffer));
    let commands = ed.take_pdf_commands();
    assert!(
        commands
            .iter()
            .any(|c| matches!(c, PdfCommand::Open { buffer: b, path }
            if *b == buffer && path == Path::new("/home/me/paper.pdf"))),
        "{commands:?}"
    );
    load(ed, buffer);
    ed.take_pdf_commands();
    buffer
}

fn cursor(ed: &Editor, buffer: BufferId) -> PdfPos {
    ed.pdf_info(buffer).expect("a PDF").cursor
}

fn at(ed: &Editor, buffer: BufferId) -> char {
    ed.pdf_cursor_char(buffer).expect("a character")
}

// spec: web/pdf#R1, web/pdf#R2, web/pdf#R3, web/pdf#R7, web/pdf#R18, web/pdf#R46
#[test]
fn a_pdf_file_opens_in_a_pdf_buffer_that_visits_no_file() {
    let (mut ed, fs) = editor();
    let buffer = open(&mut ed);
    assert_eq!(ed.current_buffer(), buffer);
    assert_eq!(ed.buffer_name(buffer), Some("paper.pdf"));
    // Nothing would save text over the PDF.
    assert_eq!(ed.buffer_file(buffer), None);
    assert!(ed.save_buffer(buffer).is_err());
    assert_eq!(
        fs.file("/home/me/paper.pdf").unwrap(),
        b"%PDF-1.4 not really"
    );
    // The same file again is the same buffer.
    assert_eq!(ed.open_file("/home/me/paper.pdf").unwrap(), buffer);
    // The buffer's text is the document's.
    let text = ed.buffer(buffer).unwrap().text();
    assert!(text.starts_with("Alpha beta, gamma.\nDelta"), "{text:?}");
    assert!(text.contains("Page two text."));
    let info = ed.pdf_info(buffer).unwrap();
    assert_eq!((info.pages, info.pages_arrived), (2, 2));
    assert_eq!(
        info.source,
        PdfSource::File(PathBuf::from("/home/me/paper.pdf"))
    );
    assert_eq!(ed.pdf_mode_line(buffer).as_deref(), Some("1/2"));
}

#[test]
fn the_keys_of_a_pdf_buffer_are_its_own() {
    let (mut ed, _) = editor();
    open(&mut ed);
    let described = |ed: &Editor, key: &str| {
        ed.describe_key(&key.parse().unwrap())
            .map(|d| d.command.clone())
    };
    assert_eq!(described(&ed, "j").as_deref(), Some("pdf-next-line"));
    assert_eq!(
        described(&ed, "}").as_deref(),
        Some("pdf-forward-paragraph")
    );
    assert_eq!(described(&ed, "v").as_deref(), Some("pdf-visual"));
    assert_eq!(described(&ed, "/").as_deref(), Some("pdf-search"));
    assert_eq!(described(&ed, "s-c").as_deref(), Some("pdf-copy"));
    assert_eq!(described(&ed, "+").as_deref(), Some("pdf-zoom-in"));
    assert_eq!(described(&ed, "C-o").as_deref(), Some("pdf-back"));
}

// spec: web/pdf#R6, web/pdf#R15, web/pdf#R20, web/pdf#R21, web/pdf#R22, web/pdf#R23
#[test]
fn motions_move_the_cursor_over_the_text() {
    let (mut ed, _) = editor();
    let b = open(&mut ed);
    assert_eq!(at(&ed, b), 'A');
    keys(&mut ed, "w");
    assert_eq!(at(&ed, b), 'b');
    keys(&mut ed, "2 w");
    assert_eq!(at(&ed, b), 'g');
    keys(&mut ed, "e");
    assert_eq!(at(&ed, b), 'a');
    keys(&mut ed, "b b");
    assert_eq!(at(&ed, b), ',');
    keys(&mut ed, "$");
    assert_eq!(at(&ed, b), '.');
    keys(&mut ed, "0");
    assert_eq!(at(&ed, b), 'A');
    keys(&mut ed, "l l");
    assert_eq!(at(&ed, b), 'p');
    keys(&mut ed, "j");
    // The column is kept: "Delta", the third letter.
    assert_eq!(at(&ed, b), 'l');
    keys(&mut ed, "j");
    assert_eq!(
        at(&ed, b),
        'S',
        "the indented line starts at the column's x"
    );
    keys(&mut ed, "k k h");
    assert_eq!(at(&ed, b), 'l');
    keys(&mut ed, "G");
    assert_eq!((cursor(&ed, b).page, at(&ed, b)), (1, 'A'));
    keys(&mut ed, "g g");
    assert_eq!(cursor(&ed, b), PdfPos { page: 0, index: 0 });
    keys(&mut ed, "W W W");
    assert_eq!(at(&ed, b), 'D', "W crosses to the next line");
    keys(&mut ed, "2 G");
    assert_eq!((cursor(&ed, b).page, at(&ed, b)), (1, 'P'));
    // The host is asked to show the cursor where it went.
    let shown = ed.take_pdf_commands();
    assert!(
        shown.iter().any(
            |c| matches!(c, PdfCommand::Show { cursor: Some(pos), reveal, .. }
            if pos.page == 1 && *reveal == PdfReveal::Cursor)
        ),
        "{shown:?}"
    );
}

// spec: web/pdf#R24
#[test]
fn paragraphs_with_counts_and_in_visual_state() {
    let (mut ed, _) = editor();
    let b = open(&mut ed);
    keys(&mut ed, "}");
    assert_eq!((cursor(&ed, b).page, at(&ed, b)), (0, 'S'));
    keys(&mut ed, "}");
    assert_eq!((cursor(&ed, b).page, at(&ed, b)), (1, 'A'), "after the gap");
    keys(&mut ed, "{");
    assert_eq!((cursor(&ed, b).page, at(&ed, b)), (0, 'S'));
    keys(&mut ed, "g g 2 }");
    assert_eq!((cursor(&ed, b).page, at(&ed, b)), (1, 'A'));
    keys(&mut ed, "2 {");
    assert_eq!(cursor(&ed, b), PdfPos { page: 0, index: 0 });
    // v } selects to the end of the paragraph.
    keys(&mut ed, "v }");
    assert_eq!(
        ed.pdf_info(b).unwrap().selection.as_deref(),
        Some("Alpha beta, gamma.\nDelta epsilon zeta.")
    );
    keys(&mut ed, "y");
    assert_eq!(
        ed.kill_ring().last().map(String::as_str),
        Some("Alpha beta, gamma.\nDelta epsilon zeta.")
    );
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
}

// spec: web/pdf#R6, web/pdf#R30, web/pdf#R31, web/pdf#R32, web/pdf#R33
#[test]
fn visual_states_select_and_y_copies_to_the_kill_ring() {
    let (mut ed, _) = editor();
    let b = open(&mut ed);
    keys(&mut ed, "w v e");
    assert_eq!(ed.evil_state(), Some(EvilState::Visual { linewise: false }));
    assert_eq!(ed.pdf_info(b).unwrap().selection.as_deref(), Some("beta"));
    keys(&mut ed, "j");
    assert_eq!(
        ed.pdf_info(b).unwrap().selection.as_deref(),
        Some("beta, gamma.\nDelta epsi")
    );
    // The host is shown the selection.
    let shown = ed.take_pdf_commands();
    assert!(
        shown
            .iter()
            .any(|c| matches!(c, PdfCommand::Show { selection, .. } if selection.len() == 2)),
        "{shown:?}"
    );
    keys(&mut ed, "o");
    assert_eq!(at(&ed, b), 'b');
    keys(&mut ed, "y");
    assert_eq!(
        ed.kill_ring().last().map(String::as_str),
        Some("beta, gamma.\nDelta epsi")
    );
    assert_eq!(ed.pdf_info(b).unwrap().selection, None);
    // V selects lines; ESC leaves without copying.
    keys(&mut ed, "V j");
    assert_eq!(
        ed.pdf_info(b).unwrap().selection.as_deref(),
        Some("Alpha beta, gamma.\nDelta epsilon zeta.")
    );
    keys(&mut ed, "ESC");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    assert_eq!(ed.pdf_info(b).unwrap().selection, None);
    // C-v selects a rectangle.
    keys(&mut ed, "g g C-v j 4 l");
    assert_eq!(ed.evil_state(), Some(EvilState::VisualBlock));
    assert_eq!(
        ed.pdf_info(b).unwrap().selection.as_deref(),
        Some("Alpha\nDelta")
    );
    // s-c copies too, in every state.
    keys(&mut ed, "s-c");
    assert_eq!(
        ed.kill_ring().last().map(String::as_str),
        Some("Alpha\nDelta")
    );
}

// spec: web/pdf#R35, web/pdf#R36, web/pdf#R37, web/pdf#R38
#[test]
fn search_finds_and_highlights_and_n_goes_on() {
    let (mut ed, _) = editor();
    let b = open(&mut ed);
    keys(&mut ed, "/");
    type_str(&mut ed, "ta");
    keys(&mut ed, "RET");
    // "beta", "Delta", "zeta", "starts".
    assert_eq!(cursor(&ed, b), PdfPos { page: 0, index: 8 });
    assert_eq!(ed.pdf_info(b).unwrap().matches, 4);
    keys(&mut ed, "n");
    assert_eq!(cursor(&ed, b).index, 19 + 3);
    keys(&mut ed, "N N");
    assert_eq!(cursor(&ed, b).index, 39 + 18, "wrapped back to the last");
    assert!(ed.message().unwrap().contains("wrapped"));
    // A phrase across a line break.
    keys(&mut ed, "/");
    type_str(&mut ed, "gamma. delta");
    keys(&mut ed, "RET");
    assert_eq!(cursor(&ed, b).index, 12);
    keys(&mut ed, "?");
    type_str(&mut ed, "nothing like it");
    keys(&mut ed, "RET");
    assert!(ed.message().unwrap().contains("Not found"));
}

// spec: web/pdf#R28, web/pdf#R37, web/pdf#R39
#[test]
fn search_and_goto_page_check_their_arguments() {
    let (mut ed, _) = editor();
    let b = open(&mut ed);
    let failed = |outcome: KeyOutcome| match outcome {
        KeyOutcome::Failed { error, .. } => error,
        other => panic!("{other:?}"),
    };
    // An empty string does nothing; a number is not a pattern.
    let empty = ed.run_command_with_args("pdf-search", None, vec![Value::Str(String::new())]);
    assert!(matches!(empty, KeyOutcome::Ran { .. }), "{empty:?}");
    assert_eq!(ed.pdf_info(b).unwrap().matches, 0);
    let error = failed(ed.run_command_with_args("pdf-search", None, vec![Value::Int(3)]));
    assert_eq!(error.kind, "bad-input");
    assert!(
        error.message.starts_with("pdf-search takes a string"),
        "{error:?}"
    );
    let error =
        failed(ed.run_command_with_args("pdf-goto-page", None, vec![Value::Str("two".to_owned())]));
    assert_eq!(error.kind, "bad-input");
    assert_eq!(error.message, "Not a page number: two");
    // Clearing removes the matches.
    ed.run_command_with_args("pdf-search", None, vec![Value::Str("ta".to_owned())]);
    assert_eq!(ed.pdf_info(b).unwrap().matches, 4);
    ed.run_command("pdf-search-clear", None);
    assert_eq!(ed.pdf_info(b).unwrap().matches, 0);
}

// spec: web/pdf#R74
#[test]
fn pdf_commands_are_local_but_following_a_link_and_saving_a_copy() {
    let (mut ed, _) = editor();
    let b = open(&mut ed);
    for (name, effect) in [
        ("pdf-next-line", Effect::Local),
        ("pdf-copy", Effect::Local),
        ("pdf-back", Effect::Local),
        ("pdf-follow-link", Effect::External),
        ("pdf-save-as", Effect::External),
    ] {
        assert_eq!(ed.command(name).expect(name).effect, effect, "{name}");
    }
    // Outside a PDF buffer a PDF command fails, but midnight mode is for every PDF.
    let notes = ed.open_file("/home/me/notes.txt").unwrap();
    assert_ne!(notes, b);
    match ed.run_command("pdf-next-line", None) {
        KeyOutcome::Failed { error, .. } => {
            assert_eq!(error.message, "This buffer does not show a PDF");
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        ed.run_command("pdf-view-midnight-mode", None),
        KeyOutcome::Ran { .. }
    ));
}

// spec: web/pdf#R16, web/pdf#R25, web/pdf#R26, web/pdf#R27, web/pdf#R28, web/pdf#R29, web/pdf#R42
// spec: web/pdf#R43, web/pdf#R44, web/pdf#R46
#[test]
fn pages_scrolling_and_the_view() {
    let (mut ed, _) = editor();
    let b = open(&mut ed);
    ed.handle_key(":".parse().unwrap());
    type_str(&mut ed, "2");
    keys(&mut ed, "RET");
    assert_eq!(cursor(&ed, b).page, 1);
    let shown = ed.take_pdf_commands();
    assert!(
        shown.iter().any(|c| matches!(
            c,
            PdfCommand::Show {
                reveal: PdfReveal::Page { page: 1, y: None },
                ..
            }
        )),
        "{shown:?}"
    );
    keys(&mut ed, "K");
    assert_eq!(cursor(&ed, b).page, 0);
    // The view says what is in view: H, M and L go by it.
    ed.pdf_event(
        b,
        PdfEvent::Viewport(PdfViewport {
            top_page: 0,
            top_y: 700.0,
            bottom_page: 1,
            bottom_y: 690.0,
        }),
    );
    // The cursor was above the view and was brought into it.
    assert_eq!(at(&ed, b), 'D');
    keys(&mut ed, "L");
    assert_eq!((cursor(&ed, b).page, at(&ed, b)), (1, 'P'));
    keys(&mut ed, "H");
    assert_eq!(at(&ed, b), 'D');
    keys(&mut ed, "M");
    assert_eq!(at(&ed, b), 'S');
    keys(&mut ed, "C-d");
    let scrolled = ed.take_pdf_commands();
    assert!(scrolled
        .iter()
        .any(|c| matches!(c, PdfCommand::Scroll { screens, .. } if *screens == 0.5)));
    // Zoom and the layout.
    keys(&mut ed, "+");
    assert_eq!(ed.pdf_info(b).unwrap().zoom, Some(110));
    keys(&mut ed, "- -");
    assert_eq!(ed.pdf_info(b).unwrap().zoom, Some(90));
    keys(&mut ed, "=");
    assert_eq!(ed.pdf_info(b).unwrap().zoom, None);
    ed.pdf_event(b, PdfEvent::Scale(134));
    assert_eq!(ed.pdf_zoom_line(b).as_deref(), Some("fit 134%"));
    keys(&mut ed, "S");
    assert!(!ed.pdf_info(b).unwrap().continuous);
    let commands = ed.take_pdf_commands();
    assert!(commands
        .iter()
        .any(|c| matches!(c, PdfCommand::Zoom { percent: None, .. })));
    assert!(commands.iter().any(|c| matches!(
        c,
        PdfCommand::Layout {
            continuous: false,
            ..
        }
    )));
}

// spec: web/pdf#R47, web/pdf#R49, web/pdf#R50, web/pdf#R51
#[test]
fn links_and_the_outline() {
    let (mut ed, _) = editor();
    let b = open(&mut ed);
    // "here" on the fourth line goes to page two.
    keys(&mut ed, "3 j 0 RET");
    assert_eq!((cursor(&ed, b).page, at(&ed, b)), (1, 'A'));
    // A web address opens in a new page buffer, the PDF's stays.
    keys(&mut ed, "g g RET");
    let opened = ed.take_web_commands();
    assert!(
        opened.iter().any(
            |c| matches!(c, WebCommand::Open { url, .. } if url == "https://example.org/alpha")
        ),
        "{opened:?}"
    );
    assert!(ed.buffer(b).is_some());
    ed.switch_to_buffer(b).unwrap();
    // A file: link of a PDF is asked about.
    ed.pdf_event(
        b,
        PdfEvent::Link {
            url: "file:///etc/hosts".to_owned(),
        },
    );
    assert!(ed.minibuffer().unwrap().prompt().contains("/etc/hosts"));
    keys(&mut ed, "C-g");
    // The outline is imenu.
    keys(&mut ed, "M-g i");
    assert!(ed.minibuffer().is_some());
    type_str(&mut ed, "Later");
    keys(&mut ed, "RET");
    assert_eq!((cursor(&ed, b).page, at(&ed, b)), (1, 'A'));
}

// spec: web/pdf#R6, web/pdf#R45
#[test]
fn midnight_follows_the_theme_until_toggled() {
    let (mut ed, _) = editor();
    open(&mut ed);
    let dark = ed.pdf_midnight();
    keys(&mut ed, "g m");
    assert_eq!(ed.pdf_midnight(), !dark);
    let style = ed.take_pdf_commands();
    assert!(style
        .iter()
        .any(|c| matches!(c, PdfCommand::Style { style, .. } if style.midnight == !dark)));
}

// spec: web/pdf#R40, web/pdf#R41
#[test]
fn a_click_moves_the_cursor_and_a_drag_selects() {
    let (mut ed, _) = editor();
    let b = open(&mut ed);
    ed.pdf_event(
        b,
        PdfEvent::Click {
            page: 0,
            x: 103.0,
            y: 705.0,
        },
    );
    assert_eq!(at(&ed, b), 'b');
    ed.pdf_event(
        b,
        PdfEvent::Selected {
            start: PdfPos { page: 0, index: 6 },
            end: PdfPos { page: 0, index: 9 },
        },
    );
    assert_eq!(ed.evil_state(), Some(EvilState::Visual { linewise: false }));
    keys(&mut ed, "y");
    assert_eq!(ed.kill_ring().last().map(String::as_str), Some("beta"));
}

// spec: web/pdf#R60, web/pdf#R61
#[test]
fn a_copy_is_written_with_w_and_the_file_stays() {
    let (mut ed, fs) = editor();
    open(&mut ed);
    ed.handle_key(":".parse().unwrap());
    type_str(&mut ed, "w /home/me/copy.pdf");
    keys(&mut ed, "RET");
    assert_eq!(
        fs.file("/home/me/copy.pdf").unwrap(),
        b"%PDF-1.4 not really"
    );
    ed.handle_key(":".parse().unwrap());
    type_str(&mut ed, "w");
    keys(&mut ed, "RET");
    assert!(ed.message().unwrap().contains("copy"), "{:?}", ed.message());
}

// spec: web/pdf#R29, web/pdf#R61, web/pdf#R62, web/pdf#R71
// spec: web/pdf#R60
#[test]
fn a_file_there_is_replaced_only_with_a_bang_or_a_yes() {
    let (mut ed, fs) = editor();
    let b = open(&mut ed);
    fs.add_file("/home/me/copy.pdf", "old");
    // `:w FILE` over a file refuses, as vim's does.
    ed.handle_key(":".parse().unwrap());
    type_str(&mut ed, "w /home/me/copy.pdf");
    keys(&mut ed, "RET");
    assert!(
        ed.message()
            .unwrap()
            .contains("File exists (add ! to override)"),
        "{:?}",
        ed.message()
    );
    assert_eq!(fs.file("/home/me/copy.pdf").unwrap(), b"old");
    // `:w! FILE` replaces it.
    ed.handle_key(":".parse().unwrap());
    type_str(&mut ed, "w! /home/me/copy.pdf");
    keys(&mut ed, "RET");
    assert_eq!(
        fs.file("/home/me/copy.pdf").unwrap(),
        b"%PDF-1.4 not really"
    );
    // `pdf-save-as` asks, and a yes replaces the file.
    fs.add_file("/home/me/copy.pdf", "old");
    ed.run_command_with_args(
        "pdf-save-as",
        None,
        vec![Value::Str("/home/me/copy.pdf".to_owned())],
    );
    assert!(ed.minibuffer().unwrap().prompt().contains("overwrite?"));
    type_str(&mut ed, "yes");
    keys(&mut ed, "RET");
    assert!(ed.minibuffer().is_none());
    assert_eq!(
        fs.file("/home/me/copy.pdf").unwrap(),
        b"%PDF-1.4 not really"
    );
    assert_eq!(ed.message(), Some("Wrote ~/copy.pdf"));
    // Not even a bang writes over the PDF's own file.
    ed.handle_key(":".parse().unwrap());
    type_str(&mut ed, "w! /home/me/paper.pdf");
    keys(&mut ed, "RET");
    assert!(
        ed.message().unwrap().contains("own file"),
        "{:?}",
        ed.message()
    );
    // Into a directory, the copy is named for the buffer and never replaces a file.
    fs.add_dir("/home/me/out");
    ed.pdf_save_as(b, Path::new("/home/me/out"), true).unwrap();
    assert!(fs.file("/home/me/out/paper.pdf").is_some());
    let again = ed
        .pdf_save_as(b, Path::new("/home/me/out"), true)
        .unwrap_err();
    assert!(
        again.message.contains("give the file's whole name"),
        "{again:?}"
    );
}

/// An outline of a crafted PDF can name a page the document does not have: going there
/// moves nothing and reveals nothing. Two headings of one name each go to their own place.
// spec: web/pdf#R108, web/pdf#R51
#[test]
fn an_outline_entry_past_the_last_page_goes_nowhere_and_twins_are_told_apart() {
    let (mut ed, _) = editor();
    let b = ed.open_file("/home/me/paper.pdf").unwrap();
    ed.take_pdf_commands();
    let entry = |title: &str, page: usize| PdfOutlineItem {
        title: title.to_owned(),
        depth: 0,
        page,
        y: None,
    };
    ed.pdf_event(
        b,
        PdfEvent::Opened {
            pages: 2,
            outline: vec![
                entry("Notes", 0),
                entry("Notes", 1),
                entry("Far", usize::MAX),
            ],
            title: None,
        },
    );
    for (index, text) in pages().into_iter().enumerate() {
        ed.pdf_event(b, PdfEvent::Page { index, text });
    }
    ed.take_pdf_commands();
    keys(&mut ed, "M-g i");
    type_str(&mut ed, "Far");
    keys(&mut ed, "RET");
    assert_eq!(cursor(&ed, b).page, 0);
    assert_eq!(
        ed.message(),
        Some("pdf-error: That place is not in the PDF")
    );
    keys(&mut ed, "M-g i");
    type_str(&mut ed, "Notes (2)");
    keys(&mut ed, "RET");
    assert_eq!(cursor(&ed, b).page, 1);
}

/// A click on a link is checked as `RET` on it is: a link drawn as one address that goes to
/// another is asked about, and so is one whose text no arrived page shows.
// spec: web/pdf#R114
#[test]
fn a_clicked_link_is_checked_against_its_text_as_ret_is() {
    let (mut ed, _) = editor();
    let b = ed.open_file("/home/me/paper.pdf").unwrap();
    ed.take_pdf_commands();
    let mut page = PdfPageText::lines(612.0, 792.0, &[(72.0, 700.0, 10.0, "https://bank.example")]);
    page.links.push(PdfLink {
        rect: PdfRect::new(70.0, 698.0, 200.0, 12.0),
        target: PdfLinkTarget::Url("https://evil.test/login".to_owned()),
    });
    ed.pdf_event(
        b,
        PdfEvent::Opened {
            pages: 1,
            outline: Vec::new(),
            title: None,
        },
    );
    ed.pdf_event(
        b,
        PdfEvent::Page {
            index: 0,
            text: page,
        },
    );
    ed.pdf_event(
        b,
        PdfEvent::Link {
            url: "https://evil.test/login".to_owned(),
        },
    );
    let asked = ed.minibuffer().expect("asked").prompt().to_owned();
    assert!(
        asked.starts_with("Follow https://evil.test/login?"),
        "{asked}"
    );
    keys(&mut ed, "C-g");
    ed.pdf_event(
        b,
        PdfEvent::Link {
            url: "https://elsewhere.test/".to_owned(),
        },
    );
    let asked = ed.minibuffer().expect("asked").prompt().to_owned();
    assert!(asked.contains("the link's text is not known"), "{asked}");
    keys(&mut ed, "C-g");
}

/// On the real file system: a replaced copy keeps the target's permission bits, a link at
/// the target is followed (the file it names is replaced, the link stays), and nothing is
/// left beside it.
// spec: web/pdf#R71
#[test]
fn a_replaced_copy_keeps_the_targets_bits_and_follows_a_link() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("edom-pdf-replace-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    let set = |p: &Path, m: u32| {
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap();
    };
    let source = dir.join("paper.pdf");
    std::fs::write(&source, "%PDF-1.4 the copy").unwrap();
    set(&source, 0o600);
    let target = dir.join("copy.pdf");
    std::fs::write(&target, "old").unwrap();
    set(&target, 0o644);
    let real = dir.join("real.pdf");
    std::fs::write(&real, "old too").unwrap();
    set(&real, 0o640);
    let link = dir.join("link.pdf");
    std::os::unix::fs::symlink(&real, &link).unwrap();

    let mut ed = Editor::new();
    ed.set_web_host(true);
    let b = ed
        .open_file(source.to_str().unwrap())
        .expect("the PDF opens");
    assert!(ed.is_pdf(b));
    ed.pdf_save_as(b, &target, true).unwrap();
    assert_eq!(std::fs::read(&target).unwrap(), b"%PDF-1.4 the copy");
    assert_eq!(
        mode(&target),
        0o644,
        "the target's bits, not the source's 0600"
    );
    ed.pdf_save_as(b, &link, true).unwrap();
    assert!(std::fs::symlink_metadata(&link)
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(std::fs::read(&real).unwrap(), b"%PDF-1.4 the copy");
    assert_eq!(mode(&real), 0o640);
    let mut left: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    left.sort();
    assert_eq!(left, ["copy.pdf", "link.pdf", "paper.pdf", "real.pdf"]);
    let _ = std::fs::remove_dir_all(&dir);
}

// spec: web/pdf#R43, web/pdf#R72
#[test]
fn a_click_on_the_zoom_of_the_mode_line_fits_the_width() {
    let (mut ed, _) = editor();
    let b = open(&mut ed);
    let (command, _) = ed
        .mode_line_segment_command(b, "zoom", 0)
        .expect("the zoom segment has a command");
    assert_eq!(command, "pdf-fit-width");
    keys(&mut ed, "+");
    assert!(matches!(
        ed.run_command(&command, None),
        KeyOutcome::Ran { .. }
    ));
    assert_eq!(ed.pdf_zoom_line(b).as_deref(), Some("fit"));
}

/// A web page whose navigation came back a PDF, as a host reports it.
fn page(ed: &mut Editor) -> BufferId {
    let url = "https://journal.example/start";
    let page = ed.browse(url).unwrap();
    ed.take_web_commands();
    for phase in [WebPhase::Started, WebPhase::Committed, WebPhase::Finished] {
        ed.web_event(
            page,
            WebEvent::State {
                phase,
                url: Some(url.to_owned()),
                title: Some("Journal".to_owned()),
                loading: phase != WebPhase::Finished,
                history: vec![url.to_owned()],
                index: 0,
            },
        );
    }
    page
}

/// A page that sends PDF after PDF makes at most eight buffers; the ninth is refused and
/// its file removed.
// spec: web/pdf#R112
#[test]
fn a_page_makes_at_most_eight_pdf_buffers() {
    let (mut ed, _) = editor();
    let page = page(&mut ed);
    for n in 0..8 {
        assert!(ed
            .pdf_arrived(
                page,
                &format!("https://journal.example/{n}.pdf"),
                PathBuf::from(format!("/tmp/edom-pdf-1/{n}.pdf")),
            )
            .is_some());
    }
    ed.take_pdf_commands();
    let ninth = ed.pdf_arrived(
        page,
        "https://journal.example/9.pdf",
        PathBuf::from("/tmp/edom-pdf-1/9.pdf"),
    );
    assert!(ninth.is_none());
    assert!(ed.message().unwrap().starts_with("Too many PDFs from "));
    assert!(ed.take_pdf_commands().iter().any(|c| matches!(c,
        PdfCommand::Close { buffer: 0, delete: Some(path) } if path == Path::new("/tmp/edom-pdf-1/9.pdf"))));
}

/// A search in a PDF a private page downloaded leaves no history; one in another PDF does.
// spec: web/pdf#R118
#[test]
fn a_private_pages_pdf_searches_leave_no_history() {
    let (mut ed, _) = editor();
    let page = ed
        .browse_in_profile("https://journal.example/start", "private")
        .unwrap();
    ed.take_web_commands();
    let pdf = ed
        .pdf_arrived(
            page,
            "https://journal.example/secret.pdf",
            PathBuf::from("/tmp/edom-pdf-1/1-secret.pdf"),
        )
        .expect("a PDF buffer");
    load(&mut ed, pdf);
    ed.switch_to_buffer(pdf).unwrap();
    keys(&mut ed, "/");
    type_str(&mut ed, "gamma");
    keys(&mut ed, "RET");
    assert!(ed.prompt_history("pdf-search").is_empty());
    let b = open(&mut ed);
    ed.switch_to_buffer(b).unwrap();
    keys(&mut ed, "/");
    type_str(&mut ed, "beta");
    keys(&mut ed, "RET");
    assert_eq!(ed.prompt_history("pdf-search"), ["beta"]);
}

// spec: web/pdf#R4, web/pdf#R52, web/pdf#R54, web/pdf#R55
#[test]
fn a_pdf_from_a_page_shows_in_its_place_and_back_returns() {
    let (mut ed, _) = editor();
    let page = page(&mut ed);
    let window = ed.selected_window();
    let pdf = ed
        .pdf_arrived(
            page,
            "https://journal.example/papers/a%20paper.pdf",
            PathBuf::from("/tmp/edom-pdf-1/1-a.pdf"),
        )
        .expect("a PDF buffer");
    assert_eq!(ed.window_buffer(window), Some(pdf));
    assert_eq!(ed.buffer_name(pdf), Some("a paper.pdf"));
    assert!(matches!(
        ed.pdf_info(pdf).unwrap().source,
        PdfSource::Download { page: Some(p), ref profile, .. } if p == page && profile == "default"
    ));
    load(&mut ed, pdf);
    ed.take_pdf_commands();
    keys(&mut ed, "C-o");
    assert_eq!(ed.window_buffer(window), Some(page));
    assert!(ed.buffer(pdf).is_none());
    // The downloaded file goes with the buffer.
    let closed = ed.take_pdf_commands();
    assert!(
        closed.iter().any(
            |c| matches!(c, PdfCommand::Close { buffer, delete: Some(path) }
            if *buffer == pdf && path == Path::new("/tmp/edom-pdf-1/1-a.pdf"))
        ),
        "{closed:?}"
    );
}

// spec: web/pdf#R52, web/pdf#R53, web/pdf#R75
#[test]
fn a_hook_sees_the_next_pdf_of_a_page_once() {
    let (mut ed, _) = editor();
    let page = page(&mut ed);
    let seen: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
    let into = seen.clone();
    ed.on_next_pdf(page, move |_, arrival| {
        into.lock()
            .unwrap()
            .push(format!("{} {}", arrival.url, arrival.path.display()));
        PdfArrivalOutcome::Taken
    });
    assert!(ed.pdf_hook_waiting(page));
    let made = ed.pdf_arrived(
        page,
        "https://journal.example/x.pdf",
        PathBuf::from("/tmp/d/1-x.pdf"),
    );
    assert_eq!(made, None, "the hook took it");
    assert_eq!(
        *seen.lock().unwrap(),
        ["https://journal.example/x.pdf /tmp/d/1-x.pdf"]
    );
    // The file goes; the root's id 0 names no view.
    assert!(ed.take_pdf_commands().iter().any(|c| matches!(
        c,
        PdfCommand::Close {
            buffer: 0,
            delete: Some(_),
        }
    )));
    assert_eq!(edom_core::Tree::ROOT, 0);
    // Once: the next PDF is shown.
    assert!(!ed.pdf_hook_waiting(page));
    assert!(ed
        .pdf_arrived(
            page,
            "https://journal.example/y.pdf",
            PathBuf::from("/tmp/d/2-y.pdf")
        )
        .is_some());
}

// spec: web/pdf#R52, web/pdf#R54, web/pdf#R55
#[test]
fn a_pdf_that_was_a_pages_first_navigation_replaces_it() {
    let (mut ed, _) = editor();
    let page = ed.browse("https://journal.example/direct.pdf").unwrap();
    ed.take_web_commands();
    let pdf = ed
        .pdf_arrived(
            page,
            "https://journal.example/direct.pdf",
            PathBuf::from("/tmp/d/1-direct.pdf"),
        )
        .unwrap();
    assert!(ed.buffer(page).is_none(), "the empty page is gone");
    assert_eq!(ed.current_buffer(), pdf);
    load(&mut ed, pdf);
    keys(&mut ed, "C-o");
    assert!(ed.message().unwrap().contains("No earlier page"));
}

// spec: web/pdf#R3
#[test]
fn a_pdf_buffer_is_in_pdf_view_mode_a_special_mode() {
    let (mut ed, _fs) = editor();
    let buffer = open(&mut ed);
    assert_eq!(ed.major_mode(buffer), Some("pdf-view-mode"));
    assert!(ed.derived_mode_p(buffer, "special-mode"));
    assert_eq!(ed.buffer_mode_name(buffer), "PDFView");
    assert!(!ed.is_prose(buffer));
}

// spec: web/pdf#R52, web/pdf#R70
#[test]
fn a_pdf_buffer_named_by_a_url_shows_nothing_hidden() {
    let (mut ed, _) = editor();
    let page = page(&mut ed);
    let pdf = ed
        .pdf_arrived(
            page,
            "https://journal.example/papers/report%E2%80%AEfdp.exe.pdf",
            PathBuf::from("/tmp/edom-pdf-1/1-report.pdf"),
        )
        .expect("a PDF buffer");
    assert_eq!(ed.buffer_name(pdf), Some("reportfdp.exe.pdf"));
    // A URL without a path segment names the buffer `document.pdf`.
    let page = ed.browse("https://journal.example/").unwrap();
    let pdf = ed
        .pdf_arrived(
            page,
            "https://journal.example/",
            PathBuf::from("/tmp/edom-pdf-1/2-document.pdf"),
        )
        .expect("a PDF buffer");
    assert_eq!(ed.buffer_name(pdf), Some("document.pdf"));
}

// spec: web/pdf#R90
#[test]
fn a_pdf_of_a_page_that_went_makes_no_buffer_and_its_file_goes() {
    let (mut ed, _) = editor();
    let page = page(&mut ed);
    let before = ed.buffers().len();
    ed.remove_buffer(page).unwrap();
    ed.take_pdf_commands();
    let made = ed.pdf_arrived(
        page,
        "https://journal.example/private.pdf",
        PathBuf::from("/tmp/d/1-private.pdf"),
    );
    assert_eq!(made, None);
    assert_eq!(ed.buffers().len(), before - 1, "no buffer was made");
    assert!(ed.take_pdf_commands().iter().any(|c| matches!(
        c,
        PdfCommand::Close {
            buffer: 0,
            delete: Some(path),
        } if path == Path::new("/tmp/d/1-private.pdf")
    )));
}

// spec: web/pdf#R77
// spec: web/pdf#R85
#[test]
fn the_document_never_grows_and_only_the_first_answer_counts() {
    let (mut ed, _) = editor();
    let buffer = open(&mut ed);
    let pages = ed.pdf_info(buffer).unwrap().pages;
    // A page past the count, even one near the largest index, is not taken.
    ed.pdf_event(
        buffer,
        PdfEvent::Page {
            index: usize::MAX,
            text: PdfPageText::lines(612.0, 792.0, &[(72.0, 700.0, 10.0, "Stray.")]),
        },
    );
    assert_eq!(ed.pdf_info(buffer).unwrap().pages, pages);
    // A second `Opened` is ignored.
    ed.pdf_event(
        buffer,
        PdfEvent::Opened {
            pages: 1_000_000,
            outline: Vec::new(),
            title: None,
        },
    );
    assert_eq!(ed.pdf_info(buffer).unwrap().pages, pages);
    assert_eq!(ed.pdf_info(buffer).unwrap().pages_arrived, pages);
}

// spec: input/commands#R79
#[test]
fn a_huge_count_on_a_search_repeat_takes_one_round_of_the_matches() {
    let (mut ed, _) = editor();
    let b = open(&mut ed);
    ed.run_command_with_args("pdf-search", None, vec![Value::Str("ta".to_owned())]);
    assert_eq!(cursor(&ed, b).index, 8);
    // Four matches; the count is taken as at most 100000, a whole number of rounds: back
    // on the first, at once, having wrapped.
    ed.run_command("pdf-search-next", Some(i64::MAX));
    assert_eq!(cursor(&ed, b).index, 8);
    assert!(ed.message().unwrap().contains("wrapped"));
    // Five steps are one round and one more: the second.
    ed.run_command("pdf-search-next", Some(5));
    assert_eq!(cursor(&ed, b).index, 19 + 3);
}

/// No PDF's text reaches the session file: a file's PDF is kept as its path, a page's
/// download not at all.
// spec: web/pdf#R107, core/session#R61
#[test]
fn no_pdf_is_kept_in_the_session_as_its_text() {
    let (mut ed, _) = editor();
    open(&mut ed);
    let page = page(&mut ed);
    let pdf = ed
        .pdf_arrived(
            page,
            "https://journal.example/papers/b.pdf",
            PathBuf::from("/tmp/edom-pdf-1/2-b.pdf"),
        )
        .expect("a PDF buffer");
    load(&mut ed, pdf);
    let session = ed.session();
    let contents: Vec<_> = session
        .workspaces
        .iter()
        .flat_map(|w| w.buffers.iter().map(|b| b.content.clone()))
        .collect();
    assert!(
        contents.contains(&edom_core::SavedContent::File("/home/me/paper.pdf".into())),
        "{contents:?}"
    );
    let all = format!("{contents:?}");
    assert!(!all.contains("Alpha beta"), "{all}");
    assert!(!all.contains("b.pdf"), "{all}");
}

/// Titles a PDF chooses are cleaned before they are kept: imenu's candidates carry no
/// bidirectional control or line feed.
// spec: web/pdf#R80
#[test]
fn outline_titles_are_cleaned() {
    let (mut ed, _) = editor();
    let buffer = ed.open_file("/home/me/paper.pdf").unwrap();
    ed.take_pdf_commands();
    let mut items = outline();
    items[0].title = "Intro\u{202E}txt.exe\nForged line".to_owned();
    ed.pdf_event(
        buffer,
        PdfEvent::Opened {
            pages: 2,
            outline: items,
            title: Some("A\u{202E}title".to_owned()),
        },
    );
    for (index, text) in pages().into_iter().enumerate() {
        ed.pdf_event(buffer, PdfEvent::Page { index, text });
    }
    keys(&mut ed, "M-g i");
    let shown: Vec<String> = ed
        .minibuffer()
        .unwrap()
        .candidates()
        .iter()
        .map(|c| c.text.clone())
        .collect();
    assert!(
        shown
            .iter()
            .all(|c| !c.contains('\u{202E}') && !c.contains('\n')),
        "{shown:?}"
    );
    assert!(
        shown.iter().any(|c| c.contains("Introtxt.exe Forged line")),
        "{shown:?}"
    );
}

/// A search pattern past 1000 characters is refused and records nothing.
// spec: web/pdf#R83
#[test]
fn a_pdf_search_is_at_most_a_thousand_characters() {
    let (mut ed, _) = editor();
    let b = open(&mut ed);
    let long = "t".repeat(1001);
    let outcome = ed.run_command_with_args("pdf-search", None, vec![Value::Str(long)]);
    let KeyOutcome::Failed { error, .. } = &outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(error.message, "A PDF search is at most 1000 characters");
    assert_eq!(ed.pdf_info(b).unwrap().matches, 0);
}

/// What a PDF's link says is shown cleaned.
// spec: web/pdf#R99
#[test]
fn a_links_text_is_shown_cleaned() {
    let (mut ed, _) = editor();
    let b = open(&mut ed);
    ed.pdf_event(
        b,
        PdfEvent::Link {
            url: "no\u{202E}address\nhere".to_owned(),
        },
    );
    let said = ed.message().unwrap_or_default().to_owned();
    assert!(said.starts_with("Not an address: "), "{said}");
    assert!(
        !said.contains('\u{202E}') && !said.contains('\n'),
        "{said:?}"
    );
}

/// A page that goes to a PDF has it shown by WebKit's own viewer, in WebKit's sandboxed
/// processes: the core asks the host for nothing. `g P` (and `web-pdf-open`) asks the host
/// to fetch that PDF for edom's own view, which then arrives as any page's PDF does.
// spec: web/browser-security#R22
#[test]
fn a_pages_pdf_opens_in_edoms_view_only_when_the_owner_asks() {
    let (mut ed, _) = editor();
    let page = page(&mut ed);
    let pdf_url = "https://journal.example/papers/a.pdf";
    for phase in [WebPhase::Started, WebPhase::Committed, WebPhase::Finished] {
        ed.web_event(
            page,
            WebEvent::State {
                phase,
                url: Some(pdf_url.to_owned()),
                title: Some("a.pdf".to_owned()),
                loading: phase != WebPhase::Finished,
                history: vec![
                    "https://journal.example/start".to_owned(),
                    pdf_url.to_owned(),
                ],
                index: 1,
            },
        );
    }
    let asked = ed.take_web_commands();
    assert!(
        !asked
            .iter()
            .any(|c| matches!(c, WebCommand::OpenPdf { .. })),
        "{asked:?}"
    );
    keys(&mut ed, "g P");
    let asked = ed.take_web_commands();
    assert!(
        asked
            .iter()
            .any(|c| matches!(c, WebCommand::OpenPdf { buffer, url }
            if *buffer == page && url == pdf_url)),
        "{asked:?}"
    );
    assert!(
        ed.message().is_some_and(|m| m.contains("edom's PDF view")),
        "{:?}",
        ed.message()
    );
    // What the host fetched arrives as any page's PDF.
    let pdf = ed
        .pdf_arrived(page, pdf_url, PathBuf::from("/tmp/edom-pdf-1/1-a.pdf"))
        .expect("a PDF buffer");
    assert_eq!(ed.window_buffer(ed.selected_window()), Some(pdf));
    // Elsewhere it is refused.
    ed.open_file("/home/me/notes.txt").unwrap();
    match ed.run_command("web-pdf-open", None) {
        KeyOutcome::Failed { error, .. } => {
            assert_eq!(error.message, "This buffer does not show a web page");
        }
        other => panic!("{other:?}"),
    }
}

/// A PDF's link to the local network (the router, a printer) is asked about as a page's
/// link there is, even when its text names no host; "y" opens it, anything else does not
/// (spec/web/browser-security.md#R21, D57). Seen failing first: it opened with no question.
// spec: web/browser-security#R66
#[test]
fn a_pdfs_link_to_the_local_network_is_asked_about() {
    let (mut ed, _) = editor();
    let b = ed.open_file("/home/me/paper.pdf").unwrap();
    ed.take_pdf_commands();
    let mut page = PdfPageText::lines(612.0, 792.0, &[(72.0, 700.0, 10.0, "click here")]);
    page.links.push(PdfLink {
        rect: PdfRect::new(70.0, 698.0, 200.0, 12.0),
        target: PdfLinkTarget::Url("http://192.168.1.1/admin".to_owned()),
    });
    ed.pdf_event(
        b,
        PdfEvent::Opened {
            pages: 1,
            outline: Vec::new(),
            title: None,
        },
    );
    ed.pdf_event(
        b,
        PdfEvent::Page {
            index: 0,
            text: page,
        },
    );
    let follow = |ed: &mut Editor| {
        ed.pdf_event(
            b,
            PdfEvent::Link {
                url: "http://192.168.1.1/admin".to_owned(),
            },
        )
    };
    let opened = |ed: &mut Editor| {
        ed.take_web_commands()
            .iter()
            .any(|c| matches!(c, WebCommand::Open { url, .. } if url.contains("192.168.1.1")))
    };
    follow(&mut ed);
    assert!(!opened(&mut ed), "opened with no question");
    let asked = ed.minibuffer().map(|m| m.prompt().to_owned());
    assert_eq!(
        asked.as_deref(),
        Some("The PDF's link opens http://192.168.1.1/admin on your network: y / n "),
    );
    keys(&mut ed, "C-g");
    assert!(!opened(&mut ed));
    follow(&mut ed);
    type_str(&mut ed, "y");
    keys(&mut ed, "RET");
    assert!(opened(&mut ed));
}

/// A PDF's `file:` link is a file on this machine, whatever its text: one that reads like
/// a remote name (`file:///ssh:attacker.example:/x`) is refused as naming no path here and
/// connects to no host (spec/web/browser-security.md#R83, spec/core/remote-files.md#R161).
// spec: web/browser-security#R83
#[test]
fn a_pdfs_file_link_never_names_a_host() {
    let (mut ed, _) = editor();
    let b = open(&mut ed);
    ed.pdf_event(
        b,
        PdfEvent::Link {
            url: "file:///ssh:attacker.example:/x".to_owned(),
        },
    );
    let asked = ed.minibuffer().expect("asked").prompt().to_owned();
    assert!(asked.contains("on this machine"), "{asked}");
    type_str(&mut ed, "yes");
    keys(&mut ed, "RET");
    assert_eq!(
        ed.message(),
        Some("file-error: /ssh:attacker.example:/x is a file on another machine, not a path here"),
        "the PDF's file link was taken as a remote name"
    );
    assert_eq!(ed.current_buffer(), b);
}

// spec: web/pdf#R129, core/files#R7
#[test]
fn images_open_as_a_page_with_their_own_colours() {
    let (mut ed, fs) = editor();
    for name in [
        "a.png", "b.JPG", "c.jpeg", "d.gif", "e.webp", "f.heic", "g.tiff", "h.avif",
    ] {
        fs.add_file(format!("/home/me/{name}"), "not text, says the name");
        let b = ed.open_file(format!("/home/me/{name}")).unwrap();
        assert!(ed.is_pdf(b), "{name}");
        assert_eq!(ed.major_mode(b), Some("image-mode"), "{name}");
        assert_eq!(ed.buffer_file(b), None, "{name}");
    }
    fs.add_file("/home/me/i.svg", "<svg/>");
    let svg = ed.open_file("/home/me/i.svg").unwrap();
    assert!(!ed.is_pdf(svg));

    let b = ed.open_file("/home/me/a.png").unwrap();
    ed.set_pdf_midnight(Some(true));
    let commands = ed.take_pdf_commands();
    assert!(commands.iter().any(|c| matches!(c,
        PdfCommand::Style { buffer, style } if *buffer == b && !style.midnight)));
    assert!(!commands.iter().any(|c| matches!(c,
        PdfCommand::Style { style, .. } if style.midnight)));

    ed.pdf_event(
        b,
        PdfEvent::Opened {
            pages: 1,
            outline: Vec::new(),
            title: None,
        },
    );
    ed.pdf_event(
        b,
        PdfEvent::Page {
            index: 0,
            text: PdfPageText::lines(64.0, 32.0, &[]),
        },
    );
    ed.take_pdf_commands();
    keys(&mut ed, "j");
    keys(&mut ed, "3 k");
    let scrolled: Vec<f64> = ed
        .take_pdf_commands()
        .into_iter()
        .filter_map(|c| match c {
            PdfCommand::Scroll { screens, .. } => Some(screens),
            _ => None,
        })
        .collect();
    assert_eq!(scrolled.len(), 2, "{scrolled:?}");
    assert!((scrolled[0] - 0.1).abs() < 1e-9 && (scrolled[1] + 0.3).abs() < 1e-9);

    // Smaller than the view: its own size, until the width is asked for.
    ed.pdf_event(b, PdfEvent::Scale(80));
    assert_eq!(ed.pdf_info(b).unwrap().zoom, None);
    ed.pdf_event(b, PdfEvent::Scale(1239));
    assert_eq!(ed.pdf_info(b).unwrap().zoom, Some(100));
    assert!(ed
        .take_pdf_commands()
        .iter()
        .any(|c| matches!(c, PdfCommand::Zoom { buffer, percent: Some(100) } if *buffer == b)));
    keys(&mut ed, "=");
    ed.pdf_event(b, PdfEvent::Scale(1239));
    assert_eq!(ed.pdf_info(b).unwrap().zoom, None);
}

/// `SPC .` from a PDF or an image starts beside it, not at home.
// spec: core/files#R9
#[test]
fn find_file_starts_where_the_pdf_or_image_is() {
    let (mut ed, fs) = editor();
    fs.set_current_dir("/");
    for name in ["plot.png", "paper.pdf"] {
        let path = format!("/home/me/work/figures/{name}");
        fs.add_file(&path, "not text");
        let b = ed.open_file(&path).unwrap();
        assert_eq!(
            ed.default_directory(b),
            PathBuf::from("/home/me/work/figures")
        );
        keys(&mut ed, "SPC .");
        let prompt = ed.minibuffer().expect("a prompt").buffer();
        assert_eq!(ed.buffer(prompt).unwrap().text(), "~/work/figures/");
        keys(&mut ed, "C-g");
    }
}
