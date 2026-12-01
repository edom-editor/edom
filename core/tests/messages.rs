//! The `*Messages*` buffer (decision 0026): what the echo area said, in order, counted when
//! said again, capped, read-only, not undoable, in every workspace, not in the session,
//! and nothing from a private page.

use std::sync::Arc;

use edom_core::{Editor, KeyOutcome, KeySeq, MemNet, WebEvent, MESSAGES_BUFFER, MESSAGE_LOG_MAX};

fn keys(ed: &mut Editor, keys: &str) -> KeyOutcome {
    let keys: KeySeq = keys.parse().expect("key syntax");
    let mut last = KeyOutcome::Pending;
    for chord in keys.chords() {
        last = ed.handle_key(*chord);
    }
    last
}

#[test]
fn every_message_is_logged_in_order_and_a_repeat_is_counted() {
    let mut ed = Editor::new();
    ed.set_message("one");
    ed.set_message("two");
    ed.set_message("two");
    ed.set_message("two");
    ed.set_message("three");
    // A failed command's error and an unbound key are messages too.
    ed.run_command("no-such-command", None);
    keys(&mut ed, "C-x C-x C-q");
    let log = ed.message_log();
    assert!(
        log.starts_with("one\ntwo [3 times]\nthree\nunknown-command: no command no-such-command\n"),
        "{log}"
    );
    assert!(log.contains("is undefined"), "{log}");
}

#[test]
fn the_log_keeps_the_last_message_log_max() {
    let mut ed = Editor::new();
    for i in 0..MESSAGE_LOG_MAX + 5 {
        ed.set_message(format!("m{i}"));
    }
    let log = ed.message_log();
    assert_eq!(log.lines().count(), MESSAGE_LOG_MAX);
    assert!(log.starts_with("m5\n"), "{}", &log[..20]);
    // The buffer follows once it exists, also as old lines go.
    let buffer = ed.messages_buffer();
    ed.set_message("newest");
    let text = ed.buffer(buffer).unwrap().text();
    assert_eq!(text, ed.message_log());
    assert!(text.starts_with("m6\n") && text.ends_with("newest\n"));
}

#[test]
fn c_h_e_shows_a_read_only_buffer_that_follows_and_is_not_undoable() {
    let mut ed = Editor::new();
    ed.set_message("before");
    keys(&mut ed, "C-h e");
    let buffer = ed.current_buffer();
    assert_eq!(ed.buffer_name(buffer), Some(MESSAGES_BUFFER));
    assert!(ed.is_messages_buffer(buffer));
    assert_eq!(ed.text(), "before\n");
    assert_eq!(ed.point(), ed.text().chars().count(), "at the end");
    // Read-only: typing is refused.
    keys(&mut ed, "x");
    assert!(!ed.text().contains('x'), "{}", ed.text());
    // New messages arrive, a repeat is counted in place, and point stays at the end.
    ed.set_message("after");
    ed.set_message("after");
    let text = ed.text();
    assert!(text.ends_with("after [2 times]\n"), "{text}");
    assert_eq!(ed.point(), text.chars().count());
    assert!(!ed.buffer_modified(buffer));
    // Nothing to undo: the log's text is not an edit.
    keys(&mut ed, "C-/");
    assert_eq!(ed.text(), ed.message_log());
    // Removed, it is made again from the log.
    keys(&mut ed, "C-x b RET");
    ed.remove_buffer(buffer).unwrap();
    ed.set_message("later");
    keys(&mut ed, "C-h e");
    assert!(ed.text().ends_with("later\n"), "{}", ed.text());
}

#[test]
fn spc_h_e_with_evil() {
    let mut ed = Editor::new();
    ed.set_evil(true);
    let seq: KeySeq = "SPC h e".parse().unwrap();
    assert_eq!(
        ed.describe_key(&seq).unwrap().command,
        "view-echo-area-messages"
    );
    ed.set_message("hello");
    keys(&mut ed, "SPC h e");
    assert_eq!(ed.buffer_name(ed.current_buffer()), Some(MESSAGES_BUFFER));
}

#[test]
fn every_workspace_offers_it_and_the_session_does_not_keep_it() {
    let mut ed = Editor::new();
    ed.set_message("secret-free");
    let buffer = ed.messages_buffer();
    ed.run_command("workspace-new", None);
    assert!(ed.workspaces().len() >= 2);
    assert!(
        ed.recent_buffers().contains(&buffer),
        "the new workspace offers it"
    );
    ed.switch_to_buffer(buffer).unwrap();
    let text = ed.session().to_text();
    assert!(!text.contains(MESSAGES_BUFFER), "{text}");
    assert!(!text.contains("secret-free"), "{text}");
}

#[test]
fn nothing_from_a_private_page_and_no_url_query_is_logged() {
    let mut ed = Editor::new();
    ed.set_fetcher(Arc::new(MemNet::new()));
    ed.set_web_host(true);
    let plain = ed
        .browse("https://example.test/page?token=abc#frag")
        .unwrap();
    let private = ed
        .browse_in_profile("https://secret.example.test/inbox?id=42", "private")
        .unwrap();
    // While the private page is current nothing is logged.
    assert_eq!(ed.current_buffer(), private);
    ed.set_message("typed on the private page");
    // What the private page does, when it is not current, is not logged either.
    ed.switch_to_buffer(plain).unwrap();
    ed.web_event(private, WebEvent::Found(false));
    ed.set_message("Copied https://example.test/a?session=xyz");
    let log = ed.message_log();
    assert!(!log.contains("secret.example.test"), "{log}");
    assert!(!log.contains("private page"), "{log}");
    assert!(!log.contains("Search failed"), "{log}");
    assert!(!log.contains("token=abc"), "{log}");
    assert!(!log.contains("session=xyz"), "{log}");
    assert!(log.contains("Copied https://example.test/a"), "{log}");
}
