//! Protocol version 3 end to end, through the real Racket runtime: Lisp commands that run
//! other commands with `run-command`, a buffer made from Lisp, and the heading motions on
//! one `elements` query, with what they cost in requests before and after
//! (docs/design/decisions/protocol-3.md, P3-0009).

use std::sync::Arc;
use std::time::{Duration, Instant};

use edom_core::{error_kind, BufferId, MemNet, WebCommand, WebEvent, WebPhase};
use edom_integration::{press, press_lisp, repo_root, type_text, undo};
use edom_lisp_host::{HostConfig, InvokeOutcome, Session, SessionOutcome};

/// A session with the default init and the fixtures of this test.
fn session_with(budget: Duration) -> Session {
    let root = repo_root();
    let mut config = HostConfig::new(&root);
    config.invoke_budget = budget;
    config.init_files = vec![
        root.join(edom_lisp_host::DEFAULT_INIT),
        root.join(edom_lisp_host::EXAMPLE_INIT),
        root.join("tests/integration/fixtures/run-command.rkt"),
        root.join("tests/integration/fixtures/heading-walk.rkt"),
    ];
    Session::with_lisp(&config, edom_dist::editor()).expect(
        "the Lisp runtime starts (run inside `nix develop`, after `just build-lisp` and \
         `just fetch-elisp`)",
    )
}

fn session() -> Session {
    session_with(Duration::from_secs(30))
}

fn failed(outcome: SessionOutcome) -> edom_core::WireError {
    match outcome {
        SessionOutcome::Lisp {
            outcome: InvokeOutcome::Failed(error),
            ..
        } => error,
        other => panic!("expected a Lisp command to fail, got {other:?}"),
    }
}

/// The requests the runtime sends while `keys` runs a Lisp command to its end.
fn requests_for(session: &mut Session, keys: &str) -> u64 {
    let before = session.host().unwrap().requests_served();
    press_lisp(session, keys);
    session.host().unwrap().requests_served() - before
}

// ----- run-command ---------------------------------------------------------------------------

// spec: input/commands#R35
#[test]
fn a_lisp_command_runs_a_native_command_and_undo_takes_both_back_at_once() {
    let mut session = session();
    type_text(&mut session, "ab");
    let steps = session.editor.undo_tree().len();

    press_lisp(&mut session, "C-c t s");
    assert_eq!(session.editor.text(), "ab[\n]");
    assert_eq!(session.editor.point(), 5);
    assert_eq!(session.editor.undo_tree().len(), steps + 1);

    undo(&mut session, 1);
    assert_eq!(session.editor.text(), "ab");
    // The step before is typing, not half of the command.
    undo(&mut session, 1);
    assert_eq!(session.editor.text(), "a");
}

// spec: input/commands#R35
#[test]
fn a_lisp_command_runs_commands_of_both_lisp_front_ends_as_one_undo_step() {
    let mut session = session();
    type_text(&mut session, "one twoWords");
    press(&mut session, "C-a");
    let steps = session.editor.undo_tree().len();

    // upcase-word-at-point (control Lisp) upcases "one"; snake-case-word (elisp-lite, with s.el)
    // rewrites the word before point, "ONE", to "one"; stamp-line (this test's fixture)
    // runs the native newline in between its own edits. Four commands, three of them Lisp,
    // nested through the core.
    press_lisp(&mut session, "C-c t a");
    assert_eq!(session.editor.text(), "one[\n] twoWords");
    assert_eq!(session.editor.undo_tree().len(), steps + 1);
    assert!(session.host().unwrap().background().is_empty());

    undo(&mut session, 1);
    assert_eq!(session.editor.text(), "one twoWords");
    press(&mut session, "C-/");
    assert_eq!(session.editor.text(), "one twoWord");
}

// spec: input/commands#R10, input/commands#R11
#[test]
fn a_command_declared_local_cannot_run_one_that_edits() {
    let mut session = session();
    type_text(&mut session, "ab");
    press(&mut session, "C-a");
    let logged = session.editor.log().len();

    let error = failed(press(&mut session, "C-c t o"));
    assert_eq!(error.kind, error_kind::EFFECT_DENIED);
    assert!(
        error.message.contains("overreach") && error.message.contains("newline"),
        "{error}"
    );
    // forward-char, which is local, ran; newline did not.
    assert_eq!(session.editor.point(), 1);
    assert_eq!(session.editor.text(), "ab");
    assert_eq!(session.editor.log().len(), logged);
    assert!(session.editor.message().unwrap().contains("effect-denied"));
}

