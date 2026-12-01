//! A command defined in the control Lisp reads a live web page through the tree and acts on
//! it, through the real Racket runtime. The test plays the host's web view: it reports a
//! load and the page's mirror, and looks at what the editor then asks of the view.

use std::sync::Arc;
use std::time::{Duration, Instant};

use edom_core::{Authority, BufferId, Effect, HandlerKind, MemNet, WebCommand, WebEvent, WebPhase};
use edom_integration::{lisp_session, press, press_lisp};
use edom_lisp_host::{InvokeOutcome, Session, SessionOutcome};

const URL: &str = "https://example.test/guide";
const PAGE: &str = r#"(snap "1000-1" 0 (o 1 "body") (o 2 "h1") "Guide" c (o 3 "p" "id" "intro") "Intro text with a " (o 11 "a" "href" "https://example.test/x") "link" c "." c (o 4 "section") (o 5 "h2") "Install" c (o 6 "p") "Run it." c c (o 7 "section") (o 8 "h2") "Use" c (o 9 "ul") (o 10 "li") "one" c c c c)"#;

/// A session whose host shows web pages, with `URL` loaded and mirrored.
fn session_with_page() -> (Session, BufferId) {
    let mut session = lisp_session();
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
    editor.web_event(buffer, WebEvent::Message(PAGE.to_owned()));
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
    (session, buffer)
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

// spec: web/browser#R43
#[test]
fn a_lisp_command_reads_a_live_page_through_the_tree_and_asks_the_page_to_act() {
    let (mut session, buffer) = session_with_page();
    let editor = &session.editor;
    assert_eq!(
        editor.text(),
        "Guide\nIntro text with a link.\nInstall\nRun it.\nUse\none"
    );
    let spec = editor
        .command("page-next-heading")
        .expect("defined by the init");
    assert_eq!(spec.effect, Effect::External);
    assert!(spec.source.file.ends_with("lisp/init/page-commands.rkt"));
    assert_eq!(
        editor.command_kind("page-next-heading"),
        Some(HandlerKind::Remote)
    );
    let described = editor.describe_key(&"] ]".parse().unwrap()).unwrap();
    assert_eq!(described.command, "page-next-heading");
    assert_eq!(described.layer, "page/normal");
    let logged = editor.log().len();

    // The cursor is at the top, on the first heading: the next one is "Install". The
    // command found it by walking mirrored nodes with node queries, put the cursor on it,
    // and asked the page to show it.
    press_lisp(&mut session, "] ]");
    let install = session.editor.web_node(buffer, 5).unwrap();
    assert_eq!(
        session.editor.tree().node(install).unwrap().authority(),
        Authority::Mirrored
    );
    assert_eq!(
        session.editor.point(),
        session.editor.text().find("Install").unwrap()
    );
    assert_eq!(
        evals(&mut session),
        ["window.__edom && __edom.focus(\"1000-1\", 5)"]
    );

    press_lisp(&mut session, "] ]");
    assert_eq!(
        session.editor.point(),
        session.editor.text().find("Use").unwrap()
    );
    assert_eq!(
        evals(&mut session),
        ["window.__edom && __edom.focus(\"1000-1\", 8)"]
    );

    // There is no heading after the last.
    match press(&mut session, "] ]") {
        SessionOutcome::Lisp {
            outcome: InvokeOutcome::Failed(error),
            ..
        } => assert!(error.message.contains("No heading after"), "{error}"),
        other => panic!("{other:?}"),
    }
    assert!(evals(&mut session).is_empty());

    press_lisp(&mut session, "[ [");
    assert_eq!(
        evals(&mut session),
        ["window.__edom && __edom.focus(\"1000-1\", 5)"]
    );
    press_lisp(&mut session, "[ [");
    assert_eq!(session.editor.point(), 0);
    assert_eq!(
        evals(&mut session),
        ["window.__edom && __edom.focus(\"1000-1\", 2)"]
    );

    // Moving the cursor and asking the page are not edits: nothing was logged, and the
    // mirror is as the page reported it.
    assert_eq!(session.editor.log().len(), logged);
    assert_eq!(session.editor.web_mirror_stats(buffer).unwrap().nodes, 19);
}

// spec: web/browser#R44
#[test]
fn zap_element_on_a_live_page_asks_the_page_to_remove_its_element() {
    let (mut session, buffer) = session_with_page();
    let logged = session.editor.log().len();
    // The cursor goes into the first paragraph, as a motion would put it there.
    let intro = session.editor.web_node(buffer, 3).unwrap();
    session.editor.set_focus(intro).unwrap();
    let described = session
        .editor
        .describe_key(&"C-c z".parse().unwrap())
        .unwrap();
    assert_eq!(described.command, "zap-element");

    press_lisp(&mut session, "C-c z");
    // The page is told; the mirror changes when the page says it has.
    assert_eq!(
        evals(&mut session),
        ["window.__edom && __edom.remove(\"1000-1\", 3)"]
    );
    assert!(session.editor.tree().node(intro).is_some());
    assert!(session.editor.text().contains("Intro text"));
    assert_eq!(session.editor.log().len(), logged);

    // The page reports its change: the mirror follows.
    session.editor.web_event(
        buffer,
        WebEvent::Message(
            r#"(patch "1000-1" (1 (o 1 "body") (o 2 "h1") "Guide" c (o 4 "section") (o 5 "h2") "Install" c c c))"#
                .to_owned(),
        ),
    );
    // The top of the mirror is not patched; the page sends a snapshot for that. A patch
    // of the body is refused and the page is asked to start over.
    let start = Instant::now();
    while session.editor.web_mirror_stats(buffer).unwrap().dropped == 0 {
        session.pump();
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(1));
    }
    // Asked through the script's channel, which gives the page no activation
    // (spec/web/browser-security.md#R7).
    let told: Vec<String> = session
        .editor
        .take_web_commands()
        .into_iter()
        .filter_map(|command| match command {
            WebCommand::Tell { message, .. } => Some(message),
            _ => None,
        })
        .collect();
    assert_eq!(told, [r#"["resync"]"#]);
}
