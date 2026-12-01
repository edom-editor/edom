//! The host against a scripted fake Lisp peer on the other end of a socket pair.

use std::os::unix::net::UnixStream;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use edom_core::{
    error_kind, Editor, Effect, KeyChord, KeySeq, Op, Query, RemoteInvocation, TxnSource, Value,
    WireError,
};
use edom_lisp_host::testing::{self, FakePeer, WakeSignal};
use edom_lisp_host::{
    GcPause, HostError, InvokeOutcome, LispHost, Session, SessionOutcome, LISP_DEAD,
};
use edom_protocol::{CoreToLisp, LispToCore, PROTOCOL_VERSION};

/// Long enough that only a hang reaches it.
const LONG: Duration = Duration::from_secs(20);
/// Slack allowed on top of a budget before a call counts as having blocked.
const MARGIN: Duration = Duration::from_millis(250);

fn start<F>(budget: Duration, script: F) -> (Session, WakeSignal, JoinHandle<()>)
where
    F: FnOnce(FakePeer) + Send + 'static,
{
    let (stream, peer) = testing::spawn_peer(script);
    let mut editor = Editor::new();
    let mut host = LispHost::from_stream(stream, &mut editor, LONG).expect("handshake");
    let (waker, wake) = testing::wake_channel();
    host.set_waker(waker);
    (Session::with_host(editor, host, budget), wake, peer)
}

/// Handshake, register upcase-word-at-point on `C-c u`, `ready`.
fn boot(peer: &mut FakePeer) {
    peer.handshake().unwrap();
    testing::register_upcase(peer).unwrap();
    peer.ready().unwrap();
}

fn type_text(session: &mut Session, text: &str) {
    for c in text.chars() {
        session.key(KeyChord::char(c));
    }
}

fn press(session: &mut Session, keys: &str) -> SessionOutcome {
    let seq: KeySeq = keys.parse().unwrap();
    let mut last = None;
    for chord in seq.chords() {
        last = Some(session.key(*chord));
    }
    last.unwrap()
}

fn goto(session: &mut Session, pos: u64) {
    session
        .editor
        .apply_ops(1, &[Op::SetPoint { pos }], TxnSource::User, None)
        .unwrap();
}

fn lisp_outcome(outcome: SessionOutcome) -> InvokeOutcome {
    match outcome {
        SessionOutcome::Lisp { outcome, .. } => outcome,
        other @ SessionOutcome::Core(_) => panic!("expected a Lisp dispatch, got {other:?}"),
    }
}