// spec: input/commands#R49, input/commands#R51, input/commands#R52
#[test]
fn a_nested_command_that_never_ends_goes_to_the_background_and_c_g_stops_it() {
    let budget = Duration::from_millis(50);
    let mut session = session_with(budget);
    type_text(&mut session, "ab");

    let started = Instant::now();
    let id = match press(&mut session, "C-c t f") {
        SessionOutcome::Lisp {
            outcome: InvokeOutcome::Background(id),
            ..
        } => id,
        other => panic!("{other:?}"),
    };
    edom_test_support::timing_assert!(
        started.elapsed() < budget + Duration::from_secs(2),
        "the key waited {:?} for a command that never ends",
        started.elapsed()
    );
    // The outer command's first edit was flushed before the inner command started, and the
    // inner command is in its endless body (it says so first). C-g is pressed only then: a
    // C-g while the runtime hands the nested invoke over is another case (it answered
    // control-error, not cancelled, when this test met it on a loaded machine).
    let deadline = Instant::now() + edom_test_support::deadline();
    while session.editor.text() != "abkept" || !session.editor.message_log().contains("spinning") {
        session.pump();
        assert!(
            Instant::now() < deadline,
            "{:?}, {}",
            session.editor.text(),
            session.editor.message_log()
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    // Keys are served while both commands are stuck. (Typing would make the outer
    // command's next batch stale; moving the window's point does not matter here.)
    assert_eq!(session.background_commands().len(), 1);

    press(&mut session, "C-g");
    let result = loop {
        if let Some((_, result)) = session.pump().into_iter().find(|(done, _)| *done == id) {
            break result;
        }
        assert!(Instant::now() < deadline, "cancel never arrived");
        std::thread::sleep(Duration::from_millis(1));
    };
    assert_eq!(result.unwrap_err().kind, error_kind::CANCELLED);
    assert!(session.background_commands().is_empty());
    assert_eq!(session.editor.text(), "abkept");

    // The runtime is as usable as before, nested commands included.
    press(&mut session, "C-e");
    press_lisp(&mut session, "C-c t s");
    assert_eq!(session.editor.text(), "abkept[\n]");
}

// spec: input/commands#R48
#[test]
fn a_command_that_prompts_leaves_its_prompt_open_for_the_user() {
    let mut session = session();
    type_text(&mut session, "ab");

    press_lisp(&mut session, "C-c t q");
    // run-command returned at once; the command went on editing its buffer.
    let origin: BufferId = 1;
    assert_eq!(session.editor.buffer(origin).unwrap().text(), "abwent on");
    let prompt = session.editor.minibuffer().expect("the prompt is open");
    assert_eq!(prompt.prompt(), "Switch to buffer: ");
    // The user answers it as if a key had opened it.
    type_text(&mut session, "elsewhere");
    press(&mut session, "RET");
    assert!(session.editor.minibuffer().is_none());
    let current = session.editor.current_buffer();
    assert_eq!(session.editor.buffer_name(current), Some("elsewhere"));
}

// ----- the heading motions and the outline ---------------------------------------------------

const URL: &str = "https://example.test/guide";

/// The page as the web view's script reports it: a title, then `sections` sections of a
/// heading, two paragraphs (one with a link) and a list of three items.
fn page(sections: usize) -> String {
    let mut id = 1;
    let mut open = |name: &str, out: &mut String| {
        id += 1;
        out.push_str(&format!(" (o {id} \"{name}\")"));
    };
    let mut out = String::from("(snap \"1000-1\" 0 (o 1 \"body\")");
    open("h1", &mut out);
    out.push_str(" \"Guide\" c");
    for n in 0..sections {
        open("section", &mut out);
        open("h2", &mut out);
        out.push_str(&format!(" \"Part {n}\" c"));
        open("p", &mut out);
        out.push_str(" \"Some words and a \"");
        open("a", &mut out);
        out.push_str(" \"link\" c \".\" c");
        open("p", &mut out);
        out.push_str(" \"More words.\" c");
        open("ul", &mut out);
        for item in ["one", "two", "three"] {
            open("li", &mut out);
            out.push_str(&format!(" \"{item}\" c"));
        }
        out.push_str(" c c");
    }
    out.push_str(" c)");
    out
}

/// Show `page` as a live web page in `session`, mirrored.
fn load_page(session: &mut Session, page: &str) -> BufferId {
    let editor = &mut session.editor;
    editor.set_evil(true);
    editor.set_fetcher(Arc::new(MemNet::new()));
    editor.set_web_host(true);
    let buffer = editor.browse(URL).expect("the page opens");
    for (phase, loading) in [(WebPhase::Committed, true), (WebPhase::Finished, false)] {
        editor.web_event(
            buffer,
            WebEvent::State {
                phase,
                url: Some(URL.to_owned()),
                title: Some("Guide".to_owned()),
                loading,
                history: vec![URL.to_owned()],
                index: 0,
            },
        );
    }
    editor.web_event(buffer, WebEvent::Message(page.to_owned()));
    let start = Instant::now();
    while session
        .editor
        .web_mirror_stats(buffer)
        .is_none_or(|stats| stats.snapshots == 0)
    {
        session.pump();
        assert!(start.elapsed() < Duration::from_secs(10), "no mirror");
        std::thread::sleep(Duration::from_millis(1));
    }
    session.editor.take_web_commands();
    buffer
}

fn evals(session: &mut Session) -> Vec<String> {
    session
        .editor
        .take_web_commands()
        .into_iter()
        .filter_map(|command| match command {
            WebCommand::Eval { script, .. } => Some(script),
            _ => None,
        })
        .collect()
}

/// The before and after of P3-0009. `walk-next-heading` is the motion as it was under
/// protocol version 2 (tests/integration/fixtures/heading-walk.rkt): it walks the mirror
/// with a node query per node visited. `page-next-heading` asks once for the elements with
/// the role heading. Both end on the same heading and ask the page for the same thing.
#[test]
fn the_heading_motion_costs_four_requests_where_the_walk_cost_hundreds() {
    let sections = 40;
    let mut session = session();
    let buffer = load_page(&mut session, &page(sections));
    let nodes = session.editor.web_mirror_stats(buffer).unwrap().nodes;
    let part = |n: usize| session_text_offset(&session, &format!("Part {n}\n"));
    let (first, second) = (part(0), part(1));

    // Before: one query per node visited, and several per heading to find where it starts.
    let walk = requests_for(&mut session, "C-c w n");
    assert_eq!(session.editor.point(), first);
    let asked_by_walk = evals(&mut session);
    assert_eq!(asked_by_walk.len(), 1);

    // After: the elements, the heading's authority, the cursor, the command that focuses.
    let query = requests_for(&mut session, "] ]");
    assert_eq!(session.editor.point(), second);
    let asked = evals(&mut session);
    assert_eq!(asked.len(), 1);
    assert!(asked[0].contains("__edom.focus("), "{asked:?}");
    assert_eq!(
        asked[0].split('(').next(),
        asked_by_walk[0].split('(').next(),
        "both ask the page to focus an element"
    );

    println!(
        "heading motion on a page of {nodes} nodes ({sections} sections): \
         {walk} requests walking the nodes, {query} with the elements query"
    );
    assert_eq!(query, 4);
    assert_eq!(walk, 265);
    // The walk grows with the page; the query does not.
    let previous = requests_for(&mut session, "[ [");
    assert_eq!(previous, 4);
    assert_eq!(session.editor.point(), first);
}

fn session_text_offset(session: &Session, needle: &str) -> usize {
    let text = session.editor.text();
    let at = text
        .find(needle)
        .unwrap_or_else(|| panic!("{needle:?} not in the page"));
    text[..at].chars().count()
}

#[test]
fn the_outline_of_a_page_opens_in_a_buffer_of_its_own() {
    let mut session = session();
    let buffer = load_page(&mut session, &page(2));
    let steps = session.editor.undo_tree().len();

    press_lisp(&mut session, "C-c o");
    let outline = session.editor.current_buffer();
    assert_ne!(outline, buffer);
    assert_eq!(session.editor.buffer_name(outline), Some("*outline*"));
    assert_eq!(session.editor.text(), "Guide\n  Part 0\n  Part 1\n");
    assert_eq!(
        session
            .editor
            .window_buffer(session.editor.selected_window()),
        Some(outline)
    );
    assert!(session.editor.buffer_file(outline).is_none());
    // A buffer is not an edit: there is nothing to undo.
    assert_eq!(session.editor.undo_tree().len(), steps);

    // Asked again from the page, a second outline gets a name of its own.
    session.editor.switch_to_buffer(buffer).unwrap();
    press_lisp(&mut session, "C-c o");
    let second = session.editor.current_buffer();
    assert_eq!(session.editor.buffer_name(second), Some("*outline*<2>"));
    assert_ne!(second, outline);
}
