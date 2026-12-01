//! `share` and `share-airdrop` (WV-0056) without a host: the test is the host's share
//! sink. It takes the editor's share requests and says how each ended, and checks what
//! each kind of buffer shares: a page's address, a PDF's file under a readable name, a
//! visited file, and a refusal for anything else.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use edom_core::{
    BufferId, Editor, Effect, KeyOutcome, MemFs, MemNet, ShareItem, ShareOutcome, ShareRequest,
    ShareService, WebEvent, WebPhase, SHARE_ERROR,
};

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
    ed.set_share_host(true);
    (ed, fs)
}

/// The fake share sink: what the editor asked the host to share since the last call.
fn sink(ed: &mut Editor) -> Vec<ShareRequest> {
    ed.take_share_requests()
}

/// A web page the host has loaded.
fn page(ed: &mut Editor, url: &str, title: Option<&str>) -> BufferId {
    let page = ed.browse(url).unwrap();
    ed.take_web_commands();
    for phase in [WebPhase::Started, WebPhase::Committed, WebPhase::Finished] {
        ed.web_event(
            page,
            WebEvent::State {
                phase,
                url: Some(url.to_owned()),
                title: title.map(str::to_owned),
                loading: phase != WebPhase::Finished,
                history: vec![url.to_owned()],
                index: 0,
            },
        );
    }
    page
}

fn run(ed: &mut Editor, buffer: BufferId, command: &str) -> KeyOutcome {
    ed.switch_to_buffer(buffer).unwrap();
    ed.run_command(command, None)
}

#[test]
fn a_page_shares_its_address_with_its_title() {
    let (mut ed, _) = editor();
    let page = page(&mut ed, "https://example.org/a/b?q=1", Some("  A page  "));
    assert!(matches!(
        run(&mut ed, page, "share"),
        KeyOutcome::Ran { .. }
    ));
    let asked = sink(&mut ed);
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(asked[0].buffer, page);
    assert_eq!(asked[0].service, ShareService::Picker);
    assert_eq!(
        asked[0].item,
        ShareItem::Url("https://example.org/a/b?q=1".to_owned())
    );
    assert_eq!(asked[0].subject.as_deref(), Some("A page"));

    // share-airdrop: the same item, straight to AirDrop.
    run(&mut ed, page, "share-airdrop");
    let asked = sink(&mut ed);
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].service, ShareService::AirDrop);
    assert!(matches!(asked[0].item, ShareItem::Url(_)));

    // The host says how it ended.
    ed.share_finished(
        asked[0].id,
        ShareOutcome::Shared {
            service: "AirDrop".to_owned(),
        },
    );
    assert_eq!(
        ed.message(),
        Some("Shared https://example.org/a/b?q=1 with AirDrop")
    );
    // A second report of the same share is ignored.
    ed.set_message("");
    ed.share_finished(asked[0].id, ShareOutcome::Cancelled);
    assert_eq!(ed.message(), Some(""));
}

#[test]
fn a_page_that_is_not_on_the_web_is_not_shared() {
    let (mut ed, _) = editor();
    let page = page(&mut ed, "https://example.org/", None);
    // The view navigated somewhere that is no web address.
    ed.web_event(
        page,
        WebEvent::State {
            phase: WebPhase::Committed,
            url: Some("about:blank".to_owned()),
            title: None,
            loading: false,
            history: vec!["about:blank".to_owned()],
            index: 0,
        },
    );
    assert_eq!(ed.page(page).map(|p| p.url()), Some("about:blank"));
    assert!(matches!(
        run(&mut ed, page, "share"),
        KeyOutcome::Failed { ref error, .. } if error.kind == SHARE_ERROR
    ));
    assert!(sink(&mut ed).is_empty());
}

#[test]
fn a_pdf_file_is_shared_as_itself() {
    let (mut ed, _) = editor();
    let pdf = ed.open_file("/home/me/paper.pdf").unwrap();
    assert!(ed.is_pdf(pdf));
    run(&mut ed, pdf, "share");
    let asked = sink(&mut ed);
    assert_eq!(
        asked[0].item,
        ShareItem::File {
            path: PathBuf::from("/home/me/paper.pdf"),
            name: "paper.pdf".to_owned(),
        }
    );
    assert_eq!(asked[0].subject, None);
}