/// Pump on each wake-up until the host has noticed that the connection ended.
fn pump_until_dead(session: &mut Session, wake: &WakeSignal) {
    let deadline = Instant::now() + LONG;
    loop {
        session.pump();
        if session.host().unwrap().death_reason().is_some() {
            return;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(wake.wait(remaining), "the host never noticed the close");
    }
}

fn invocation(command: &str) -> RemoteInvocation {
    RemoteInvocation {
        command: command.to_owned(),
        args: Vec::new(),
        buffer: 1,
        point: 0,
        point_max: 0,
        rev: 0,
        focus: 1,
        prefix_arg: None,
        advice: Vec::new(),
        principal: edom_core::principal::Principal::EDOM,
        chain: Vec::new(),
    }
}

// ----- handshake -----------------------------------------------------------------------------

// spec: lisp/runtime#R13
#[test]
fn handshake_registers_commands_and_bindings() {
    let (stream, peer) = testing::spawn_peer(|mut peer| {
        boot(&mut peer);
        peer.wait_closed();
    });
    let mut editor = Editor::new();
    let host = LispHost::from_stream(stream, &mut editor, LONG).unwrap();
    assert!(host.is_alive());
    assert_eq!(host.runtime(), testing::FAKE_RUNTIME);
    assert_eq!(host.child_pid(), None);

    let description = editor
        .describe_key(&testing::UPCASE_KEY.parse().unwrap())
        .expect("C-c u is bound");
    assert_eq!(description.command, testing::UPCASE_COMMAND);
    let spec = description.spec.clone().expect("command is defined");
    assert_eq!(spec.effect, Effect::Reversible);
    assert_eq!(
        (spec.source.file.as_str(), spec.source.line),
        testing::UPCASE_SOURCE
    );
    let text = description.to_string();
    assert!(
        text.contains("lisp/examples/commands.rkt:12") && text.contains("reversible"),
        "{text}"
    );

    drop(host);
    peer.join().unwrap();
}

// spec: lisp/runtime#R11
#[test]
fn wrong_protocol_version_is_answered_with_this_sides_version_and_a_close() {
    let (stream, peer) = testing::spawn_peer(|mut peer| {
        peer.hello(1).unwrap();
        // The welcome names the version the host speaks; then the connection closes.
        assert_eq!(
            peer.recv().unwrap(),
            CoreToLisp::Welcome {
                protocol: PROTOCOL_VERSION
            }
        );
        assert!(matches!(peer.recv(), Err(testing::PeerError::Closed)));
    });
    let mut editor = Editor::new();
    match LispHost::from_stream(stream, &mut editor, LONG) {
        Err(HostError::Handshake(why)) => assert!(why.contains("protocol 1"), "{why}"),
        other => panic!("expected a handshake error, got {other:?}"),
    }
    peer.join().unwrap();
}

// spec: lisp/runtime#R16
#[test]
fn handshake_times_out_when_ready_never_comes() {
    let (stream, peer) = testing::spawn_peer(|mut peer| {
        peer.handshake().unwrap();
        peer.wait_closed();
    });
    let mut editor = Editor::new();
    let timeout = Duration::from_millis(100);
    let start = Instant::now();
    let result = LispHost::from_stream(stream, &mut editor, timeout);
    let elapsed = start.elapsed();
    match result {
        Err(HostError::Handshake(why)) => assert!(why.contains("timed out"), "{why}"),
        other => panic!("expected a handshake error, got {other:?}"),
    }
    assert!(elapsed >= timeout, "{elapsed:?}");
    edom_test_support::timing_assert!(elapsed < timeout + Duration::from_secs(2), "{elapsed:?}");
    peer.join().unwrap();
}

// spec: lisp/runtime#R11
#[test]
fn handshake_times_out_when_the_peer_is_silent() {
    let (stream, peer) = testing::spawn_peer(|mut peer| peer.wait_closed());
    let mut editor = Editor::new();
    match LispHost::from_stream(stream, &mut editor, Duration::from_millis(50)) {
        Err(HostError::Handshake(why)) => assert!(why.contains("hello"), "{why}"),
        other => panic!("expected a handshake error, got {other:?}"),
    }
    peer.join().unwrap();
}

// spec: lisp/runtime#R11
#[test]
fn peer_closing_during_the_handshake_is_an_error() {
    let (stream, peer) = testing::spawn_peer(|mut peer| {
        peer.handshake().unwrap();
        peer.close();
    });
    let mut editor = Editor::new();
    let start = Instant::now();
    match LispHost::from_stream(stream, &mut editor, LONG) {
        Err(HostError::Handshake(why)) => assert!(why.contains("closed"), "{why}"),
        other => panic!("expected a handshake error, got {other:?}"),
    }
    assert!(start.elapsed() < LONG / 2);
    peer.join().unwrap();
}

// spec: lisp/runtime#R11
#[test]
fn a_first_message_other_than_hello_fails_the_handshake() {
    let (stream, peer) = testing::spawn_peer(|mut peer| {
        peer.ready().unwrap();
        peer.wait_closed();
    });
    let mut editor = Editor::new();
    match LispHost::from_stream(stream, &mut editor, LONG) {
        Err(HostError::Handshake(why)) => assert!(why.contains("expected hello"), "{why}"),
        other => panic!("expected a handshake error, got {other:?}"),
    }
    peer.join().unwrap();
}

// ----- invoke --------------------------------------------------------------------------------

// spec: lisp/runtime#R25
#[test]
fn invoke_edits_through_transactions_and_undoes_as_one_step() {
    let (mut session, _wake, peer) = start(LONG, |peer| testing::serve_upcase(peer).unwrap());
    type_text(&mut session, "hello world");
    goto(&mut session, 0);

    let outcome = press(&mut session, "C-c u");
    assert_eq!(
        outcome,
        SessionOutcome::Lisp {
            command: "upcase-word-at-point".into(),
            outcome: InvokeOutcome::Done
        }
    );
    assert_eq!(session.editor.text(), "HELLO world");
    assert_eq!(session.editor.point(), 5);

    // The command sent a delete batch and an insert batch; one undo reverts both.
    assert!(session.editor.undo());
    assert_eq!(session.editor.text(), "hello world");
    // The next undo step is the last typed character, not half of the Lisp command.
    assert!(session.editor.undo());
    assert_eq!(session.editor.text(), "hello worl");

    drop(session);
    peer.join().unwrap();
}

#[test]
fn core_errors_come_back_as_error_replies_and_leave_the_buffer_alone() {
    let (tx, rx) = mpsc::channel();
    let (mut session, _wake, peer) = start(LONG, move |mut peer| {
        boot(&mut peer);
        let invoke = peer.next_invoke().unwrap();
        let bad_ops = peer
            .ops(
                Some(invoke.id),
                1,
                vec![
                    Op::Insert {
                        pos: 0,
                        text: "x".into(),
                    },
                    Op::Delete { start: 2, end: 99 },
                ],
            )
            .unwrap();
        let no_buffer = peer.query(42, Query::Point).unwrap();
        let bad_range = peer
            .query(1, Query::BufferSubstring { start: 0, end: 99 })
            .unwrap();
        let no_layer = peer
            .bind_key("nope", "C-c x", "upcase-word-at-point")
            .unwrap();
        let bad_key = peer
            .bind_key("global", "C-", "upcase-word-at-point")
            .unwrap();
        let still_fine = peer.query(1, Query::PointMax).unwrap();
        tx.send((bad_ops, no_buffer, bad_range, no_layer, bad_key, still_fine))
            .unwrap();
        peer.done(invoke.id, Ok(())).unwrap();
        peer.wait_closed();
    });
    type_text(&mut session, "abc");

    assert_eq!(
        lisp_outcome(press(&mut session, "C-c u")),
        InvokeOutcome::Done
    );
    let (bad_ops, no_buffer, bad_range, no_layer, bad_key, still_fine) = rx.recv().unwrap();
    let kind = |reply: testing::Reply| reply.unwrap_err().kind;
    assert_eq!(kind(bad_ops), error_kind::OUT_OF_RANGE);
    assert_eq!(kind(no_buffer), error_kind::UNKNOWN_BUFFER);
    assert_eq!(kind(bad_range), error_kind::OUT_OF_RANGE);
    assert_eq!(kind(no_layer), error_kind::UNKNOWN_LAYER);
    assert_eq!(kind(bad_key), error_kind::BAD_KEY);
    assert_eq!(still_fine, Ok(Value::Int(3)));
    assert_eq!(session.editor.text(), "abc");
    // Nothing was logged for the failed batch.
    assert!(session.editor.undo());
    assert_eq!(session.editor.text(), "ab");

    drop(session);
    peer.join().unwrap();
}

// spec: input/commands#R38, lisp/runtime#R25
#[test]
fn done_with_an_error_fails_the_command_and_shows_the_message() {
    let (mut session, _wake, peer) = start(LONG, |mut peer| {
        boot(&mut peer);
        let invoke = peer.next_invoke().unwrap();
        peer.ops(
            Some(invoke.id),
            1,
            vec![Op::Insert {
                pos: 0,
                text: "kept".into(),
            }],
        )
        .unwrap()
        .unwrap();
        peer.done(
            invoke.id,
            Err(WireError::new(
                "elisp-error",
                "Wrong type argument: stringp, 3",
            )),
        )
        .unwrap();
        peer.wait_closed();
    });
    let outcome = lisp_outcome(press(&mut session, "C-c u"));
    assert_eq!(
        outcome,
        InvokeOutcome::Failed(WireError::new(
            "elisp-error",
            "Wrong type argument: stringp, 3"
        ))
    );
    assert!(session.editor.message().unwrap().contains("stringp"));
    // The core rolls nothing back on a failed command (protocol section 7, done).
    assert_eq!(session.editor.text(), "kept");
    assert!(session.lisp_alive());

    drop(session);
    peer.join().unwrap();
}

// spec: input/commands#R45, input/commands#R46, lisp/runtime#R26
#[test]
fn a_slow_command_goes_to_the_background_and_typing_continues() {
    let budget = Duration::from_millis(20);
    let (release, released) = mpsc::channel::<()>();
    let (mut session, wake, peer) = start(budget, move |mut peer| {
        boot(&mut peer);
        let invoke = peer.next_invoke().unwrap();
        // Stay silent until the test has typed.
        released.recv().unwrap();
        testing::upcase_word(&mut peer, &invoke).unwrap();
        peer.done(invoke.id, Ok(())).unwrap();
        peer.wait_closed();
    });
    type_text(&mut session, "hello");
    goto(&mut session, 0);

    let start = Instant::now();
    let outcome = lisp_outcome(press(&mut session, "C-c u"));
    let elapsed = start.elapsed();
    let InvokeOutcome::Background(id) = outcome else {
        panic!("expected the command to go to the background, got {outcome:?}");
    };
    assert!(elapsed >= budget, "{elapsed:?}");
    edom_test_support::timing_assert!(elapsed < budget + MARGIN, "invoke blocked for {elapsed:?}");
    assert_eq!(session.host().unwrap().background(), vec![id]);
    assert_eq!(
        session.background_commands(),
        vec![(id, "upcase-word-at-point".to_owned())]
    );
    assert!(session.editor.message().unwrap().contains("background"));

    // Typing goes through the same session while the command is still running.
    type_text(&mut session, "x");
    assert_eq!(session.editor.text(), "xhello");
    assert!(session.pump().is_empty());

    release.send(()).unwrap();
    let completed = testing::pump_until_completed(&mut session, &wake, 1, LONG);
    assert_eq!(completed, vec![(id, Ok(()))]);
    // The late batches applied to the buffer as it was when they arrived (point is after "x").
    assert_eq!(session.editor.text(), "xHELLO");
    assert!(session.host().unwrap().background().is_empty());
    assert!(session.background_commands().is_empty());
    // Typing cleared the "still running" notice, so completion leaves the message alone.
    assert_eq!(session.editor.message(), None);

    // Still one undo step, even though it finished in the background.
    assert!(session.editor.undo());
    assert_eq!(session.editor.text(), "xhello");

    drop(session);
    peer.join().unwrap();
}

// spec: input/commands#R45, input/commands#R46, lisp/runtime#R28
#[test]
fn a_background_command_that_fails_later_is_reported_by_pump() {
    let (release, released) = mpsc::channel::<()>();
    let (mut session, wake, peer) = start(Duration::from_millis(5), move |mut peer| {
        boot(&mut peer);
        let invoke = peer.next_invoke().unwrap();
        released.recv().unwrap();
        peer.done(invoke.id, Err(WireError::new("control-error", "boom")))
            .unwrap();
        peer.wait_closed();
    });
    let InvokeOutcome::Background(id) = lisp_outcome(press(&mut session, "C-c u")) else {
        panic!("expected a background command");
    };
    release.send(()).unwrap();
    let completed = testing::pump_until_completed(&mut session, &wake, 1, LONG);
    assert_eq!(
        completed,
        vec![(id, Err(WireError::new("control-error", "boom")))]
    );
    let message = session.editor.message().unwrap();
    assert!(
        message.contains("upcase-word-at-point failed in the background")
            && message.contains("boom"),
        "{message}"
    );

    drop(session);
    peer.join().unwrap();
}

// spec: input/commands#R45, input/commands#R46, lisp/runtime#R28
#[test]
fn a_background_command_that_finishes_replaces_its_notice() {
    let (release, released) = mpsc::channel::<()>();
    let (mut session, wake, peer) = start(Duration::from_millis(5), move |mut peer| {
        boot(&mut peer);
        let invoke = peer.next_invoke().unwrap();
        released.recv().unwrap();
        peer.done(invoke.id, Ok(())).unwrap();
        peer.wait_closed();
    });
    let InvokeOutcome::Background(id) = lisp_outcome(press(&mut session, "C-c u")) else {
        panic!("expected a background command");
    };
    assert_eq!(
        session.editor.message(),
        Some("upcase-word-at-point is still running in the background")
    );
    release.send(()).unwrap();
    let completed = testing::pump_until_completed(&mut session, &wake, 1, LONG);
    assert_eq!(completed, vec![(id, Ok(()))]);
    assert_eq!(
        session.editor.message(),
        Some("upcase-word-at-point finished")
    );

    drop(session);
    peer.join().unwrap();
}

// spec: lisp/runtime#R27
#[test]
fn done_for_a_background_invoke_arriving_during_a_later_invoke_completes_the_older_one() {
    let (release, released) = mpsc::channel::<()>();
    let (stream, peer) = testing::spawn_peer(move |mut peer| {
        boot(&mut peer);
        let first = peer.next_invoke().unwrap();
        released.recv().unwrap();
        let second = peer.next_invoke().unwrap();
        // A request of the background invoke, served while the second one is in the
        // foreground, then its done. (After its done it would be refused: principals R40.)
        peer.ops(
            Some(first.id),
            1,
            vec![Op::Insert {
                pos: 0,
                text: "late".into(),
            }],
        )
        .unwrap()
        .unwrap();
        peer.done(first.id, Ok(())).unwrap();
        peer.done(second.id, Ok(())).unwrap();
        peer.wait_closed();
    });
    let mut editor = Editor::new();
    let mut host = LispHost::from_stream(stream, &mut editor, LONG).unwrap();

    let first = host.invoke(
        &mut editor,
        invocation("upcase-word-at-point"),
        Duration::from_millis(5),
    );
    let InvokeOutcome::Background(first) = first else {
        panic!("expected a background command, got {first:?}");
    };
    release.send(()).unwrap();
    assert_eq!(
        host.invoke(&mut editor, invocation("upcase-word-at-point"), LONG),
        InvokeOutcome::Done
    );
    assert_eq!(editor.text(), "late");
    assert!(host.background().is_empty());
    assert_eq!(host.pump(&mut editor), vec![(first, Ok(()))]);
    assert!(host.pump(&mut editor).is_empty());

    drop(host);
    peer.join().unwrap();
}

// spec: lisp/runtime#R57
#[test]
fn gc_pauses_are_collected_in_order() {
    let (mut session, _wake, peer) = start(LONG, |mut peer| {
        peer.handshake().unwrap();
        peer.gc_pause(100, false).unwrap();
        testing::register_upcase(&mut peer).unwrap();
        peer.ready().unwrap();
        let invoke = peer.next_invoke().unwrap();
        peer.gc_pause(850, false).unwrap();
        peer.query(1, Query::Point).unwrap().unwrap();
        peer.gc_pause(12_000, true).unwrap();
        peer.done(invoke.id, Ok(())).unwrap();
        peer.wait_closed();
    });
    assert_eq!(
        lisp_outcome(press(&mut session, "C-c u")),
        InvokeOutcome::Done
    );
    let pause = |micros, major| GcPause { micros, major };
    let host = session.host().unwrap();
    assert_eq!(
        host.drain_gc_pauses(),
        vec![pause(100, false), pause(850, false), pause(12_000, true)]
    );
    assert!(host.drain_gc_pauses().is_empty());

    drop(session);
    peer.join().unwrap();
}

/// `Session::key` must come back at the invoke budget even where the kernel fires timers late.
/// macOS defers the timers of a process running at reduced priority by a multiple of the
/// interval asked for: a 4 ms timed wait was measured to take 20 to 36 ms there, which is how
/// long the key that started a slow command used to block.
///
/// The bound is on the median of 21 invokes, so a few of them losing the CPU on a loaded machine
/// cannot fail the test. It is three times the budget (12 ms): a wait that does not depend on
/// timers sits at 4.0 ms, a deferred timer at 20 ms or more.
// spec: lisp/runtime#R20, lisp/runtime#R58
#[test]
fn a_slow_command_returns_at_the_budget_not_when_a_late_timer_fires() {
    const ROUNDS: usize = 21;
    let budget = Duration::from_millis(4);
    let (release, released) = mpsc::channel::<()>();
    let (mut session, wake, peer) = start(budget, move |mut peer| {
        boot(&mut peer);
        // Stay silent after each invoke until the test has taken its timing.
        while let Ok(invoke) = peer.next_invoke() {
            if released.recv().is_err() {
                break;
            }
            peer.done(invoke.id, Ok(())).unwrap();
        }
    });

    let mut waits = Vec::with_capacity(ROUNDS);
    for _ in 0..ROUNDS {
        session.key("C-c".parse::<KeySeq>().unwrap().chords()[0]);
        let start = Instant::now();
        let outcome = lisp_outcome(session.key(KeyChord::char('u')));
        let elapsed = start.elapsed();
        assert!(
            matches!(outcome, InvokeOutcome::Background(_)),
            "{outcome:?}"
        );
        assert!(elapsed >= budget, "{elapsed:?}");
        edom_test_support::timing_assert!(
            elapsed < budget + MARGIN,
            "the key blocked for {elapsed:?}"
        );
        waits.push(elapsed);
        release.send(()).unwrap();
        let completed = testing::pump_until_completed(&mut session, &wake, 1, LONG);
        assert_eq!(completed.len(), 1, "{completed:?}");
    }
    waits.sort();
    let median = waits[ROUNDS / 2];
    edom_test_support::timing_assert!(
        median < budget * 3,
        "the key that starts a slow command blocked for {median:?} at the median, budget {budget:?}; all: {waits:?}"
    );

    drop(session);
    peer.join().unwrap();
}

// ----- budgets under hostile peers -----------------------------------------------------------

/// The peer answers an invoke with an endless stream of queries and reads every reply.
// spec: input/commands#R45, input/commands#R46, lisp/runtime#R20
#[test]
fn a_flood_of_queries_cannot_hold_invoke_past_its_deadline() {
    let budget = Duration::from_millis(30);
    let (host_end, peer_end) = UnixStream::pair().unwrap();
    let mut drain_end = peer_end.try_clone().unwrap();
    let peer = thread::spawn(move || {
        let mut peer = FakePeer::new(peer_end).unwrap();
        boot(&mut peer);
        let _invoke = peer.next_invoke().unwrap();
        // Read and discard replies so the flood never stalls on a full socket.
        let drain = thread::spawn(move || {
            let _ = std::io::copy(&mut drain_end, &mut std::io::sink());
        });
        loop {
            let id = peer.fresh_id();
            let query = LispToCore::Query {
                package: None,
                id,
                buffer: 1,
                query: Query::PointMax,
                invoke: None,
            };
            if peer.send(&query).is_err() {
                break;
            }
        }
        drain.join().unwrap();
    });
    let mut editor = Editor::new();
    let host = LispHost::from_stream(host_end, &mut editor, LONG).unwrap();
    let mut session = Session::with_host(editor, host, budget);

    let start = Instant::now();
    let outcome = lisp_outcome(press(&mut session, "C-c u"));
    let elapsed = start.elapsed();
    assert!(
        matches!(outcome, InvokeOutcome::Background(_)),
        "{outcome:?}"
    );
    edom_test_support::timing_assert!(elapsed < budget + MARGIN, "invoke blocked for {elapsed:?}");

    // The flood continues; typing and pumping stay bounded.
    type_text(&mut session, "ok");
    assert_eq!(session.editor.text(), "ok");
    let start = Instant::now();
    session.pump();
    let elapsed = start.elapsed();
    edom_test_support::timing_assert!(elapsed < MARGIN, "pump blocked for {elapsed:?}");
    assert!(session.lisp_alive());

    drop(session);
    peer.join().unwrap();
}

/// The peer floods queries and never reads a reply, so the socket fills in both directions.
// spec: lisp/runtime#R54
#[test]
fn a_peer_that_never_reads_replies_cannot_block_the_host() {
    let budget = Duration::from_millis(30);
    let (mut session, _wake, peer) = start(budget, |mut peer| {
        boot(&mut peer);
        let _invoke = peer.next_invoke().unwrap();
        loop {
            let id = peer.fresh_id();
            let query = LispToCore::Query {
                package: None,
                id,
                buffer: 1,
                query: Query::BufferSubstring {
                    start: 0,
                    end: 4096,
                },
                invoke: None,
            };
            if peer.send(&query).is_err() {
                break;
            }
        }
    });
    type_text(&mut session, &"abcdefgh".repeat(512));

    let start = Instant::now();
    let outcome = lisp_outcome(press(&mut session, "C-c u"));
    let elapsed = start.elapsed();
    assert!(
        matches!(outcome, InvokeOutcome::Background(_)),
        "{outcome:?}"
    );
    edom_test_support::timing_assert!(elapsed < budget + MARGIN, "invoke blocked for {elapsed:?}");

    for _ in 0..50 {
        let start = Instant::now();
        session.pump();
        session.key(KeyChord::char('z'));
        let elapsed = start.elapsed();
        edom_test_support::timing_assert!(elapsed < MARGIN, "pump and key blocked for {elapsed:?}");
    }
    assert!(session.editor.text().ends_with(&"z".repeat(50)));

    drop(session);
    peer.join().unwrap();
}

// ----- robustness ----------------------------------------------------------------------------

// spec: lisp/runtime#R48
#[test]
fn malformed_requests_get_bad_message_and_unknown_tags_are_ignored() {
    let (tx, rx) = mpsc::channel();
    let (mut session, _wake, peer) = start(LONG, move |mut peer| {
        boot(&mut peer);
        let invoke = peer.next_invoke().unwrap();
        peer.send_text("(query (id 77) (buffer 1) (get nonsense))")
            .unwrap();
        let bad_query = peer.reply_to(77).unwrap();
        peer.send_text("(ops (id 78) (invoke ()) (buffer 1) (list (insert \"x\" 0)))")
            .unwrap();
        let bad_ops = peer.reply_to(78).unwrap();
        peer.send_text(
            "(define-command (id 79) (name \"n\") (effect magical) (doc \"\") (source \"f\" 1))",
        )
        .unwrap();
        let bad_effect = peer.reply_to(79).unwrap();
        // Unknown tags and malformed notifications get no answer and do no harm.
        peer.send_text("(frobnicate (id 80) (x 1))").unwrap();
        peer.send_text("(gc-pause (us \"long\"))").unwrap();
        let after = peer.query(1, Query::PointMax).unwrap();
        tx.send((bad_query, bad_ops, bad_effect, after)).unwrap();
        peer.done(invoke.id, Ok(())).unwrap();
        peer.wait_closed();
    });
    assert_eq!(
        lisp_outcome(press(&mut session, "C-c u")),
        InvokeOutcome::Done
    );
    let (bad_query, bad_ops, bad_effect, after) = rx.recv().unwrap();
    for reply in [bad_query, bad_ops, bad_effect] {
        assert_eq!(reply.unwrap_err().kind, error_kind::BAD_MESSAGE);
    }
    assert_eq!(after, Ok(Value::Int(0)));
    assert_eq!(session.editor.text(), "");
    assert!(session.editor.command("n").is_none());
    assert!(session.lisp_alive());
    assert!(session.host().unwrap().drain_gc_pauses().is_empty());

    drop(session);
    peer.join().unwrap();
}

// spec: lisp/runtime#R48
#[test]
fn a_malformed_done_with_an_id_fails_that_invoke() {
    let (mut session, _wake, peer) = start(LONG, |mut peer| {
        boot(&mut peer);
        let invoke = peer.next_invoke().unwrap();
        peer.send_text(&format!("(done (id {}) (maybe))", invoke.id))
            .unwrap();
        peer.wait_closed();
    });
    match lisp_outcome(press(&mut session, "C-c u")) {
        InvokeOutcome::Failed(error) => assert_eq!(error.kind, error_kind::BAD_MESSAGE),
        other => panic!("expected a failure, got {other:?}"),
    }
    assert!(session.lisp_alive());

    drop(session);
    peer.join().unwrap();
}

// spec: lisp/runtime#R21, lisp/runtime#R47
#[test]
fn peer_disconnect_mid_invoke_fails_it_and_marks_the_host_dead() {
    let (mut session, _wake, peer) = start(LONG, |mut peer| {
        boot(&mut peer);
        let _invoke = peer.next_invoke().unwrap();
        peer.query(1, Query::Point).unwrap().unwrap();
        peer.close();
    });
    let start = Instant::now();
    let outcome = lisp_outcome(press(&mut session, "C-c u"));
    assert!(start.elapsed() < LONG / 2, "waited for the whole budget");
    match &outcome {
        InvokeOutcome::Failed(error) => {
            assert_eq!(error.kind, LISP_DEAD);
            assert!(error.message.contains("closed"), "{error}");
        }
        other => panic!("expected a failure, got {other:?}"),
    }
    assert!(!session.lisp_alive());
    assert!(!session.host().unwrap().is_alive());
    assert!(session.host().unwrap().death_reason().is_some());

    // Later Lisp keys fail with a message; native keys still work.
    let outcome = lisp_outcome(press(&mut session, "C-c u"));
    assert!(matches!(&outcome, InvokeOutcome::Failed(e) if e.kind == LISP_DEAD));
    assert!(session
        .editor
        .message()
        .unwrap()
        .contains("Lisp runtime is not running"));
    type_text(&mut session, "ok");
    assert_eq!(session.editor.text(), "ok");
    assert!(session.pump().is_empty());

    peer.join().unwrap();
}

// spec: lisp/runtime#R27, lisp/runtime#R47
#[test]
fn background_invokes_fail_when_the_peer_goes_away() {
    let (release, released) = mpsc::channel::<()>();
    let (mut session, wake, peer) = start(Duration::from_millis(5), move |mut peer| {
        boot(&mut peer);
        let _invoke = peer.next_invoke().unwrap();
        released.recv().unwrap();
        peer.close();
    });
    let InvokeOutcome::Background(id) = lisp_outcome(press(&mut session, "C-c u")) else {
        panic!("expected a background command");
    };
    release.send(()).unwrap();
    let completed = testing::pump_until_completed(&mut session, &wake, 1, LONG);
    assert_eq!(completed.len(), 1);
    assert_eq!(completed[0].0, id);
    assert_eq!(completed[0].1.as_ref().unwrap_err().kind, LISP_DEAD);
    assert!(session.host().unwrap().background().is_empty());
    assert!(!session.lisp_alive());
    assert!(session
        .editor
        .message()
        .unwrap()
        .contains("failed in the background"));

    peer.join().unwrap();
}

/// Frames the host cannot decode end the session instead of desynchronising it.
// spec: lisp/runtime#R47
#[test]
fn undecodable_and_oversized_frames_mark_the_host_dead() {
    type Poison = fn(&mut FakePeer);
    let cases: [(&str, Poison, &str); 4] = [
        (
            "syntax error",
            |peer| peer.send_text("(((").unwrap(),
            "syntax",
        ),
        (
            "oversized length",
            |peer| peer.send_bytes(&u32::MAX.to_be_bytes()).unwrap(),
            "exceeds",
        ),
        (
            "not a message",
            |peer| peer.send_text("42").unwrap(),
            "did not hold a message",
        ),
        (
            "request without an id",
            |peer| peer.send_text("(query (buffer 1) (get point))").unwrap(),
            "no usable id",
        ),
    ];
    for (name, poison, expected) in cases {
        let (go, gone) = mpsc::channel::<()>();
        let (mut session, wake, peer) = start(LONG, move |mut peer| {
            boot(&mut peer);
            gone.recv().unwrap();
            poison(&mut peer);
            peer.wait_closed();
        });
        go.send(()).unwrap();
        pump_until_dead(&mut session, &wake);
        let host = session.host().unwrap();
        assert!(!host.is_alive(), "{name}");
        let reason = host.death_reason().unwrap().to_owned();
        assert!(reason.contains(expected), "{name}: {reason}");
        let outcome = lisp_outcome(press(&mut session, "C-c u"));
        assert!(
            matches!(&outcome, InvokeOutcome::Failed(e) if e.kind == LISP_DEAD),
            "{name}: {outcome:?}"
        );
        // The host closed the socket, so the peer's wait ends.
        peer.join().unwrap();
    }
}

// spec: lisp/runtime#R27
#[test]
fn the_waker_is_called_when_a_message_arrives() {
    let (go, gone) = mpsc::channel::<()>();
    let (mut session, wake, peer) = start(LONG, move |mut peer| {
        boot(&mut peer);
        gone.recv().unwrap();
        peer.gc_pause(7, false).unwrap();
        peer.wait_closed();
    });
    go.send(()).unwrap();
    // No polling: every pump below follows a wake-up. (Wake-ups for the tail of the handshake
    // may come first, so one wake-up need not mean the pause has arrived.)
    let mut pauses = Vec::new();
    while pauses.is_empty() {
        assert!(wake.wait(LONG), "the waker was not called");
        session.pump();
        pauses = session.host().unwrap().drain_gc_pauses();
    }
    assert_eq!(
        pauses,
        vec![GcPause {
            micros: 7,
            major: false
        }]
    );

    drop(session);
    peer.join().unwrap();
}

// spec: lisp/runtime#R27
#[test]
fn requests_outside_any_invoke_are_served_by_pump() {
    let (go, gone) = mpsc::channel::<()>();
    let (tx, rx) = mpsc::channel();
    let (mut session, wake, peer) = start(LONG, move |mut peer| {
        boot(&mut peer);
        gone.recv().unwrap();
        let rev = peer
            .ops(
                None,
                1,
                vec![Op::Insert {
                    pos: 0,
                    text: "timer".into(),
                }],
            )
            .unwrap();
        tx.send(rev).unwrap();
        peer.wait_closed();
    });
    go.send(()).unwrap();
    let deadline = Instant::now() + LONG;
    while session.editor.text().is_empty() {
        assert!(wake.wait(deadline.saturating_duration_since(Instant::now())));
        session.pump();
    }
    assert_eq!(session.editor.text(), "timer");
    assert!(matches!(rx.recv().unwrap(), Ok(Value::List(_))));
    // A batch with no invoke id is its own undo step.
    assert!(session.editor.undo());
    assert_eq!(session.editor.text(), "");

    drop(session);
    peer.join().unwrap();
}

// ----- protocol version 2 --------------------------------------------------------------------

fn int_of(value: &Value) -> u64 {
    match value {
        Value::Int(n) => u64::try_from(*n).unwrap(),
        other => panic!("expected an integer, got {other:?}"),
    }
}

#[test]
fn tree_operations_queries_and_base_revisions_cross_the_wire() {
    use edom_core::{NodeRef, NodeSpec};
    let (tx, rx) = mpsc::channel();
    let (mut session, _wake, peer) = start(LONG, move |mut peer| {
        boot(&mut peer);
        let invoke = peer.next_invoke().unwrap();
        // The invoke carries what the command would otherwise have to ask for.
        let carried = (invoke.point, invoke.point_max, invoke.rev, invoke.focus);
        let document = int_of(&peer.query(1, Query::Document).unwrap().unwrap());
        let node = peer
            .query(1, Query::Node { node: document })
            .unwrap()
            .unwrap();
        let Value::List(fields) = node else { panic!() };
        let workspace = fields
            .iter()
            .find_map(|f| match f {
                Value::List(kv) if kv[0] == Value::Str("parent".into()) => Some(int_of(&kv[1])),
                _ => None,
            })
            .unwrap();
        let stale = peer
            .ops_based(1, invoke.rev + 7, vec![Op::SetPoint { pos: 0 }])
            .unwrap();
        let applied = peer
            .ops(
                Some(invoke.id),
                1,
                vec![
                    Op::Insert {
                        pos: 0,
                        text: ">".into(),
                    },
                    Op::InsertNode {
                        parent: NodeRef::Id(workspace),
                        index: None,
                        content: NodeSpec::Element {
                            name: "aside".into(),
                            attrs: vec![("id".into(), "note".into())],
                            children: vec![NodeSpec::Text("hello".into())],
                        },
                    },
                    Op::SetAttr {
                        node: NodeRef::New(0),
                        name: "class".into(),
                        value: Some("x".into()),
                    },
                ],
            )
            .unwrap()
            .unwrap();
        let Value::List(parts) = applied else {
            panic!()
        };
        let Value::List(nodes) = &parts[1] else {
            panic!()
        };
        let aside = int_of(&nodes[0]);
        let text = peer.query(1, Query::Text { node: aside }).unwrap();
        let found = peer
            .query(
                1,
                Query::ElementById {
                    root: workspace,
                    id: "note".into(),
                },
            )
            .unwrap();
        let position = peer.query(1, Query::Position).unwrap();
        tx.send((carried, stale, aside, text, found, position))
            .unwrap();
        peer.done(invoke.id, Ok(())).unwrap();
        peer.wait_closed();
    });
    type_text(&mut session, "abc");
    let rev = session.editor.buffer(1).unwrap().rev();
    assert_eq!(
        lisp_outcome(press(&mut session, "C-c u")),
        InvokeOutcome::Done
    );
    let (carried, stale, aside, text, found, position) = rx.recv().unwrap();
    assert_eq!(carried, (3, 3, rev, 1));
    assert_eq!(stale.unwrap_err().kind, error_kind::STALE);
    assert_eq!(text, Ok(Value::Str("hello".into())));
    assert_eq!(found, Ok(Value::Int(aside as i64)));
    assert_eq!(
        position,
        Ok(Value::List(vec![Value::Int(1), Value::Int(4)]))
    );
    assert_eq!(session.editor.text(), ">abc");
    assert_eq!(
        session.editor.tree().element(aside).unwrap().attr("class"),
        Some("x")
    );
    // One undo step: the text and the node go together.
    assert!(session.editor.undo());
    assert_eq!(session.editor.text(), "abc");
    assert!(session.editor.tree().node(aside).is_none());
    drop(session);
    peer.join().unwrap();
}

// spec: lisp/runtime#R40
#[test]
fn hooks_are_sent_only_after_a_subscription_and_carry_tree_changes() {
    use edom_core::{ChangeKind, TreeEdit};
    use edom_protocol::AFTER_CHANGE;
    let (tx, rx) = mpsc::channel();
    let (hooks_tx, hooks_rx) = mpsc::channel();
    let (go_tx, go_rx) = mpsc::channel::<()>();
    let (mut session, wake, peer) = start(LONG, move |mut peer| {
        peer.handshake().unwrap();
        let unknown = peer.subscribe("before-anything").unwrap();
        peer.ready().unwrap();
        go_rx.recv().unwrap();
        let subscribed = peer.subscribe(AFTER_CHANGE).unwrap();
        tx.send((unknown, subscribed)).unwrap();
        for _ in 0..3 {
            match peer.next_notice().unwrap() {
                CoreToLisp::Hook { event, txn, .. } => hooks_tx.send((event, txn)).unwrap(),
                other => panic!("{other:?}"),
            }
        }
        peer.wait_closed();
    });
    // Typed before anyone subscribed: never reported.
    type_text(&mut session, "a");
    assert!(!session.host().unwrap().hooks_subscribed());
    go_tx.send(()).unwrap();
    while !session.host().unwrap().hooks_subscribed() {
        assert!(wake.wait(LONG));
        session.pump();
    }
    let (unknown, subscribed) = rx.recv().unwrap();
    assert_eq!(unknown.unwrap_err().kind, error_kind::UNKNOWN_EVENT);
    assert_eq!(subscribed, Ok(Value::Bool(true)));

    type_text(&mut session, "b");
    let workspace = session.editor.current_workspace();
    let aside = session
        .editor
        .insert_element(workspace, usize::MAX, "aside", &[])
        .unwrap();
    session.pump();
    press(&mut session, "C-/");
    let hooks: Vec<(String, edom_protocol::TxnSummary)> = (0..3)
        .map(|_| hooks_rx.recv_timeout(LONG).unwrap())
        .collect();
    assert!(hooks.iter().all(|(event, _)| event == AFTER_CHANGE));
    assert_eq!(hooks[0].1.buffer, 1);
    assert_eq!((hooks[0].1.kind, hooks[0].1.changes), (ChangeKind::Edit, 1));
    assert_eq!(hooks[0].1.source, TxnSource::User);
    assert_eq!(hooks[1].1.buffer, 0);
    assert_eq!(
        hooks[1].1.tree,
        [TreeEdit::Inserted {
            node: aside,
            parent: workspace
        }]
    );
    assert_eq!(hooks[2].1.kind, ChangeKind::Undo);
    assert_eq!(
        hooks[2].1.tree,
        [TreeEdit::Removed {
            node: aside,
            parent: workspace
        }]
    );
    drop(session);
    peer.join().unwrap();
}

// spec: lisp/runtime#R40
#[test]
fn named_events_reach_the_handlers_subscribed_until_they_are_removed() {
    // Protocol 11 (decision 0056): a handler subscribes to an event by name; the core sends
    // the event to it with the event's arguments, and stops once it is removed.
    let (tx, rx) = mpsc::channel();
    let (go_tx, go_rx) = mpsc::channel::<()>();
    let (mut session, wake, peer) = start(LONG, move |mut peer| {
        peer.handshake().unwrap();
        let tick = peer.add_hook("post-command-hook", 7, "tick").unwrap();
        let gone = peer.add_hook("kill-buffer-hook", 8, "gone").unwrap();
        let native = peer.add_hook("background-poll-hook", 9, "poll").unwrap();
        let unknown = peer.add_hook("before-anything", 10, "f").unwrap();
        peer.ready().unwrap();
        tx.send(vec![tick, gone, native, unknown]).unwrap();
        let first = peer.next_notice().unwrap();
        let removed = peer.remove_hook(7).unwrap();
        let again = peer.remove_hook(7).unwrap();
        tx.send(vec![removed, again]).unwrap();
        go_rx.recv().unwrap();
        let second = peer.next_notice().unwrap();
        tx.send(vec![
            Ok(Value::Str(format!("{first:?}"))),
            Ok(Value::Str(format!("{second:?}"))),
        ])
        .unwrap();
        peer.wait_closed();
    });
    let replies = rx.recv_timeout(LONG).unwrap();
    assert_eq!(replies[0], Ok(Value::Bool(true)));
    assert_eq!(replies[1], Ok(Value::Bool(true)));
    assert_eq!(
        replies[2].as_ref().unwrap_err().kind,
        error_kind::UNKNOWN_EVENT
    );
    assert_eq!(
        replies[3].as_ref().unwrap_err().kind,
        error_kind::UNKNOWN_EVENT
    );
    assert_eq!(
        session.editor.hook_functions("post-command-hook"),
        vec!["tick (fake-peer/init.rkt)".to_owned()]
    );
    type_text(&mut session, "a");
    // Serve the peer's requests until it says what they answered.
    let deadline = std::time::Instant::now() + LONG;
    let removed = loop {
        if let Ok(replies) = rx.recv_timeout(Duration::from_millis(10)) {
            break replies;
        }
        assert!(std::time::Instant::now() < deadline);
        wake.wait(Duration::from_millis(10));
        session.pump();
    };
    assert_eq!(removed, vec![Ok(Value::Bool(true)), Ok(Value::Bool(false))]);
    assert!(session
        .editor
        .hook_functions("post-command-hook")
        .is_empty());
    // No longer told of commands; told of a buffer killed.
    type_text(&mut session, "b");
    let scratch = session.editor.create_buffer("scratch");
    session.editor.remove_buffer(scratch).unwrap();
    session.pump();
    go_tx.send(()).unwrap();
    let notices = rx.recv_timeout(LONG).unwrap();
    // Each runs as an invoke of its own, with the event's buffer current (protocol 16).
    let notice = |i: usize| match &notices[i] {
        Ok(Value::Str(text)) => text.clone(),
        other => panic!("{other:?}"),
    };
    assert!(
        notice(0).starts_with(
            "Event { event: \"post-command-hook\", handlers: [7], args: [], run: Some(HookRun {"
        ),
        "{}",
        notice(0)
    );
    assert!(
        notice(1).starts_with(&format!(
            "Event {{ event: \"kill-buffer-hook\", handlers: [8], args: [Int({scratch})], \
             run: Some(HookRun {{"
        )),
        "{}",
        notice(1)
    );
    drop(session);
    peer.join().unwrap();
}

// spec: input/commands#R49, input/commands#R51, input/commands#R52, lisp/runtime#R33
// spec: lisp/runtime#R34
#[test]
fn keyboard_quit_cancels_a_command_running_in_the_background() {
    let (mut session, wake, peer) = start(Duration::from_millis(20), |mut peer| {
        boot(&mut peer);
        let invoke = peer.next_invoke().unwrap();
        // Never finishes by itself: it waits to be told to stop.
        match peer.next_notice().unwrap() {
            CoreToLisp::Cancel { id } => assert_eq!(id, invoke.id),
            other => panic!("{other:?}"),
        }
        peer.done(
            invoke.id,
            Err(WireError::new(
                error_kind::CANCELLED,
                "the command was cancelled",
            )),
        )
        .unwrap();
        peer.wait_closed();
    });
    type_text(&mut session, "abc");
    let id = match lisp_outcome(press(&mut session, "C-c u")) {
        InvokeOutcome::Background(id) => id,
        other => panic!("{other:?}"),
    };
    assert_eq!(session.host().unwrap().background(), [id]);
    // Typing still works while it runs, and C-g asks it to stop.
    type_text(&mut session, "d");
    press(&mut session, "C-g");
    let completed = testing::pump_until_completed(&mut session, &wake, 1, LONG);
    assert_eq!(completed.len(), 1);
    assert_eq!(completed[0].0, id);
    assert_eq!(
        completed[0].1.as_ref().unwrap_err().kind,
        error_kind::CANCELLED
    );
    assert!(session.host().unwrap().background().is_empty());
    assert!(session.editor.message().unwrap().contains("cancelled"));
    assert_eq!(session.editor.text(), "abcd");
    // Nothing is running, so there is nothing to cancel.
    assert_eq!(session.cancel_background(), 0);
    drop(session);
    peer.join().unwrap();
}

// spec: lisp/runtime#R40
#[test]
fn removing_the_last_after_change_function_stops_keeping_changes() {
    // With no `after-change-functions` left, the core no longer collects the summaries
    // of every transaction for a hook no one will be sent.
    let (tx, rx) = mpsc::channel();
    let (go_tx, go_rx) = mpsc::channel::<()>();
    let (mut session, wake, peer) = start(LONG, move |mut peer| {
        peer.handshake().unwrap();
        peer.add_hook("after-change-functions", 3, "f")
            .unwrap()
            .unwrap();
        peer.ready().unwrap();
        go_rx.recv().unwrap();
        tx.send(peer.remove_hook(3)).unwrap();
        peer.wait_closed();
    });
    while !session.host().unwrap().hooks_subscribed() {
        assert!(wake.wait(LONG));
        session.pump();
    }
    go_tx.send(()).unwrap();
    let deadline = std::time::Instant::now() + LONG;
    let removed = loop {
        if let Ok(removed) = rx.recv_timeout(Duration::from_millis(10)) {
            break removed;
        }
        assert!(std::time::Instant::now() < deadline);
        wake.wait(Duration::from_millis(10));
        session.pump();
    };
    assert_eq!(removed.unwrap(), Ok(Value::Bool(true)));
    assert!(!session.host().unwrap().hooks_subscribed());
    type_text(&mut session, "a");
    assert!(session.editor.drain_changes().is_empty());
    drop(session);
    peer.join().unwrap();
}

// spec: input/minibuffer#R74, input/keymaps#R85
#[test]
fn a_prompt_the_runtime_opened_goes_when_the_runtime_dies() {
    let (mut session, wake, peer) = start(LONG, |mut peer| {
        boot(&mut peer);
        let invoke = peer.next_invoke().unwrap();
        let id = peer.fresh_id();
        peer.send(&LispToCore::ReadFromMinibuffer {
            id,
            invoke: Some(invoke.id),
            package: None,
            prompt: "Name: ".into(),
            initial: String::new(),
            candidates: Vec::new(),
            require_match: false,
            history: None,
            category: None,
            kind: None,
            dir: None,
            default: None,
        })
        .unwrap();
        peer.close();
    });
    let _ = press(&mut session, "C-c u");
    pump_until_dead(&mut session, &wake);
    // Its answer could go nowhere: the prompt is withdrawn, and keys act on the buffer.
    assert!(session.editor.minibuffer().is_none());
    type_text(&mut session, "ok");
    assert_eq!(session.editor.text(), "ok");
    peer.join().unwrap();
}

/// A batch that names an invoke which has ended is refused, not applied as the owner's
/// with no class.
// spec: security/principals#R40
#[test]
fn a_batch_of_an_ended_invoke_is_refused() {
    let (tx, rx) = mpsc::channel();
    let (mut session, wake, peer) = start(LONG, move |mut peer| {
        boot(&mut peer);
        let invoke = peer.next_invoke().unwrap();
        peer.done(invoke.id, Ok(())).unwrap();
        let late = peer
            .ops(
                Some(invoke.id),
                1,
                vec![Op::Insert {
                    pos: 0,
                    text: "late".into(),
                }],
            )
            .unwrap();
        tx.send(late).unwrap();
        peer.wait_closed();
    });
    assert_eq!(
        lisp_outcome(press(&mut session, "C-c u")),
        InvokeOutcome::Done
    );
    // The batch may be read already, with the done: pumped until it is answered.
    let deadline = Instant::now() + LONG;
    let late = loop {
        session.pump();
        if let Ok(late) = rx.try_recv() {
            break late;
        }
        assert!(Instant::now() < deadline, "the batch was never answered");
        let _ = wake.wait(Duration::from_millis(5));
    };
    assert_eq!(late.unwrap_err().kind, error_kind::NOT_RUNNING);
    assert_eq!(session.editor.text(), "");
    drop(session);
    peer.join().unwrap();
}
