//! The control Lisp's library against the real core (decision 0139): buffer searches the core
//! answers (protocol 17), `replace-match` in the command's undo step, the line functions,
//! a text property, an overlay that follows the edits, and a timer the core runs, with
//! `fixtures/lisp-library.rkt` loaded as an init file.

use std::time::{Duration, Instant};

use edom_integration::repo_root;
use edom_lisp_host::{HostConfig, Session};

const FILE: &str = "tests/integration/fixtures/lisp-library.rkt";

fn session(text: &str) -> Session {
    let root = repo_root();
    let mut config = HostConfig::new(&root);
    config.invoke_budget = Duration::from_secs(30);
    config
        .init_files
        .push(root.join(edom_lisp_host::DEFAULT_INIT));
    config.init_files.push(root.join(FILE));
    let mut s = Session::with_lisp(&config, edom_dist::editor())
        .expect("the Lisp runtime starts (inside `nix develop`)");
    s.pump();
    let target = s.editor.create_buffer("*target*");
    s.editor.switch_to_buffer(target).unwrap();
    insert_at(&mut s, 0, text);
    s
}

fn insert_at(s: &mut Session, pos: u64, text: &str) {
    let b = s.editor.current_buffer();
    s.editor
        .apply_batch(
            b,
            &[edom_core::Op::Insert {
                pos,
                text: text.into(),
            }],
            edom_core::TxnSource::Native,
            None,
            None,
        )
        .unwrap();
}

fn text(s: &Session) -> String {
    let id = s.editor.find_buffer("*target*").unwrap();
    s.editor.buffer(id).unwrap().text()
}

/// Run `command`, within the invoke budget; the message it left.
fn run(s: &mut Session, command: &str) -> String {
    let outcome = s.run_command(command, None);
    assert!(
        matches!(
            outcome,
            edom_lisp_host::SessionOutcome::Lisp {
                outcome: edom_lisp_host::InvokeOutcome::Done,
                ..
            }
        ),
        "{command}: {outcome:?}"
    );
    s.editor.message().unwrap_or_default().to_owned()
}

fn settle(s: &mut Session, done: impl Fn(&Session) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done(s) && Instant::now() < deadline {
        s.send_events();
        s.pump();
        std::thread::sleep(Duration::from_millis(5));
    }
}

// spec: core/text#R47, core/text#R48, core/text#R50, core/text#R52
#[test]
fn searches_lines_properties_overlays_and_timers() {
    let mut s = session("foo one\nTWO foooo\nthree");
    // The core searched; the replacements are one undo step.
    assert_eq!(run(&mut s, "lib-replace-all"), "2 replaced, point 20");
    assert_eq!(text(&s), "boor one\nTWO boooor\nthree");
    let steps = s.editor.undo_tree().len();
    assert!(steps > 0);

    // Lines: line 2 starts at 10 and ends at 20; 3 lines; at its start; TWO matches.
    assert_eq!(run(&mut s, "lib-lines"), "10 20 2 3 t t");
    // Backward from the end: the last "o" followed by a character, in "boooor".
    assert_eq!(run(&mut s, "lib-backward"), "18 r nil");

    // A face on "boo", an overlay on line 2 that moves with an edit before it.
    assert_eq!(run(&mut s, "lib-mark"), "overlay 10 20");
    let id = s.editor.find_buffer("*target*").unwrap();
    assert_eq!(
        s.editor.buffer(id).unwrap().prop_at(0, "face"),
        Some(&edom_core::Value::Str("keyword".into()))
    );
    insert_at(&mut s, 0, "xx");
    assert_eq!(run(&mut s, "lib-overlay-where"), "overlay 12 22");

    // A timer: nothing yet, then the core runs it and it inserts.
    run(&mut s, "lib-timer");
    assert!(!text(&s).contains("[timer]"));
    assert!(s.editor.next_timer_due().is_some());
    settle(&mut s, |s| text(s).contains("[timer]"));
    assert!(text(&s).contains("[timer]"), "{}", text(&s));
    assert!(
        s.editor.next_timer_due().is_none(),
        "a timer without REPEAT runs once"
    );
}

/// `defface` in an init file defines a face the renderer draws, in the theme's colours
/// (protocol 18, decision 0149); `reload-init` forgets it with the rest of the Lisp's.
// spec: core/text#R36, engine/faces-themes#R7, engine/faces-themes#R19, engine/faces-themes#R20
#[test]
fn defface_defines_a_face_drawn_in_the_themes_colours() {
    let mut s = session("");
    let face = s.editor.face("lib-face").expect("defined by the init file");
    assert_eq!(face.doc, "The library test's face.");
    assert_eq!(face.color, Some(s.editor.theme().palette.error));
    assert!(face.bold);
    let drawn = *s.editor.face_table().get("lib-face").expect("in the table");
    assert_eq!(drawn.foreground, Some(s.editor.theme().palette.error));
    s.editor.forget_lisp();
    assert!(s.editor.face("lib-face").is_none());
}