#[test]
fn a_pdf_from_the_web_is_shared_under_a_readable_name() {
    let (mut ed, _) = editor();
    let page = page(&mut ed, "https://journal.example/start", Some("Journal"));
    let pdf = ed
        .pdf_arrived(
            page,
            "https://journal.example/papers/a%20paper.pdf",
            PathBuf::from("/tmp/edom-pdf-1/7-A Paper (2026).pdf"),
        )
        .expect("a PDF buffer");
    run(&mut ed, pdf, "share");
    let asked = sink(&mut ed);
    // The temporary file is shared, under the name without the host's number: the host
    // copies it to that name.
    assert_eq!(
        asked[0].item,
        ShareItem::File {
            path: PathBuf::from("/tmp/edom-pdf-1/7-A Paper (2026).pdf"),
            name: "A Paper (2026).pdf".to_owned(),
        }
    );

    // Without a name from the server: the last part of the address, decoded.
    let page = self::page(&mut ed, "https://journal.example/two", None);
    let pdf = ed
        .pdf_arrived(
            page,
            "https://journal.example/papers/a%20paper",
            PathBuf::from("/tmp/edom-pdf-1/8-"),
        )
        .expect("a PDF buffer");
    run(&mut ed, pdf, "share-airdrop");
    let asked = sink(&mut ed);
    assert_eq!(asked[0].service, ShareService::AirDrop);
    let ShareItem::File { name, path } = &asked[0].item else {
        panic!("{asked:?}");
    };
    assert_eq!(name, "a paper.pdf");
    assert_eq!(path, Path::new("/tmp/edom-pdf-1/8-"));
}

#[test]
fn a_visited_file_is_shared_as_saved() {
    let (mut ed, _) = editor();
    let notes = ed.open_file("/home/me/notes.txt").unwrap();
    run(&mut ed, notes, "share");
    let asked = sink(&mut ed);
    assert_eq!(
        asked[0].item,
        ShareItem::File {
            path: PathBuf::from("/home/me/notes.txt"),
            name: "notes.txt".to_owned(),
        }
    );

    // Unsaved changes: the file is shared as it is on disk, and that is said.
    ed.handle_key(edom_core::KeyChord::char('x'));
    assert!(ed.buffer_modified(notes));
    run(&mut ed, notes, "share");
    assert_eq!(sink(&mut ed).len(), 1);
    assert!(
        ed.message().is_some_and(|m| m.contains("unsaved")),
        "{:?}",
        ed.message()
    );

    // A file that is not on disk yet is not shared.
    let new = ed.open_file("/home/me/new.txt").unwrap();
    assert!(matches!(
        run(&mut ed, new, "share"),
        KeyOutcome::Failed { ref error, .. }
            if error.kind == SHARE_ERROR && error.message.contains("not saved")
    ));
    assert!(sink(&mut ed).is_empty());
}

#[test]
fn anything_else_is_refused_and_said() {
    let (mut ed, _) = editor();
    let scratch = ed.create_buffer("scratch");
    let outcome = run(&mut ed, scratch, "share");
    assert!(
        matches!(outcome, KeyOutcome::Failed { ref error, .. } if error.kind == SHARE_ERROR),
        "{outcome:?}"
    );
    let message = ed.message().unwrap_or_default().to_owned();
    assert!(message.contains("Nothing to share in scratch"), "{message}");
    assert!(sink(&mut ed).is_empty());
}

#[test]
fn without_a_host_that_shares_nothing_is_asked() {
    let (mut ed, _) = editor();
    ed.set_share_host(false);
    let notes = ed.open_file("/home/me/notes.txt").unwrap();
    assert!(matches!(
        run(&mut ed, notes, "share"),
        KeyOutcome::Failed { ref error, .. } if error.kind == SHARE_ERROR
    ));
    assert!(sink(&mut ed).is_empty());
}

#[test]
fn ends_are_said() {
    let (mut ed, _) = editor();
    let notes = ed.open_file("/home/me/notes.txt").unwrap();
    for (outcome, said) in [
        (
            ShareOutcome::Failed("The device declined".to_owned()),
            "Could not share notes.txt: The device declined",
        ),
        (ShareOutcome::Cancelled, "Did not share notes.txt"),
        (
            ShareOutcome::Shared {
                service: String::new(),
            },
            "Shared notes.txt",
        ),
    ] {
        run(&mut ed, notes, "share");
        let asked = sink(&mut ed);
        ed.share_finished(asked[0].id, outcome);
        assert_eq!(ed.message(), Some(said));
    }
}

#[test]
fn the_commands_are_external() {
    let (ed, _) = editor();
    for name in ["share", "share-airdrop"] {
        assert_eq!(ed.command(name).unwrap().effect, Effect::External, "{name}");
        // A local or reversible command may not run it (run-command's rule).
        assert!(!Effect::Reversible.permits(Effect::External));
    }
}
